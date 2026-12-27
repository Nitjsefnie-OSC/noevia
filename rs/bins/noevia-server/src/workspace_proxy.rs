//! Embedded workspaces: an owner-only, same-origin reverse proxy for one self-hosted app per
//! subpath (`/app/n8n/`, and `/app/hermes/` for the Hermes web UI, each with its own upstream variable).
//!
//! What this front guarantees for a proxied workspace (the workspace-proxy spec, §8):
//!
//! - Only a signed-in **administrator's cookie session** passes ([`server_auth::Authenticator::gate_embedded_in`]):
//!   no session is 401, a member is 403, a device or bearer credential is refused (`browser_session_required`).
//!   A cross-site request (`Sec-Fetch-Site` other than `same-origin`/`none`) is refused whatever its method, and a
//!   write also needs a valid `Origin`; the embedded app cannot send Noevia's CSRF token, so that one check is
//!   replaced by the two above.
//! - The workspace never sees a Noevia credential: `cowork_*` cookies, `Authorization`, the CSRF header and every
//!   `X-Noevia-*`/`X-Hermes-*` header are removed on the way in; forwarding headers are rebuilt from the socket.
//! - Its own cookies are isolated to the subpath: every `Set-Cookie` is rewritten to `Path=/app/<name>/`,
//!   `HttpOnly`, `SameSite=Strict`, `Domain` removed, and a cookie that tries to set a `cowork_*` name is dropped.
//! - The response carries this front's own security headers (`frame-ancestors 'self'`, `X-Frame-Options`,
//!   `nosniff`, no CORS, strict-transport) in place of the app's; redirects are kept inside the subpath.
//! - The upstream is one operator-set `http://<single-label name or loopback IP>:<port>` (a compose service
//!   name on a private network, or loopback): never a dotted name, never a public host. Unset, the feature is
//!   off and its subpath (`/app/n8n/`, `/app/hermes/`) is an ordinary path. n8n pushes over SSE, so no upgrade is
//!   relayed for it. The Hermes dashboard chats over WebSocket (`/api/pty`, `/api/ws`, `/api/events`), so `/app/hermes/`
//!   alone relays a WebSocket handshake, after the same owner-session gate and only from this site's own origin (see
//!   [`serve`]). Toward Hermes the front also sends `X-Forwarded-Prefix: /app/hermes` (the dashboard then serves its
//!   assets and base path under the subpath) and, when `NOEVIA_WORKSPACE_HERMES_TOKEN_FILE` is set, the dashboard's
//!   own session token as `Authorization: Bearer`; the token never reaches the browser.
//!   Toward n8n, when `NOEVIA_WORKSPACE_N8N_LOGIN_FILE` is set, the front signs the authenticated owner in to
//!   n8n automatically (`POST /rest/login`), caches n8n's `n8n-auth` session cookie server-side, injects it
//!   only for non-workflow owner requests, and strips `n8n-auth` from browser cookies and `Set-Cookie` headers
//!   so neither the n8n password nor `n8n-auth` reaches the browser.
//! - Bodies stream in both directions; a request body is capped at 33 MiB; the connection is closed when the
//!   client goes away.

use crate::legacy_proxy::{strip_hop_by_hop, AbortOnDrop, UpstreamBody};
use crate::{identity, reply, workspace_token, App};
use axum::body::Body;
use axum::http::{
    header, HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode,
};
use axum::response::IntoResponse;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use serde::Deserialize;
use serde_json::json;
use server_auth::service::ServiceTokenDenied;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The n8n upstream: `http://<name or loopback IP>:<port>`. Unset or empty: the feature is off.
pub const N8N_ENV: &str = "NOEVIA_WORKSPACE_N8N_UPSTREAM";
/// The n8n subpath.
pub const N8N_PREFIX: &str = "/app/n8n";
/// The Hermes upstream, same form as [`N8N_ENV`]. Unset or empty: `/app/hermes/` is an ordinary path.
pub const HERMES_ENV: &str = "NOEVIA_WORKSPACE_HERMES_UPSTREAM";
/// The Hermes subpath.
pub const HERMES_PREFIX: &str = "/app/hermes";
/// Absolute path of a 0600 file holding the Hermes dashboard's session token (sent as a bearer to Hermes only).
pub const HERMES_TOKEN_FILE_ENV: &str = "NOEVIA_WORKSPACE_HERMES_TOKEN_FILE";
/// Absolute path of a 0600 JSON file holding n8n's owner credentials (`{"email":"...","password":"..."}`),
/// used server-side to sign the authenticated Noevia administrator in to n8n automatically. Neither the
/// password nor n8n's `n8n-auth` session cookie reaches the browser.
pub const N8N_LOGIN_FILE_ENV: &str = "NOEVIA_WORKSPACE_N8N_LOGIN_FILE";
const N8N_AUTH_COOKIE: &str = "n8n-auth";
const N8N_LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
const N8N_LOGIN_BODY_CAP: usize = 64 * 1024;
const N8N_LOGIN_FILE_CAP: u64 = 4096;
const N8N_COOKIE_DEFAULT_TTL: Duration = Duration::from_secs(60 * 60);
const N8N_COOKIE_MIN_REFRESH: Duration = Duration::from_secs(60);
const N8N_COOKIE_MAX_REFRESH: Duration = Duration::from_secs(12 * 60 * 60);
const N8N_MIN_RELOGIN_INTERVAL: Duration = Duration::from_secs(15);
const N8N_FAIL_BACKOFF_BASE: Duration = Duration::from_secs(15);
const N8N_FAIL_BACKOFF_MAX: Duration = Duration::from_secs(300);
/// The longest one relayed WebSocket lives. The session is checked when it opens, so this bounds how long a
/// signed-out or revoked session could keep a socket; the Hermes page reconnects on its own.
const WS_MAX_LIFETIME: Duration = Duration::from_secs(60 * 60);
/// Names the knob for how often an open websocket re-checks its owner session (milliseconds; tests shorten it).
pub const WS_RECHECK_ENV: &str = "NOEVIA_WORKSPACE_HERMES_WS_RECHECK_MS";
/// WebSockets open at once across the Hermes workspace (a chat uses two or three).
const WS_MAX_OPEN: usize = 8;
/// Non-WebSocket HTTP requests open to the Hermes upstream at once.
/// Kept well below the upstream relay's 32-connection cap so a browser burst of parallel
/// lazy-loaded chunks queues briefly instead of overflowing the relay into 502s:
/// even with 2-wave teardown overlap and all WS slots busy (8 closing + 8 opening + 8 WS = 24),
/// 8 full slots of headroom remain.
const HERMES_HTTP_MAX_OPEN: usize = 8;
/// How long a queued non-WebSocket Hermes request waits for an HTTP connection slot.
const HERMES_HTTP_QUEUE_TIMEOUT: Duration = Duration::from_secs(30);
/// Bounded timeout for buffering a proxied Hermes HTML shell (`HERMES_HTML_CAP` = 512 KiB).
const HERMES_HTML_BODY_TIMEOUT: Duration = Duration::from_secs(30);
/// Per-frame idle read timeout for non-WS, non-SSE streamed Hermes HTTP responses.
/// Releases the `hermes_http_slots` permit if a stalled upstream stops sending body frames.
/// `text/event-stream` (SSE) responses are exempt because they are legitimately long-lived.
pub const HERMES_BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Names the knob for overriding `HERMES_BODY_IDLE_TIMEOUT` (milliseconds; tests shorten it).
pub const HERMES_BODY_IDLE_ENV: &str = "NOEVIA_WORKSPACE_HERMES_BODY_IDLE_MS";

const BODY_CAP: usize = 33 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HEADER_TIMEOUT: Duration = Duration::from_secs(120);
/// The whole of asking Hermes for a socket ticket, connect and answer: the client holds a websocket
/// slot meanwhile.
const TICKET_TIMEOUT: Duration = Duration::from_secs(10);

/// The strict policy for a proxied n8n page. The editor needs inline and eval'd script (it compiles
/// workflow expressions), so `script-src` carries them for this subpath only; everything else stays
/// same-origin and the page can neither be framed by another origin nor post a form elsewhere.
/// Workflow-built pages (webhook responses, forms) carry HTML the workflow author chose, on the Noevia origin.
/// They get a sandbox without `allow-same-origin`, so script in them cannot reach Noevia's own origin.
const WORKFLOW_PAGE_SANDBOX: &str = "sandbox allow-forms allow-scripts";

/// Paths under the subpath whose responses are workflow-built pages, not the n8n editor.
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes the path portion (before `?`) and lowercases ASCII for security-exclusion
/// matching (`is_workflow_page`, `is_explicit_n8n_login`, `/healthz`).
fn normalized_path_for_match(raw: &str) -> String {
    let bare = raw.split('?').next().unwrap_or(raw);
    let bytes = bare.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            if let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(h), Some(l)) = (hex_nibble(hi), hex_nibble(lo)) {
                    out.push((h << 4) | l);
                    i += 3;
                    continue;
                }
            }
        }
        if let Some(&b) = bytes.get(i) {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_ascii_lowercase()
}

pub fn is_workflow_page(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(N8N_PREFIX) else {
        return false;
    };
    // n8n's routes match case-insensitively; percent-decode ASCII letters too (defense in depth).
    let rest = normalized_path_for_match(rest);
    [
        "/webhook",
        "/webhook-test",
        "/webhook-waiting",
        "/form",
        "/form-test",
        "/form-waiting",
    ]
    .iter()
    .any(|p| rest == *p || rest.strip_prefix(*p).is_some_and(|t| t.starts_with('/')))
}

const WORKSPACE_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline' 'unsafe-eval'; \
style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; \
media-src 'self' blob:; worker-src 'self' blob:; frame-src 'self'; object-src 'none'; base-uri 'self'; \
form-action 'self'; frame-ancestors 'self'";

/// The Hermes Webapp's policy: the shared one, plus `connect-src` for the Market's plugin catalog (a public JSON file the
/// official UI fetches from the Hermes docs site). Only that origin, only `connect-src`, only under `/app/hermes/`. Its
/// third-party logos and fonts stay refused (local-first; the UI falls back to its own icon and the system font).
const HERMES_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline' 'unsafe-eval'; \
style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; \
connect-src 'self' https://nousresearch.github.io; \
media-src 'self' blob:; worker-src 'self' blob:; frame-src 'self'; object-src 'none'; base-uri 'self'; \
form-action 'self'; frame-ancestors 'self'";

/// The policy this front sets on a workspace response.
fn workspace_csp(prefix: &str, workflow_page: bool) -> &'static str {
    if workflow_page {
        WORKFLOW_PAGE_SANDBOX
    } else if prefix == HERMES_PREFIX {
        HERMES_CSP
    } else {
        WORKSPACE_CSP
    }
}

/// Response headers of the app that this front replaces or drops.
const DROPPED_RESPONSE: &[&str] = &[
    "server",
    "x-powered-by",
    "content-security-policy",
    "content-security-policy-report-only",
    "x-frame-options",
    "strict-transport-security",
    "permissions-policy",
    "referrer-policy",
    "cross-origin-opener-policy",
    "cross-origin-embedder-policy",
    "cross-origin-resource-policy",
    "access-control-allow-origin",
    "access-control-allow-credentials",
    "access-control-allow-methods",
    "access-control-allow-headers",
    "access-control-expose-headers",
    "access-control-max-age",
    "alt-svc",
    "public-key-pins",
];

/// Request headers that never reach the workspace.
const DROPPED_REQUEST: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-csrf-token",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-forwarded-port",
    "x-forwarded-prefix",
    "forwarded",
    "x-real-ip",
    "x-original-url",
    "x-rewrite-url",
];

/// Where one workspace lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
}

impl Target {
    /// `http://<single DNS label or loopback IP>:<port>` and nothing else.
    pub fn parse(raw: &str) -> Result<Target, String> {
        Self::parse_named(N8N_ENV, raw)
    }

    /// [`Target::parse`], naming `env` (the variable the value came from) in its errors.
    pub fn parse_named(env: &str, raw: &str) -> Result<Target, String> {
        let bad = |why: &str| format!("{env}: {why}");
        let rest = raw
            .trim()
            .strip_prefix("http://")
            .ok_or_else(|| bad("must start with http:// (the upstream is private)"))?;
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        if rest.is_empty() || rest.contains(['/', '?', '#', '@', '\\', ' ']) {
            return Err(bad(
                "must be http://<name>:<port> with no path, query or credentials",
            ));
        }
        let (host, port) = rest.rsplit_once(':').ok_or_else(|| bad("needs a port"))?;
        let port: u16 = port
            .parse()
            .ok()
            .filter(|p| *p != 0)
            .ok_or_else(|| bad("port must be 1-65535"))?;
        if let Ok(ip) = host.parse::<IpAddr>() {
            if !ip.is_loopback() {
                return Err(bad(
                    "an IP address must be loopback; use a private network service name",
                ));
            }
        } else if !is_label(host) {
            return Err(bad(
                "the host must be one DNS label (a compose service name) or a loopback IP",
            ));
        }
        Ok(Target {
            host: host.to_string(),
            port,
        })
    }
}

/// One RFC 1123 label: lowercase letters, digits and hyphens, not starting or ending with a hyphen.
fn is_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// n8n serves at its own root: `N8N_PATH` only sets the URLs it generates, so its assets, `/rest/*`, push,
/// webhooks and health probes are all at `/<rest>`, and the same paths with the prefix fall through to its SPA
/// page. The upstream is therefore asked for `/app/n8n/<rest>` as `/<rest>`, query kept. The path is already
/// plain (no dot segments, no encoded separators), so stripping cannot climb out of the workspace root.
#[cfg(test)]
fn upstream_target(path_and_query: &str) -> String {
    upstream_target_at(N8N_PREFIX, path_and_query)
}

/// [`upstream_target`] for the workspace at `prefix`.
fn upstream_target_at(prefix: &str, path_and_query: &str) -> String {
    match path_and_query.strip_prefix(prefix) {
        Some(rest) if rest.starts_with('/') => rest.to_string(),
        Some(rest) if rest.starts_with('?') => format!("/{rest}"),
        _ => path_and_query.to_string(),
    }
}

/// This front answers `/app/n8n` and everything under it.
pub fn owns(path: &str) -> bool {
    owns_at(N8N_PREFIX, path)
}

/// This front answers `/app/hermes` and everything under it.
pub fn owns_hermes(path: &str) -> bool {
    owns_at(HERMES_PREFIX, path)
}

fn owns_at(prefix: &str, path: &str) -> bool {
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// A path that cannot climb out of the subpath or hide a separator: no dot segments, no doubled
/// slash, no backslash, no control byte, no encoded `.`/`/`/`\`/NUL.
pub fn path_is_plain(path: &str) -> bool {
    if path.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'\\') || path.contains("//") {
        return false;
    }
    if path.split('/').any(|s| s == "." || s == "..") {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    !["%2e", "%2f", "%5c", "%00", "%25"]
        .iter()
        .any(|e| lower.contains(e))
}

/// The upstream `Cookie` header without any Noevia cookie, or `None` when nothing is left.
pub fn workspace_cookies(raw: &str) -> Option<String> {
    workspace_cookies_for(raw, false)
}

/// True for any cookie belonging to the Noevia host itself (`cowork_*`, `__Host-noevia_*`,
/// or `noevia_*`). These are stripped on the way into a workspace and refused in `Set-Cookie`.
fn is_noevia_cookie_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.starts_with("cowork_")
        || lower.starts_with("__host-noevia_")
        || lower.starts_with("noevia_")
}

/// Like [`workspace_cookies`], also stripping any client-supplied `n8n-auth` cookie when `strip_n8n_auth` is
/// true (so a stale browser cookie cannot shadow the server-managed session or reach a workflow page).
pub fn workspace_cookies_for(raw: &str, strip_n8n_auth: bool) -> Option<String> {
    let kept: Vec<&str> = raw
        .split(';')
        .map(str::trim)
        .filter(|pair| {
            let name = pair
                .split('=')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            !pair.is_empty()
                && !is_noevia_cookie_name(&name)
                && !(strip_n8n_auth && name == N8N_AUTH_COOKIE)
        })
        .collect();
    (!kept.is_empty()).then(|| kept.join("; "))
}

fn is_n8n_auth_set_cookie(line: &str) -> bool {
    line.split(';')
        .next()
        .and_then(|pair| pair.split_once('='))
        .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case(N8N_AUTH_COOKIE))
}

#[derive(Debug, PartialEq, Eq)]
enum CookieUpdate {
    Set {
        value: zeroize::Zeroizing<String>,
        max_age: Option<u64>,
    },
    Clear,
}

fn parse_n8n_auth_set_cookie(line: &str) -> Option<CookieUpdate> {
    let mut parts = line.split(';');
    let pair = parts.next()?.trim();
    let (name, raw_val) = pair.split_once('=')?;
    if !name.trim().eq_ignore_ascii_case(N8N_AUTH_COOKIE) {
        return None;
    }
    let val = raw_val.trim();
    let mut max_age: Option<u64> = None;
    let mut cleared = val.is_empty();
    for attr in parts {
        let attr = attr.trim();
        let Some((k, v)) = attr.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let aval = v.trim();
        if key == "max-age" {
            if let Ok(secs) = aval.parse::<i64>() {
                if secs <= 0 {
                    cleared = true;
                } else {
                    max_age = Some(secs as u64);
                }
            }
        } else if key == "expires" && aval.contains("1970") {
            cleared = true;
        }
    }
    if cleared {
        return Some(CookieUpdate::Clear);
    }
    if val.len() > 4096
        || !val
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && b != b';' && b != b',')
    {
        return None;
    }
    Some(CookieUpdate::Set {
        value: zeroize::Zeroizing::new(val.to_owned()),
        max_age,
    })
}

fn extract_n8n_auth_update(headers: &HeaderMap) -> Option<CookieUpdate> {
    let mut latest = None;
    for v in headers.get_all(header::SET_COOKIE) {
        if let Ok(line) = v.to_str() {
            if let Some(update) = parse_n8n_auth_set_cookie(line) {
                latest = Some(update);
            }
        }
    }
    latest
}

/// A workspace `Set-Cookie` pinned to its subpath, or `None` for a cookie that must not be set
/// (any Noevia cookie name, or a malformed line).
pub fn pin_set_cookie(line: &str, prefix: &str) -> Option<String> {
    let mut parts = line.split(';');
    let pair = parts.next()?.trim();
    let (name, _) = pair.split_once('=')?;
    let name = name.trim();
    if name.is_empty() || is_noevia_cookie_name(name) {
        return None;
    }
    let mut out = vec![pair.to_string()];
    let mut secure = false;
    for attr in parts {
        let attr = attr.trim();
        let key = attr
            .split('=')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match key.as_str() {
            "domain" | "path" | "samesite" | "httponly" => {}
            "secure" => secure = true,
            "" => {}
            _ => out.push(attr.to_string()),
        }
    }
    out.push(format!("Path={prefix}/"));
    out.push("HttpOnly".into());
    out.push("SameSite=Strict".into());
    if secure {
        out.push("Secure".into());
    }
    Some(out.join("; "))
}

/// A redirect target kept inside the subpath: a path stays (and gains the prefix when it lacks it),
/// an absolute URL on this request's own host keeps its path, anything else goes to the subpath root.
pub fn pin_location(location: &str, prefix: &str, own_host: Option<&str>) -> String {
    let root = format!("{prefix}/");
    let stay = |p: &str| -> String {
        let bare = p.split(['?', '#']).next().unwrap_or("");
        if !path_is_plain(bare) {
            return root.clone(); // dot segments (even encoded) could climb out of the subpath
        }
        if p == prefix || p.starts_with(&format!("{prefix}/")) {
            p.to_string()
        } else {
            format!("{prefix}{p}")
        }
    };
    if location.contains(['\r', '\n', '\\']) {
        return root;
    }
    if let Some(path) = location.strip_prefix('/') {
        if path.starts_with('/') {
            return root; // `//host` is a different origin
        }
        return stay(location);
    }
    for scheme in ["https://", "http://"] {
        if let Some(rest) = location.strip_prefix(scheme) {
            let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
            if own_host.is_some_and(|h| h.eq_ignore_ascii_case(authority)) {
                return stay(&format!("/{path}"));
            }
            return root;
        }
    }
    root
}

fn deny(status: StatusCode, message: &str) -> Response<Body> {
    reply::json(status, &json!({ "error": message }), true)
}

fn wants_upgrade(h: &HeaderMap) -> bool {
    h.contains_key(header::UPGRADE)
        || h.get_all(header::CONNECTION).iter().any(|v| {
            v.to_str()
                .is_ok_and(|s| s.to_ascii_lowercase().contains("upgrade"))
        })
}

/// The Hermes dashboard's session token from its file: an absolute path, owner-only permissions, one
/// printable-ASCII token of 32 to 512 characters. Anything else refuses startup (never a silent fallback).
pub fn read_token_file(path: &str) -> Result<zeroize::Zeroizing<String>, String> {
    use std::os::unix::fs::PermissionsExt;
    let bad = |why: &str| format!("{HERMES_TOKEN_FILE_ENV}: {why}");
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        return Err(bad("must be an absolute path"));
    }
    let meta = std::fs::metadata(p).map_err(|_| bad("cannot read the file"))?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
        return Err(bad(
            "must be a regular file readable by its owner only (0600)",
        ));
    }
    let raw = zeroize::Zeroizing::new(
        std::fs::read_to_string(p).map_err(|_| bad("cannot read the file"))?,
    );
    let t = raw.trim();
    if !(32..=512).contains(&t.len()) || !t.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(bad("must hold one token of 32 to 512 printable characters"));
    }
    Ok(zeroize::Zeroizing::new(t.to_owned()))
}

/// Server-held n8n owner credentials loaded from [`N8N_LOGIN_FILE_ENV`]. Zeroized on drop and redacted in Debug.
#[derive(Clone)]
pub struct N8nLogin {
    email: zeroize::Zeroizing<String>,
    password: zeroize::Zeroizing<String>,
}

impl std::fmt::Debug for N8nLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("N8nLogin")
            .field("email", &"[redacted]")
            .field("password", &"[redacted]")
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawN8nLogin {
    email: String,
    password: String,
}

/// Reads and validates the server-only n8n owner login file (`{"email":"...","password":"..."}`):
/// an absolute path to a regular `0600` (owner-only, non-symlink) JSON file with a valid email and a
/// strong password of 16 to 512 printable ASCII characters. Anything else refuses startup without
/// leaking the file's contents.
pub fn read_n8n_login_file(path: &str) -> Result<N8nLogin, String> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use zeroize::Zeroize;
    let bad = |why: &str| format!("{N8N_LOGIN_FILE_ENV}: {why}");
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        return Err(bad("must be an absolute path"));
    }
    let lmeta = std::fs::symlink_metadata(p).map_err(|_| bad("cannot read the file"))?;
    if !lmeta.file_type().is_file() || lmeta.permissions().mode() & 0o077 != 0 {
        return Err(bad(
            "must be a regular file readable by its owner only (0600)",
        ));
    }
    let mut open_opts = std::fs::OpenOptions::new();
    open_opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        #[allow(clippy::cast_possible_wrap)]
        open_opts.custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
        );
    }
    let file = open_opts.open(p).map_err(|_| bad("cannot read the file"))?;
    let fmeta = file.metadata().map_err(|_| bad("cannot read the file"))?;
    if !fmeta.file_type().is_file()
        || fmeta.permissions().mode() & 0o077 != 0
        || fmeta.dev() != lmeta.dev()
        || fmeta.ino() != lmeta.ino()
    {
        return Err(bad(
            "must be a regular file readable by its owner only (0600)",
        ));
    }
    let mut raw = zeroize::Zeroizing::new(String::new());
    file.take(N8N_LOGIN_FILE_CAP + 1)
        .read_to_string(&mut raw)
        .map_err(|_| bad("cannot read the file"))?;
    if raw.len() as u64 > N8N_LOGIN_FILE_CAP {
        return Err(bad("file is too large"));
    }
    let mut parsed: RawN8nLogin =
        serde_json::from_str(&raw).map_err(|_| bad("must be JSON with email and password"))?;
    let email = zeroize::Zeroizing::new(parsed.email.trim().to_owned());
    parsed.email.zeroize();
    let password = zeroize::Zeroizing::new(std::mem::take(&mut parsed.password));
    let email_ok = (3..=254).contains(&email.len())
        && email.bytes().all(|b| (0x21..=0x7e).contains(&b))
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && !domain.is_empty() && !domain.contains('@')
        });
    if !email_ok {
        return Err(bad("email must be a valid address"));
    }
    let pass_ok = (16..=512).contains(&password.len())
        && password.bytes().all(|b| (0x21..=0x7e).contains(&b));
    if !pass_ok {
        return Err(bad("password must be 16 to 512 printable ASCII characters"));
    }
    Ok(N8nLogin { email, password })
}

struct N8nSessionState {
    cookie: Option<zeroize::Zeroizing<String>>,
    refresh_at: Option<tokio::time::Instant>,
    last_login_at: Option<tokio::time::Instant>,
    retry_after: Option<tokio::time::Instant>,
    consecutive_failures: u32,
}

/// Server-side session cache for n8n owner auto-login. Single-flight across concurrent requests so n8n's
/// per-email `/rest/login` rate limit (5/min) is never hammered, with a minimum interval between all login
/// attempts and exponential backoff on failed logins.
pub struct N8nAuthBridge {
    login: N8nLogin,
    state: tokio::sync::Mutex<N8nSessionState>,
}

impl N8nAuthBridge {
    pub fn new(login: N8nLogin) -> Self {
        Self {
            login,
            state: tokio::sync::Mutex::new(N8nSessionState {
                cookie: None,
                refresh_at: None,
                last_login_at: None,
                retry_after: None,
                consecutive_failures: 0,
            }),
        }
    }

    async fn acquire(&self, target: &Target, user_id: &str) -> Option<zeroize::Zeroizing<String>> {
        let mut state = self.state.lock().await;
        let now = tokio::time::Instant::now();
        if let Some(c) = state.cookie.as_ref() {
            if state.refresh_at.is_none_or(|t| now < t) {
                return Some(c.clone());
            }
        }
        if state.retry_after.is_some_and(|t| now < t) {
            return state.cookie.clone();
        }
        if state
            .last_login_at
            .is_some_and(|t| now.duration_since(t) < N8N_MIN_RELOGIN_INTERVAL)
        {
            return state.cookie.clone();
        }
        state.last_login_at = Some(now);
        match login_upstream(target, &self.login).await {
            Ok((cookie, max_age)) => {
                let done = tokio::time::Instant::now();
                state.cookie = Some(cookie.clone());
                state.refresh_at = Some(done + compute_n8n_refresh(max_age));
                state.last_login_at = Some(done);
                state.retry_after = None;
                state.consecutive_failures = 0;
                eprintln!("[audit] n8n.bridge.login user_id={user_id} ok");
                Some(cookie)
            }
            Err(reason) => {
                let done = tokio::time::Instant::now();
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                state.last_login_at = Some(done);
                state.retry_after = Some(done + n8n_fail_backoff(state.consecutive_failures));
                eprintln!("[audit] n8n.bridge.login user_id={user_id} failed reason={reason}");
                state.cookie.clone()
            }
        }
    }

    async fn refresh_after_unauthorized(
        &self,
        target: &Target,
        user_id: &str,
        rejected: &str,
    ) -> Option<zeroize::Zeroizing<String>> {
        let mut state = self.state.lock().await;
        let now = tokio::time::Instant::now();
        if let Some(current) = state.cookie.as_ref() {
            if current.as_str() != rejected {
                return Some(current.clone());
            }
        }
        state.cookie = None;
        state.refresh_at = None;
        if state.retry_after.is_some_and(|t| now < t) {
            return None;
        }
        if state
            .last_login_at
            .is_some_and(|t| now.duration_since(t) < N8N_MIN_RELOGIN_INTERVAL)
        {
            return None;
        }
        state.last_login_at = Some(now);
        match login_upstream(target, &self.login).await {
            Ok((cookie, max_age)) => {
                let done = tokio::time::Instant::now();
                state.cookie = Some(cookie.clone());
                state.refresh_at = Some(done + compute_n8n_refresh(max_age));
                state.last_login_at = Some(done);
                state.retry_after = None;
                state.consecutive_failures = 0;
                eprintln!("[audit] n8n.bridge.login user_id={user_id} ok relogin=true");
                Some(cookie)
            }
            Err(reason) => {
                let done = tokio::time::Instant::now();
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                state.last_login_at = Some(done);
                state.retry_after = Some(done + n8n_fail_backoff(state.consecutive_failures));
                eprintln!(
                    "[audit] n8n.bridge.login user_id={user_id} failed relogin=true reason={reason}"
                );
                None
            }
        }
    }

    async fn invalidate_if(&self, rejected: &str) {
        let mut state = self.state.lock().await;
        if state.cookie.as_deref().map(String::as_str) == Some(rejected) {
            state.cookie = None;
            state.refresh_at = None;
        }
    }

    async fn observe_response(&self, headers: &HeaderMap, sent_cookie: Option<&str>) {
        let Some(update) = extract_n8n_auth_update(headers) else {
            return;
        };
        let mut state = self.state.lock().await;
        match update {
            CookieUpdate::Set { value, max_age } => {
                let now = tokio::time::Instant::now();
                state.cookie = Some(value);
                state.refresh_at = Some(now + compute_n8n_refresh(max_age));
            }
            CookieUpdate::Clear => {
                if let Some(sent) = sent_cookie {
                    if state.cookie.as_deref().map(String::as_str) == Some(sent) {
                        state.cookie = None;
                        state.refresh_at = None;
                    }
                }
            }
        }
    }
}

fn compute_n8n_refresh(max_age: Option<u64>) -> Duration {
    let ttl = max_age
        .map(Duration::from_secs)
        .unwrap_or(N8N_COOKIE_DEFAULT_TTL);
    (ttl / 2).clamp(N8N_COOKIE_MIN_REFRESH, N8N_COOKIE_MAX_REFRESH)
}

fn n8n_fail_backoff(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(5);
    N8N_FAIL_BACKOFF_BASE
        .saturating_mul(1u32 << shift)
        .min(N8N_FAIL_BACKOFF_MAX)
}

fn is_explicit_n8n_login(method: &Method, target_uri: &str) -> bool {
    *method == Method::POST
        && normalized_path_for_match(target_uri).trim_end_matches('/') == "/rest/login"
}

/// Whether the proxy should inject the server-held `n8n-auth` session cookie into this upstream request.
/// Workflow/form pages, health probes, and explicit `POST /rest/login` calls never receive it.
fn should_inject_n8n_auth(method: &Method, target_uri: &str, workflow_page: bool) -> bool {
    if workflow_page || is_explicit_n8n_login(method, target_uri) {
        return false;
    }
    let norm = normalized_path_for_match(target_uri);
    let bare = norm.trim_end_matches('/');
    !(bare == "/healthz" || bare.starts_with("/healthz/"))
}

/// Performs one `POST /rest/login` directly against the private n8n upstream without `browser-id`
/// (so the resulting JWT works across browser tabs and reloads without per-tab browserId mismatch).
/// The entire exchange (connect, handshake, request, and bounded body drain) is capped by `N8N_LOGIN_TIMEOUT`.
async fn login_upstream(
    target: &Target,
    login: &N8nLogin,
) -> Result<(zeroize::Zeroizing<String>, Option<u64>), String> {
    tokio::time::timeout(N8N_LOGIN_TIMEOUT, login_upstream_inner(target, login))
        .await
        .map_err(|_| "login_timeout".to_string())?
}

async fn login_upstream_inner(
    target: &Target,
    login: &N8nLogin,
) -> Result<(zeroize::Zeroizing<String>, Option<u64>), String> {
    let payload = zeroize::Zeroizing::new(
        serde_json::to_vec(&json!({
            "emailOrLdapLoginId": login.email.as_str(),
            "password": login.password.as_str(),
        }))
        .map_err(|_| "encode_error".to_string())?,
    );
    let (mut sender, conn) = tokio::time::timeout(
        CONNECT_TIMEOUT,
        crate::egress::http1_connect_and_handshake(target.host.as_str(), target.port, true),
    )
    .await
    .map_err(|_| "connect_timeout".to_string())?
    .map_err(|e| match e {
        crate::egress::Http1ConnectError::DiaryTainted => {
            crate::egress::TAINTED_ERR_CODE.to_string()
        }
        crate::egress::Http1ConnectError::Connect(_) => "connect_error".to_string(),
        crate::egress::Http1ConnectError::Handshake(_) => "handshake_error".to_string(),
    })?;
    let driver = tokio::spawn(conn);
    let _guard = AbortOnDrop::new(driver.abort_handle());
    let req = Request::builder()
        .method(Method::POST)
        .uri("/rest/login")
        .header(header::HOST, format!("{}:{}", target.host, target.port))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .header("x-forwarded-proto", "https")
        .header(header::CONTENT_LENGTH, payload.len().to_string())
        .body(Full::new(Bytes::from(payload.as_slice().to_vec())))
        .map_err(|_| "request_build_error".to_string())?;
    let res = sender
        .send_request(req)
        .await
        .map_err(|_| "login_transport_error".to_string())?;
    let status = res.status();
    if !status.is_success() {
        let _ = Limited::new(res.into_body(), N8N_LOGIN_BODY_CAP)
            .collect()
            .await;
        return Err(format!("status_{}", status.as_u16()));
    }
    let update = extract_n8n_auth_update(res.headers());
    let _ = Limited::new(res.into_body(), N8N_LOGIN_BODY_CAP)
        .collect()
        .await;
    match update {
        Some(CookieUpdate::Set { value, max_age }) => Ok((value, max_age)),
        _ => Err("missing_cookie".to_string()),
    }
}

/// A WebSocket opening handshake (RFC 6455 §4.1): a GET with the upgrade tokens, a key and version 13.
pub(crate) fn is_ws_handshake(method: &Method, h: &HeaderMap) -> bool {
    let token = |name: HeaderName, want: &str| {
        h.get_all(name).iter().any(|v| {
            v.to_str()
                .is_ok_and(|s| s.split(',').any(|t| t.trim().eq_ignore_ascii_case(want)))
        })
    };
    *method == Method::GET
        && token(header::UPGRADE, "websocket")
        && token(header::CONNECTION, "upgrade")
        && h.get(header::SEC_WEBSOCKET_VERSION)
            .is_some_and(|v| v.as_bytes() == b"13")
        && h.get(header::SEC_WEBSOCKET_KEY)
            .is_some_and(|v| !v.as_bytes().is_empty())
}

/// Hermes Desktop opens the gateway socket from its `file://` page, so the handshake carries
/// `Origin: file://` (or `null`) that no setting can remove. For a token holder that is let through
/// on that one request: a WebSocket handshake to the gateway socket. Every other request, and every
/// other origin, stays refused; a cookie-only handshake never gets here (it needs its own origin).
fn desktop_gateway_dial(
    method: &Method,
    h: &HeaderMap,
    uri: &axum::http::Uri,
    prefix: &str,
) -> bool {
    prefix == HERMES_PREFIX
        && workspace_token::desktop_origin(h)
        && is_ws_handshake(method, h)
        && uri.path_and_query().is_some_and(|pq| {
            workspace_token::is_gateway_socket(&upstream_target_at(prefix, pq.as_str()))
        })
}

/// The browser's `Origin` names this very site (same authority as `Host`). A WebSocket is not covered by
/// CORS or by the CSRF token, so a handshake without a matching `Origin` is refused whatever the cookie says.
fn origin_is_own(h: &HeaderMap) -> bool {
    let (Some(origin), Some(host)) = (
        h.get(header::ORIGIN).and_then(|v| v.to_str().ok()),
        h.get(header::HOST).and_then(|v| v.to_str().ok()),
    ) else {
        return false;
    };
    let authority = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"));
    !host.is_empty() && authority.is_some_and(|a| a.eq_ignore_ascii_case(host))
}

fn ws_slots() -> &'static Arc<Semaphore> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SLOTS.get_or_init(|| Arc::new(Semaphore::new(WS_MAX_OPEN)))
}

fn hermes_http_slots() -> &'static Arc<Semaphore> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SLOTS.get_or_init(|| Arc::new(Semaphore::new(HERMES_HTTP_MAX_OPEN)))
}

/// Who holds a request: the browser's session, or a `workspace:hermes` token (workspace_token.rs).
enum Holder {
    Session(server_auth::Creds),
    Token(zeroize::Zeroizing<String>),
}

/// What an open websocket needs to ask again whether its holder is still the owner: the credentials of the
/// handshake request, which are never sent upstream.
struct Recheck {
    app: Arc<App>,
    holder: Holder,
    every: Duration,
}

/// True while the session is still a valid owner (Admin) session, by the same gate as the HTTP requests, or
/// the token is still live (not revoked, not expired, its account still an administrator) and has no Diary lock.
/// Fails closed: a store that cannot answer ends the socket (the dashboard reconnects on its own).
async fn still_owner(r: &Recheck) -> bool {
    match &r.holder {
        Holder::Session(creds) => {
            let layer = Arc::clone(&r.app.identity);
            let creds = creds.clone();
            let now = identity::now_ms();
            matches!(
                tokio::task::spawn_blocking(move || layer.gate_embedded_blocking(&creds, now)).await,
                Ok(Ok(id)) if id.user.role == server_auth::Role::Admin
            )
        }
        // A key that gets the Diary lock while its socket is open loses the socket.
        Holder::Token(token) => match workspace_token::verify(&r.app, token.clone()).await {
            Ok(info) => {
                !crate::hermes_diary_bridge::diary_egress_tainted_for_token(
                    &r.app,
                    &info.user_id,
                    &info.token_id,
                )
                .await
            }
            Err(_) => false,
        },
    }
}

/// The handshake's address with a one-use gateway ticket, asked from Hermes with its own token in a
/// header and nothing else of the caller's but where it came from. `None` when Hermes gave none.
async fn ticketed(
    app: &App,
    target: &Target,
    h: &HeaderMap,
    peer: SocketAddr,
    path_and_query: &str,
) -> Option<String> {
    const CAP: usize = 4 * 1024;
    let all = upstream_headers(
        app,
        peer,
        h,
        HERMES_PREFIX,
        workspace_token::TICKET_PATH,
        false,
        None,
    );
    let mut headers = HeaderMap::new();
    for name in [
        "host",
        "authorization",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-forwarded-prefix",
    ] {
        if let Some(v) = all.get(name) {
            headers.insert(HeaderName::from_static(name), v.clone());
        }
    }
    let mut req = Request::new(Limited::new(Body::empty(), BODY_CAP));
    *req.method_mut() = Method::POST;
    *req.uri_mut() = workspace_token::ticket_target(path_and_query)
        .parse()
        .ok()?;
    *req.headers_mut() = headers;
    let (res, guard) = send_upstream(target, HERMES_PREFIX, false, req)
        .await
        .ok()?;
    if res.status() != StatusCode::OK {
        return None;
    }
    let read = tokio::time::timeout(HEADER_TIMEOUT, Limited::new(res.into_body(), CAP).collect());
    let body = read.await.ok()?.ok()?;
    drop(guard);
    workspace_token::with_ticket(path_and_query, &body.to_bytes())
}

/// The upstream status rewritten for a token client; nothing of the upstream response's headers crosses.
async fn status_answer(res: Response<hyper::body::Incoming>, guard: AbortOnDrop) -> Response<Body> {
    const CAP: usize = 256 * 1024;
    const BAD: &str = "the workspace did not answer its status";
    if res.status() != StatusCode::OK {
        return deny(StatusCode::BAD_GATEWAY, BAD);
    }
    let read = tokio::time::timeout(HEADER_TIMEOUT, Limited::new(res.into_body(), CAP).collect());
    let body = read.await;
    drop(guard);
    let Ok(Ok(body)) = body else {
        return deny(StatusCode::BAD_GATEWAY, BAD);
    };
    match workspace_token::token_mode_status(&body.to_bytes()) {
        Some(status) => reply::json(StatusCode::OK, &status, true),
        None => deny(StatusCode::BAD_GATEWAY, BAD),
    }
}

/// Answers the client's handshake with Hermes's 101 and joins the two upgraded sockets. Only the handshake
/// answer headers cross; the relay copies bytes both ways until either side closes, the lifetime ends, or a
/// periodic re-check finds the session is no longer a valid owner session (sign-out, revoke, demotion): then
/// both sides are closed.
fn relay_websocket(
    mut res: Response<hyper::body::Incoming>,
    on_client: hyper::upgrade::OnUpgrade,
    guard: AbortOnDrop,
    permit: OwnedSemaphorePermit,
    recheck: Recheck,
) -> Response<Body> {
    let Some(accept) = res.headers().get(header::SEC_WEBSOCKET_ACCEPT).cloned() else {
        return deny(
            StatusCode::BAD_GATEWAY,
            "the workspace did not complete the handshake",
        );
    };
    let mut out = Response::new(Body::empty());
    *out.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let h = out.headers_mut();
    h.insert(header::SEC_WEBSOCKET_ACCEPT, accept);
    for name in [
        header::SEC_WEBSOCKET_PROTOCOL,
        header::SEC_WEBSOCKET_EXTENSIONS,
    ] {
        if let Some(v) = res.headers().get(&name) {
            h.insert(name, v.clone());
        }
    }
    h.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    let on_up = hyper::upgrade::on(&mut res);
    tokio::spawn(async move {
        let _keep = (guard, permit);
        let (Ok(client), Ok(up)) = tokio::join!(on_client, on_up) else {
            return;
        };
        let mut client = hyper_util::rt::TokioIo::new(client);
        let mut up = hyper_util::rt::TokioIo::new(up);
        let copy = tokio::io::copy_bidirectional(&mut client, &mut up);
        tokio::pin!(copy);
        let end = tokio::time::sleep(WS_MAX_LIFETIME);
        tokio::pin!(end);
        let mut tick =
            tokio::time::interval_at(tokio::time::Instant::now() + recheck.every, recheck.every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = &mut copy => return,
                _ = &mut end => return,
                _ = tick.tick() => {
                    if !still_owner(&recheck).await {
                        return;
                    }
                }
            }
        }
    });
    out
}

fn workspace_cookie_header(
    h: &HeaderMap,
    strip_n8n_auth: bool,
    injected_n8n_auth: Option<&str>,
) -> Option<HeaderValue> {
    let mut cookies: Vec<String> = h
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|raw| workspace_cookies_for(raw, strip_n8n_auth))
        .collect();
    if let Some(auth) = injected_n8n_auth {
        cookies.push(format!("{N8N_AUTH_COOKIE}={auth}"));
    }
    if cookies.is_empty() {
        return None;
    }
    let mut v = HeaderValue::from_str(&cookies.join("; ")).ok()?;
    if injected_n8n_auth.is_some() {
        v.set_sensitive(true);
    }
    Some(v)
}

/// The request to the workspace: Noevia credentials out, forwarding headers rebuilt.
fn upstream_headers(
    app: &App,
    peer: SocketAddr,
    h: &HeaderMap,
    prefix: &str,
    target_path: &str,
    strip_n8n_auth: bool,
    injected_n8n_auth: Option<&str>,
) -> HeaderMap {
    let own_host = h.get(header::HOST).cloned();
    let https = app.config.trust_proxy
        && h.get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"));
    let client = crate::legacy_proxy::client_address(app.config.trust_proxy, peer.ip(), h);
    let mut out = HeaderMap::new();
    for (name, value) in h {
        let n = name.as_str();
        if DROPPED_REQUEST.contains(&n)
            || n == "cookie"
            || n.starts_with("x-noevia-")
            || n.starts_with("x-hermes-")
        {
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    strip_hop_by_hop(&mut out);
    if let Some(v) = workspace_cookie_header(h, strip_n8n_auth, injected_n8n_auth) {
        out.insert(header::COOKIE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&client) {
        out.insert("x-forwarded-for", v);
    }
    if let Some(host) = own_host {
        out.insert("x-forwarded-host", host);
    }
    out.insert(
        "x-forwarded-proto",
        HeaderValue::from_static(if https { "https" } else { "http" }),
    );
    if prefix == HERMES_PREFIX {
        if is_hermes_html_path(target_path) {
            // #4041: request an uncompressed, uncached full body on HTML paths only so remote
            // Google Fonts `<link>` tags are always stripped and never bypassed by gzip/br or
            // 304/206 responses, while leaving JS/CSS caching, media Range (206), static assets,
            // and API ETag polling completely intact.
            out.insert(
                header::ACCEPT_ENCODING,
                HeaderValue::from_static("identity"),
            );
            out.remove(header::IF_NONE_MATCH);
            out.remove(header::IF_MODIFIED_SINCE);
            out.remove(header::RANGE);
        }
        out.insert(
            "x-forwarded-prefix",
            HeaderValue::from_static(HERMES_PREFIX),
        );
        if let Some(token) = app.config.workspace_hermes_token.as_ref() {
            if let Some(v) = crate::bearer::bearer(token.as_str()) {
                out.insert(header::AUTHORIZATION, v);
            }
        }
    }
    out
}

/// This front's headers in place of the workspace's, its cookies pinned, its redirects kept inside.
fn pin_response(
    h: &mut HeaderMap,
    status: StatusCode,
    prefix: &str,
    own_host: Option<&str>,
    workflow_page: bool,
    strip_n8n_auth: bool,
) {
    for name in DROPPED_RESPONSE {
        h.remove(*name);
    }
    let cookies: Vec<String> = h
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter(|line| !(strip_n8n_auth && is_n8n_auth_set_cookie(line)))
        .filter_map(|line| pin_set_cookie(line, prefix))
        .collect();
    h.remove(header::SET_COOKIE);
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(&c) {
            h.append(header::SET_COOKIE, v);
        }
    }
    if status.is_redirection() {
        if let Some(loc) = h.get(header::LOCATION).and_then(|v| v.to_str().ok()) {
            let pinned = pin_location(loc, prefix, own_host);
            if let Ok(v) = HeaderValue::from_str(&pinned) {
                h.insert(header::LOCATION, v);
            }
        }
    }
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(workspace_csp(prefix, workflow_page)),
    );
    h.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        header::STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static(reply::HSTS),
    );
    h.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static(reply::PERMISSIONS_POLICY),
    );
    h.append(header::VARY, HeaderValue::from_static("Cookie"));
}

/// Answers one request under the workspace subpath `prefix` ([`N8N_PREFIX`] or [`HERMES_PREFIX`]). The
/// caller has checked [`owns`] / [`owns_hermes`] and that the feature is on.
pub async fn serve(
    app: &Arc<App>,
    prefix: &'static str,
    target: &Target,
    req: Request<Body>,
    peer: SocketAddr,
) -> Response<Body> {
    let path = req.uri().path().to_string();
    // The path Node/URL parsing would see must be the path we were given, and plain.
    if !path_is_plain(&path)
        || identity::whatwg_pathname_of(req.uri()).as_deref() != Some(path.as_str())
    {
        return deny(StatusCode::BAD_REQUEST, "bad path");
    }
    let mut req = req;
    // Only the Hermes workspace may upgrade; take the client's upgrade handle before the request is split.
    let on_client = (prefix == HERMES_PREFIX).then(|| hyper::upgrade::on(&mut req));
    let (parts, body) = req.into_parts();
    // A native app's `workspace:hermes` token (workspace_token.rs). Without one this is the browser's request
    // and the cookie rules apply unchanged; with one, the token rules apply and any cookie is ignored.
    let presented = if prefix == HERMES_PREFIX {
        workspace_token::presented(
            &parts.headers,
            parts.uri.query(),
            wants_upgrade(&parts.headers),
        )
    } else {
        workspace_token::Presented::None
    };
    let (holder, user_id) = match presented {
        workspace_token::Presented::None => {
            if prefix == HERMES_PREFIX
                && workspace_token::is_first_probe(&parts.method, &path, &parts.headers)
            {
                match workspace_token::probe_allowed(app, &parts.headers, peer).await {
                    Err(refused) => return *refused,
                    Ok(true) => {
                        return reply::json(
                            StatusCode::OK,
                            &workspace_token::signed_out_status(),
                            true,
                        )
                    }
                    Ok(false) => {}
                }
            }
            let creds = identity::creds_of(&parts);
            let layer = Arc::clone(&app.identity);
            let asked = creds.clone();
            let now = identity::now_ms();
            let who = match tokio::task::spawn_blocking(move || {
                layer.gate_embedded_blocking(&asked, now)
            })
            .await
            {
                Ok(Ok(id)) => id,
                Ok(Err(rejection)) => return rejection.into_response(),
                Err(_) => return identity::Rejection::Unavailable.into_response(),
            };
            if who.user.role != server_auth::Role::Admin {
                return deny(StatusCode::FORBIDDEN, "owner only");
            }
            (Holder::Session(creds), who.user.id)
        }
        workspace_token::Presented::Token(token) => {
            if workspace_token::foreign_origin(&parts.headers, origin_is_own)
                && !desktop_gateway_dial(&parts.method, &parts.headers, &parts.uri, prefix)
            {
                return deny(StatusCode::FORBIDDEN, "cross-origin request refused");
            }
            if let Some(refused) = workspace_token::throttled(app, &parts.headers, peer) {
                return refused;
            }
            match workspace_token::verify(app, token.clone()).await {
                Ok(info) => {
                    // The Diary lock goes by the key that was verified here, whatever else the request carries: a cookie
                    // beside a locked key does not open it. The account comes first: a change of account
                    // (a cookie of somebody else's) forgets the key.
                    crate::egress::set_current_tenant(&info.user_id);
                    crate::egress::set_current_credential_scope(
                        crate::egress::CredentialScope::ServiceToken {
                            token_id: info.token_id,
                        },
                    );
                    (Holder::Token(token), info.user_id)
                }
                Err(why) => return workspace_token::refuse(app, &parts.headers, peer, why),
            }
        }
        workspace_token::Presented::Conflicting => {
            return workspace_token::refuse(app, &parts.headers, peer, ServiceTokenDenied::Invalid)
        }
    };
    // R5-2: Gate BOTH /app/n8n/* AND /app/hermes/* when the authenticated tenant is Diary-tainted.
    crate::egress::set_current_tenant(&user_id);
    if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &user_id).await {
        return refused;
    }
    let by_token = matches!(holder, Holder::Token(_));
    let asks_status =
        by_token && parts.method == Method::GET && path == workspace_token::STATUS_PATH;
    let recheck = Recheck {
        app: Arc::clone(app),
        holder,
        every: app.config.workspace_ws_recheck,
    };
    if path == prefix {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::PERMANENT_REDIRECT;
        if let Ok(to) = HeaderValue::from_str(&format!("{prefix}/")) {
            res.headers_mut().insert(header::LOCATION, to);
        }
        reply::security_headers(res.headers_mut(), false);
        return res;
    }
    // A token opens the chat and nothing else, whatever Hermes would mint for the deployment token.
    if by_token && prefix == HERMES_PREFIX {
        let seen_by_hermes = parts
            .uri
            .path_and_query()
            .map_or_else(|| "/".into(), |pq| upstream_target_at(prefix, pq.as_str()));
        if let Err(why) = workspace_token::token_may(
            &parts.method,
            &seen_by_hermes,
            wants_upgrade(&parts.headers),
            &parts.headers,
        ) {
            return deny(StatusCode::FORBIDDEN, why);
        }
    }
    let mut ws_permit = None;
    if wants_upgrade(&parts.headers) {
        if prefix != HERMES_PREFIX || !is_ws_handshake(&parts.method, &parts.headers) {
            return deny(
                StatusCode::NOT_IMPLEMENTED,
                "this workspace is reached over plain HTTP and server-sent events only",
            );
        }
        if !by_token && !origin_is_own(&parts.headers) {
            return deny(StatusCode::FORBIDDEN, "cross-origin websocket refused");
        }
        match Arc::clone(ws_slots()).try_acquire_owned() {
            Ok(p) => ws_permit = Some(p),
            Err(_) => return deny(StatusCode::SERVICE_UNAVAILABLE, "too many open sessions"),
        }
    }
    let ws = ws_permit.is_some();
    let own_host = parts
        .headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let mut up_parts = parts;
    let target_uri = up_parts
        .uri
        .path_and_query()
        .map(|pq| upstream_target_at(prefix, pq.as_str()))
        .unwrap_or_else(|| "/".into());
    let target_uri = if prefix == HERMES_PREFIX {
        let bare = workspace_token::without_token_params(&target_uri, by_token);
        if by_token
            && ws
            && app.config.workspace_hermes_token.is_some()
            && workspace_token::needs_ticket(&bare, &up_parts.headers)
        {
            let asked = tokio::time::timeout(
                TICKET_TIMEOUT,
                ticketed(app, target, &up_parts.headers, peer, &bare),
            );
            let Some(with) = asked.await.ok().flatten() else {
                return deny(
                    StatusCode::BAD_GATEWAY,
                    "the workspace did not open a session",
                );
            };
            with
        } else {
            bare
        }
    } else {
        target_uri
    };
    let Ok(uri) = target_uri.parse::<axum::http::Uri>() else {
        return deny(StatusCode::BAD_REQUEST, "bad path");
    };
    let declared = up_parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<usize>().ok());
    if declared.is_some_and(|n| n > BODY_CAP) {
        return deny(StatusCode::PAYLOAD_TOO_LARGE, "request too large");
    }
    let workflow_page = is_workflow_page(&path);
    let n8n_bridge = (prefix == N8N_PREFIX)
        .then(|| app.workspace_n8n_auth.as_ref())
        .flatten();
    let manage_n8n_auth = n8n_bridge.is_some();
    let inject_n8n_auth =
        manage_n8n_auth && should_inject_n8n_auth(&up_parts.method, &target_uri, workflow_page);
    let can_retry_401 = inject_n8n_auth
        && matches!(up_parts.method, Method::GET | Method::HEAD)
        && declared.unwrap_or(0) == 0
        && !up_parts.headers.contains_key(header::TRANSFER_ENCODING);
    let retry_ctx = can_retry_401.then(|| {
        (
            up_parts.method.clone(),
            uri.clone(),
            up_parts.headers.clone(),
        )
    });
    let mut injected_cookie = match (n8n_bridge, inject_n8n_auth) {
        (Some(bridge), true) => bridge.acquire(target, &user_id).await,
        _ => None,
    };
    let is_head = up_parts.method == Method::HEAD;
    let mut headers = upstream_headers(
        app,
        peer,
        &up_parts.headers,
        prefix,
        uri.path(),
        manage_n8n_auth,
        injected_cookie.as_deref().map(String::as_str),
    );
    if ws {
        // Hop-by-hop headers were stripped above; this one request is a deliberate upgrade.
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
    up_parts.headers = headers;
    up_parts.version = axum::http::Version::HTTP_11;
    up_parts.uri = uri;
    let upstream_req = Request::from_parts(up_parts, Limited::new(body, BODY_CAP));

    let (mut res, mut guard) = match send_upstream(target, prefix, ws, upstream_req).await {
        Ok(ok) => ok,
        Err((status, msg)) => return deny(status, msg),
    };
    if res.status() == StatusCode::UNAUTHORIZED {
        if let (Some(bridge), Some(used)) = (n8n_bridge, injected_cookie.as_ref()) {
            if let Some((retry_method, retry_uri, orig_headers)) = retry_ctx {
                if let Some(fresh) = bridge
                    .refresh_after_unauthorized(target, &user_id, used.as_str())
                    .await
                {
                    let retry_headers = upstream_headers(
                        app,
                        peer,
                        &orig_headers,
                        prefix,
                        retry_uri.path(),
                        manage_n8n_auth,
                        Some(fresh.as_str()),
                    );
                    let mut retry_req = Request::new(Limited::new(Body::empty(), BODY_CAP));
                    *retry_req.method_mut() = retry_method;
                    *retry_req.uri_mut() = retry_uri;
                    *retry_req.version_mut() = axum::http::Version::HTTP_11;
                    *retry_req.headers_mut() = retry_headers;
                    drop(res);
                    drop(guard);
                    match send_upstream(target, prefix, false, retry_req).await {
                        Ok((retry_res, retry_guard)) => {
                            res = retry_res;
                            guard = retry_guard;
                            injected_cookie = Some(fresh);
                        }
                        Err((status, msg)) => return deny(status, msg),
                    }
                }
            } else {
                bridge.invalidate_if(used.as_str()).await;
            }
        }
    }
    if let (true, StatusCode::SWITCHING_PROTOCOLS, Some(on_client), Some(permit)) =
        (ws, res.status(), on_client, ws_permit)
    {
        return relay_websocket(res, on_client, guard, permit, recheck);
    }
    if asks_status {
        return status_answer(res, guard).await;
    }
    let (mut rparts, incoming) = res.into_parts();
    if let Some(bridge) = n8n_bridge {
        if inject_n8n_auth {
            bridge
                .observe_response(
                    &rparts.headers,
                    injected_cookie.as_deref().map(String::as_str),
                )
                .await;
        }
    }
    strip_hop_by_hop(&mut rparts.headers);
    pin_response(
        &mut rparts.headers,
        rparts.status,
        prefix,
        own_host.as_deref(),
        workflow_page,
        manage_n8n_auth,
    );
    if prefix == HERMES_PREFIX && rparts.status.is_success() && is_hermes_html_ct(&rparts.headers) {
        if is_head {
            mark_hermes_head_rewritable(&mut rparts.headers);
            let body = UpstreamBody::new(incoming, guard);
            return Response::from_parts(rparts, Body::new(body));
        }
        let Some(enc) = hermes_body_encoding(&rparts.headers) else {
            // Fail closed if upstream returns an unsupported/stacked Content-Encoding on HTML
            // instead of forwarding unstripped HTML past the rewriter (#4041).
            return deny(
                StatusCode::BAD_GATEWAY,
                "the workspace returned an unreadable page",
            );
        };
        let collected = match tokio::time::timeout(
            HERMES_HTML_BODY_TIMEOUT,
            Limited::new(UpstreamBody::new(incoming, guard), HERMES_HTML_CAP).collect(),
        )
        .await
        {
            Ok(Ok(collected)) => collected,
            Ok(Err(_)) => {
                return deny(
                    StatusCode::BAD_GATEWAY,
                    "the workspace returned an unreadable page",
                );
            }
            Err(_) => {
                eprintln!("[workspace-proxy] hermes html body collection timeout");
                return deny(StatusCode::GATEWAY_TIMEOUT, "the workspace took too long");
            }
        };
        let raw = collected.to_bytes();
        let Ok(decoded_owned) = decode_hermes_body(&raw, enc, HERMES_HTML_CAP) else {
            return deny(
                StatusCode::BAD_GATEWAY,
                "the workspace returned an unreadable page",
            );
        };
        let view: &[u8] = decoded_owned.as_deref().unwrap_or(&raw);
        if let Ok(html) = std::str::from_utf8(view) {
            let cleaned = strip_hermes_google_fonts(html);
            if cleaned.len() != html.len() {
                mark_hermes_rewritten(&mut rparts.headers, cleaned.len());
                return Response::from_parts(rparts, Body::from(cleaned));
            }
        }
        return Response::from_parts(rparts, Body::from(raw));
    }
    let body = UpstreamBody::new(incoming, guard);
    if prefix == HERMES_PREFIX && !is_event_stream(&rparts.headers) {
        // Exempt `text/event-stream` (SSE) responses from the idle timeout so legitimately
        // long-lived event streams are not terminated during quiet periods.
        return Response::from_parts(
            rparts,
            Body::new(IdleTimeoutBody::new(
                body,
                app.config.workspace_hermes_body_idle,
            )),
        );
    }
    Response::from_parts(rparts, Body::new(body))
}

/// Upper bound for buffering a proxied Hermes HTML shell to strip remote Google Fonts links (#4041).
const HERMES_HTML_CAP: usize = 512 * 1024;

/// True when a Hermes upstream path may serve an HTML shell whose remote Google Fonts `<link>`
/// tags should be stripped. Static assets (JS, CSS, media, images, fonts, JSON) and `/api/` /
/// `/ws` routes return `false` so browser `Range` (206), `If-None-Match` (304), and
/// `Accept-Encoding` stay intact (`HERMES_CSP` already blocks any runtime third-party egress).
fn is_hermes_html_path(path: &str) -> bool {
    let trimmed = path.trim_start_matches('/');
    if trimmed == "api"
        || trimmed.starts_with("api/")
        || trimmed == "ws"
        || trimmed.starts_with("ws/")
    {
        return false;
    }
    if trimmed.is_empty() || path.ends_with('/') {
        return true;
    }
    let last_seg = trimmed.rsplit('/').next().unwrap_or("");
    let Some((_, ext)) = last_seg.rsplit_once('.') else {
        return true;
    };
    ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HermesEncoding {
    Identity,
    Gzip,
    Brotli,
}

/// Inspects *all* `Content-Encoding` header values (multiple headers or comma-separated tokens).
/// Returns `None` for stacked or unknown encodings that cannot be safely decoded for rewriting.
fn hermes_body_encoding(h: &HeaderMap) -> Option<HermesEncoding> {
    let mut non_identity: Option<HermesEncoding> = None;
    for val in h.get_all(header::CONTENT_ENCODING) {
        let s = val.to_str().ok()?;
        for token in s.split(',') {
            let tok = token.trim();
            if tok.is_empty() || tok.eq_ignore_ascii_case("identity") {
                continue;
            }
            let enc = if tok.eq_ignore_ascii_case("gzip") || tok.eq_ignore_ascii_case("x-gzip") {
                HermesEncoding::Gzip
            } else if tok.eq_ignore_ascii_case("br") {
                HermesEncoding::Brotli
            } else {
                return None;
            };
            if non_identity.is_some() {
                return None;
            }
            non_identity = Some(enc);
        }
    }
    Some(non_identity.unwrap_or(HermesEncoding::Identity))
}

/// Decodes a compressed Hermes HTML/JS response up to `cap` bytes (rejecting oversized bodies).
fn decode_hermes_body(raw: &[u8], enc: HermesEncoding, cap: usize) -> Result<Option<Vec<u8>>, ()> {
    use std::io::Read;
    match enc {
        HermesEncoding::Identity => Ok(None),
        HermesEncoding::Gzip => {
            let mut dec = flate2::read::GzDecoder::new(raw).take(cap.saturating_add(1) as u64);
            let mut out = Vec::new();
            dec.read_to_end(&mut out).map_err(|_| ())?;
            if out.len() > cap {
                return Err(());
            }
            Ok(Some(out))
        }
        HermesEncoding::Brotli => {
            let mut dec = brotli::Decompressor::new(raw, 4096).take(cap.saturating_add(1) as u64);
            let mut out = Vec::new();
            dec.read_to_end(&mut out).map_err(|_| ())?;
            if out.len() > cap {
                return Err(());
            }
            Ok(Some(out))
        }
    }
}

/// Updates headers after rewriting a proxied Hermes HTML/JS body so stale upstream validators
/// (`ETag`, `Last-Modified`, `Accept-Ranges`, `Expires`, `Content-Encoding`) and `immutable`
/// cache directives cannot cause browsers to retain or 304-revalidate an unrewritten chunk (#4041).
fn mark_hermes_rewritten(h: &mut HeaderMap, new_len: usize) {
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(new_len));
    h.remove(header::CONTENT_ENCODING);
    h.remove(header::ETAG);
    h.remove(header::LAST_MODIFIED);
    h.remove(header::ACCEPT_RANGES);
    h.remove(header::EXPIRES);
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
}

/// Strips upstream validators and `Content-Length` on `HEAD` responses for rewritable Hermes
/// HTML/JS assets so browsers do not cache stale immutable metadata before a rewritten `GET`.
fn mark_hermes_head_rewritable(h: &mut HeaderMap) {
    h.remove(header::CONTENT_LENGTH);
    h.remove(header::ETAG);
    h.remove(header::LAST_MODIFIED);
    h.remove(header::ACCEPT_RANGES);
    h.remove(header::EXPIRES);
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
}

fn is_hermes_html_ct(h: &HeaderMap) -> bool {
    h.get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html"))
        })
}

fn is_event_stream(h: &HeaderMap) -> bool {
    h.get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
        })
}

/// Wraps an `UpstreamBody` with a per-frame idle timeout so a stalled non-SSE Hermes HTTP
/// upstream cannot hold a `hermes_http_slots` permit indefinitely. On timeout, `inner` is
/// dropped immediately to abort the connection driver task and release the slot.
struct IdleTimeoutBody {
    inner: Option<UpstreamBody>,
    idle: Duration,
    timer: std::pin::Pin<Box<tokio::time::Sleep>>,
}

impl IdleTimeoutBody {
    fn new(inner: UpstreamBody, idle: Duration) -> Self {
        let timer = Box::pin(tokio::time::sleep(idle));
        Self {
            inner: Some(inner),
            idle,
            timer,
        }
    }
}

impl http_body::Body for IdleTimeoutBody {
    type Data = axum::body::Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        use std::future::Future;
        use std::task::Poll;
        let Some(inner) = self.inner.as_mut() else {
            return Poll::Ready(None);
        };
        match std::pin::Pin::new(inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                let deadline = tokio::time::Instant::now() + self.idle;
                self.timer.as_mut().reset(deadline);
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(err))) => Poll::Ready(Some(Err(std::io::Error::other(err)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => match self.timer.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    // Drop `UpstreamBody` immediately to abort the driver task and release the slot.
                    self.inner = None;
                    eprintln!("[workspace-proxy] hermes response body idle timeout");
                    Poll::Ready(Some(Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "upstream response body idle timeout",
                    ))))
                }
                Poll::Pending => Poll::Pending,
            },
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner
            .as_ref()
            .is_none_or(http_body::Body::is_end_stream)
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner
            .as_ref()
            .map_or_else(http_body::SizeHint::default, http_body::Body::size_hint)
    }
}

/// #4041: removes remote Google Fonts `<link ...>` tags (`fonts.googleapis.com` /
/// `fonts.gstatic.com`) from proxied Hermes HTML so the dashboard makes zero third-party font
/// requests and logs zero CSP violations against `style-src 'self' 'unsafe-inline'`.
fn strip_hermes_google_fonts(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0;
    let mut last = 0;
    while i < bytes.len() {
        let is_link = bytes.get(i) == Some(&b'<')
            && bytes
                .get(i + 1..i + 5)
                .is_some_and(|w| w.eq_ignore_ascii_case(b"link"))
            && bytes.get(i + 5).is_some_and(u8::is_ascii_whitespace);
        if is_link {
            let mut j = i + 5;
            let mut quote: Option<u8> = None;
            while let Some(&b) = bytes.get(j) {
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    break;
                }
                j += 1;
            }
            if bytes.get(j) == Some(&b'>') {
                let end = j + 1;
                if let Some(tag) = html.get(i..end) {
                    let lower = tag.to_ascii_lowercase();
                    if lower.contains("fonts.googleapis.com") || lower.contains("fonts.gstatic.com")
                    {
                        if let Some(prefix) = html.get(last..i) {
                            out.push_str(prefix);
                        }
                        last = end;
                    }
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    if let Some(tail) = html.get(last..) {
        out.push_str(tail);
    }
    out
}

async fn send_upstream(
    target: &Target,
    prefix: &str,
    ws: bool,
    mut upstream_req: Request<Limited<Body>>,
) -> Result<(Response<hyper::body::Incoming>, AbortOnDrop), (StatusCode, &'static str)> {
    const UNAVAILABLE: (StatusCode, &str) =
        (StatusCode::BAD_GATEWAY, "the workspace is not answering");
    let http_permit = if prefix == HERMES_PREFIX && !ws {
        match tokio::time::timeout(
            HERMES_HTTP_QUEUE_TIMEOUT,
            Arc::clone(hermes_http_slots()).acquire_owned(),
        )
        .await
        {
            Ok(Ok(permit)) => Some(permit),
            _ => {
                eprintln!("[workspace-proxy] upstream slot queue timeout prefix={prefix}");
                return Err((StatusCode::SERVICE_UNAVAILABLE, "the workspace is busy"));
            }
        }
    } else {
        None
    };
    if prefix == HERMES_PREFIX && !ws {
        // Ask the upstream to close after each non-WS HTTP response so keep-alive sockets do not
        // linger in the upstream relay pool.
        upstream_req
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    let (mut sender, conn) = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        crate::egress::http1_connect_and_handshake(target.host.as_str(), target.port, true),
    )
    .await
    {
        Ok(Ok(pair)) => pair,
        Ok(Err(crate::egress::Http1ConnectError::DiaryTainted)) => {
            return Err((StatusCode::FORBIDDEN, crate::egress::TAINTED_ERR_CODE));
        }
        Ok(Err(_)) => {
            eprintln!(
                "[workspace-proxy] upstream connect failed prefix={prefix} reason=connect_error"
            );
            return Err(UNAVAILABLE);
        }
        Err(_) => {
            eprintln!("[workspace-proxy] upstream connect failed prefix={prefix} reason=timeout");
            return Err(UNAVAILABLE);
        }
    };
    let driver = if ws {
        tokio::spawn(conn.with_upgrades())
    } else {
        tokio::spawn(async move {
            // Keep the slot until `conn` (and its TCP socket) completes or is aborted.
            let _permit = http_permit;
            conn.await
        })
    };
    let guard = AbortOnDrop::new(driver.abort_handle());
    let res = match tokio::time::timeout(HEADER_TIMEOUT, sender.send_request(upstream_req)).await {
        Ok(Ok(res)) => res,
        Ok(Err(_)) => {
            eprintln!("[workspace-proxy] upstream send failed prefix={prefix} reason=send_error");
            return Err(UNAVAILABLE);
        }
        Err(_) => {
            eprintln!("[workspace-proxy] upstream send failed prefix={prefix} reason=timeout");
            return Err((StatusCode::GATEWAY_TIMEOUT, "the workspace took too long"));
        }
    };
    Ok((res, guard))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn the_hermes_subpath_is_its_own_and_stripped_like_the_other() {
        assert!(
            owns_hermes("/app/hermes")
                && owns_hermes("/app/hermes/")
                && owns_hermes("/app/hermes/api/x")
        );
        assert!(
            !owns_hermes("/app/hermesx") && !owns_hermes("/app/herme") && !owns_hermes("/app/n8n/")
        );
        assert!(!owns("/app/hermes/") && !owns("/app/hermes"));
        for (path, want) in [
            ("/app/hermes/", "/"),
            ("/app/hermes/assets/a.js?v=2", "/assets/a.js?v=2"),
            ("/app/hermes?x=1", "/?x=1"),
            ("/app/hermes/healthz", "/healthz"),
        ] {
            assert_eq!(upstream_target_at(HERMES_PREFIX, path), want, "{path}");
        }
        // Another workspace's prefix is not stripped.
        assert_eq!(
            upstream_target_at(HERMES_PREFIX, "/app/n8n/x"),
            "/app/n8n/x"
        );
        // Hermes pages are never n8n workflow pages.
        assert!(!is_workflow_page("/app/hermes/webhook/x"));
    }

    #[test]
    fn only_hermes_may_reach_its_market_catalog() {
        assert_eq!(workspace_csp(HERMES_PREFIX, false), HERMES_CSP);
        assert_eq!(workspace_csp(N8N_PREFIX, false), WORKSPACE_CSP);
        assert_eq!(workspace_csp(N8N_PREFIX, true), WORKFLOW_PAGE_SANDBOX);
        // The Hermes policy is the shared one with exactly one origin added to connect-src, nothing else.
        assert_eq!(
            HERMES_CSP,
            WORKSPACE_CSP.replace(
                "connect-src 'self';",
                "connect-src 'self' https://nousresearch.github.io;"
            )
        );
        for refused in [
            "logos.composio.dev",
            "fonts.googleapis.com",
            "fonts.gstatic.com",
            "*",
        ] {
            assert!(!HERMES_CSP.contains(refused), "{refused}");
        }
        assert!(!WORKSPACE_CSP.contains("nousresearch"));
    }

    #[test]
    fn a_bad_hermes_upstream_names_its_own_variable() {
        assert!(Target::parse_named(HERMES_ENV, "http://hermes:8642").is_ok());
        let err = Target::parse_named(HERMES_ENV, "http://example.com:8642").unwrap_err();
        assert!(err.starts_with(HERMES_ENV), "{err}");
        assert!(!err.contains(N8N_ENV), "{err}");
    }

    #[test]
    fn the_upstream_is_one_private_label_or_loopback() {
        assert_eq!(
            Target::parse("http://n8n:5678").unwrap(),
            Target {
                host: "n8n".into(),
                port: 5678
            }
        );
        assert!(Target::parse("http://127.0.0.1:5678/").is_ok());
        for bad in [
            "https://n8n:5678",
            "http://n8n",
            "http://n8n:0",
            "http://n8n:70000",
            "http://example.com:5678",
            "http://n8n.example:5678",
            "http://192.0.2.5:5678",
            "http://8.8.8.8:5678",
            "http://user@n8n:5678",
            "http://n8n:5678/app",
            "http://-n8n:5678",
            "http://N8N:5678",
            "",
        ] {
            assert!(Target::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_prefix_is_stripped_before_the_upstream_is_asked() {
        assert_eq!(upstream_target("/app/n8n/"), "/");
        assert_eq!(
            upstream_target("/app/n8n/assets/app-1.css?v=2"),
            "/assets/app-1.css?v=2"
        );
        assert_eq!(upstream_target("/app/n8n/healthz"), "/healthz");
        assert_eq!(
            upstream_target("/app/n8n/rest/push?pushRef=a"),
            "/rest/push?pushRef=a"
        );
        assert_eq!(
            upstream_target("/app/n8n/webhook-test/x"),
            "/webhook-test/x"
        );
        assert_eq!(upstream_target("/app/n8n?x=1"), "/?x=1");
        // Something that is not under the subpath is not touched.
        assert_eq!(upstream_target("/app/n8nx/y"), "/app/n8nx/y");
    }

    #[test]
    fn only_the_subpath_is_owned() {
        assert!(owns("/app/n8n") && owns("/app/n8n/") && owns("/app/n8n/rest/login"));
        assert!(!owns("/app/n8nx") && !owns("/app/n8") && !owns("/app/hermes/") && !owns("/api/x"));
    }

    #[test]
    fn a_path_cannot_climb_or_hide_a_separator() {
        assert!(path_is_plain("/app/n8n/rest/settings"));
        assert!(path_is_plain("/app/n8n/assets/index-abc.js"));
        for bad in [
            "/app/n8n/../api/x",
            "/app/n8n/./x",
            "/app/n8n//x",
            "/app/n8n/%2e%2e/x",
            "/app/n8n/%2E%2e/x",
            "/app/n8n/a%2fb",
            "/app/n8n/a%5cb",
            "/app/n8n/a\\b",
            "/app/n8n/a%00b",
            "/app/n8n/%252e",
            "/app/n8n/a\tb",
        ] {
            assert!(!path_is_plain(bad), "{bad}");
        }
    }

    fn hm(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    #[test]
    fn the_desktop_origin_is_let_through_for_the_gateway_handshake_only() {
        let shake = [
            ("connection", "Upgrade"),
            ("upgrade", "websocket"),
            ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
            ("sec-websocket-version", "13"),
        ];
        let dial =
            |method: &Method, origin: Option<&str>, upgrade: bool, uri: &str, prefix: &str| {
                let mut pairs: Vec<(&str, &str)> =
                    if upgrade { shake.to_vec() } else { Vec::new() };
                if let Some(origin) = origin {
                    pairs.push(("origin", origin));
                }
                desktop_gateway_dial(method, &hm(&pairs), &uri.parse().unwrap(), prefix)
            };
        let ws = "/app/hermes/api/ws";
        let hermes = HERMES_PREFIX;
        {
            let origin = "file://";
            assert!(
                dial(&Method::GET, Some(origin), true, ws, hermes),
                "{origin}"
            );
            assert!(dial(
                &Method::GET,
                Some(origin),
                true,
                "/app/hermes/api/ws?profile=a",
                hermes
            ));
            // Not a handshake: a plain request at the very same address.
            assert!(
                !dial(&Method::GET, Some(origin), false, ws, hermes),
                "plain {origin}"
            );
            assert!(
                !dial(&Method::POST, Some(origin), true, ws, hermes),
                "post {origin}"
            );
            // Another address, the same handshake.
            for other in [
                "/app/hermes/api/host-terminal",
                "/app/hermes/ws",
                "/app/hermes/api/ws/",
                "/app/hermes/api/sessions",
                "/app/hermes/",
            ] {
                assert!(
                    !dial(&Method::GET, Some(origin), true, other, hermes),
                    "{other}"
                );
            }
            // Another workspace.
            assert!(!dial(
                &Method::GET,
                Some(origin),
                true,
                "/app/n8n/api/ws",
                N8N_PREFIX
            ));
        }
        for origin in [
            None,
            Some("https://evil.example"),
            Some("file:///x"),
            Some("null"),
            Some(""),
        ] {
            assert!(!dial(&Method::GET, origin, true, ws, hermes), "{origin:?}");
        }
    }

    #[test]
    fn only_a_complete_websocket_handshake_counts() {
        let ok = [
            ("connection", "keep-alive, Upgrade"),
            ("upgrade", "WebSocket"),
            ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
            ("sec-websocket-version", "13"),
        ];
        assert!(is_ws_handshake(&Method::GET, &hm(&ok)));
        assert!(!is_ws_handshake(&Method::POST, &hm(&ok)));
        for drop in 0..ok.len() {
            let some: Vec<_> = ok
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != drop)
                .map(|(_, p)| *p)
                .collect();
            assert!(!is_ws_handshake(&Method::GET, &hm(&some)), "without {drop}");
        }
        let mut other = ok.to_vec();
        other[1] = ("upgrade", "h2c");
        assert!(!is_ws_handshake(&Method::GET, &hm(&other)));
        other = ok.to_vec();
        other[3] = ("sec-websocket-version", "8");
        assert!(!is_ws_handshake(&Method::GET, &hm(&other)));
    }

    #[test]
    fn a_websocket_origin_must_be_this_site() {
        let own = |o: &str, host: &str| origin_is_own(&hm(&[("origin", o), ("host", host)]));
        assert!(own("https://noevia.test", "noevia.test"));
        assert!(own("http://127.0.0.1:8080", "127.0.0.1:8080"));
        assert!(own("https://NOEVIA.test", "noevia.test"));
        for (o, h) in [
            ("https://evil.test", "noevia.test"),
            ("https://noevia.test.evil.test", "noevia.test"),
            ("https://noevia.test:444", "noevia.test"),
            ("null", "noevia.test"),
            ("noevia.test", "noevia.test"),
        ] {
            assert!(!own(o, h), "{o} vs {h}");
        }
        assert!(!origin_is_own(&hm(&[("host", "noevia.test")])), "no Origin");
        assert!(
            !origin_is_own(&hm(&[("origin", "https://noevia.test")])),
            "no Host"
        );
    }

    #[test]
    fn the_token_file_must_be_private_and_well_formed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hermes-token-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, body: &str, mode: u32| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
            p.display().to_string()
        };
        let good = "A".repeat(43);
        assert_eq!(
            read_token_file(&write("ok", &format!("{good}\n"), 0o600))
                .unwrap()
                .as_str(),
            good
        );
        let spaced = format!("{good} x");
        for (name, body, mode, why) in [
            ("open", good.as_str(), 0o644, "group/world readable"),
            ("short", "tooshort", 0o600, "short"),
            ("space", spaced.as_str(), 0o600, "inner space"),
            ("empty", "", 0o600, "empty"),
        ] {
            let err = read_token_file(&write(name, body, mode)).unwrap_err();
            assert!(err.starts_with(HERMES_TOKEN_FILE_ENV), "{why}: {err}");
            assert!(!err.contains(&good), "{why}: the error leaks the token");
        }
        assert!(read_token_file("relative/token").is_err());
        assert!(read_token_file(&dir.join("missing").display().to_string()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_noevia_cookie_never_reaches_the_workspace() {
        // All four session/CSRF names in lower, upper, and mixed case, plus several cookies in one header.
        let header = "keep1=v1; cowork_session=s1; __Host-noevia_session=s2; COWORK_SESSION=s3; \
__HOST-NOEVIA_SESSION=s4; cowork_csrf=c1; __Host-noevia_csrf=c2; CoWoRk_CsRf=c3; \
__host-noevia_csrf=c4; noevia_novie_pass=p; n8n-auth=a; n8n-browserId=b";
        assert_eq!(
            workspace_cookies(header).as_deref(),
            Some("keep1=v1; n8n-auth=a; n8n-browserId=b")
        );
        assert_eq!(
            workspace_cookies(
                "cowork_session=s; cowork_csrf=c; __Host-noevia_session=ns; __Host-noevia_csrf=nc; \
COWORK_SESSION=S; COWORK_CSRF=C; __HOST-NOEVIA_SESSION=NS; __HOST-NOEVIA_CSRF=NC"
            ),
            None
        );
        assert_eq!(workspace_cookies(""), None);
    }

    #[test]
    fn several_cookie_headers_strip_all_noevia_names() {
        let mut h = HeaderMap::new();
        h.append(
            header::COOKIE,
            HeaderValue::from_static("keep1=1; __Host-noevia_session=s1; cowork_session=s2"),
        );
        h.append(
            header::COOKIE,
            HeaderValue::from_static("__HOST-NOEVIA_CSRF=c1; CoWoRk_CsRf=c2; n8n-auth=keep2"),
        );
        h.append(
            header::COOKIE,
            HeaderValue::from_static("noevia_novie_pass=p1"),
        );
        let kept = workspace_cookie_header(&h, false, None)
            .expect("expected kept cookies");
        assert_eq!(kept.to_str().unwrap(), "keep1=1; n8n-auth=keep2");
    }

    #[test]
    fn a_workspace_cookie_is_pinned_to_its_subpath() {
        let c = pin_set_cookie(
            "n8n-auth=tok; Path=/; Domain=example.org; Max-Age=3600; HttpOnly; SameSite=Lax; Secure",
            "/app/n8n",
        )
        .unwrap();
        assert!(c.starts_with("n8n-auth=tok; "));
        assert!(c.contains("Max-Age=3600"));
        assert!(c.contains("Path=/app/n8n/"));
        assert!(c.contains("HttpOnly") && c.contains("SameSite=Strict") && c.contains("Secure"));
        assert!(!c.contains("Domain") && !c.contains("Path=/;") && !c.contains("Lax"));
        for forbidden in [
            "cowork_session=x; Path=/",
            "COWORK_SESSION=x; Path=/",
            "cowork_csrf=x; Path=/",
            "Cowork_CSRF=x",
            "__Host-noevia_session=x; Path=/; Secure",
            "__HOST-NOEVIA_SESSION=x; Path=/; Secure",
            "__host-noevia_session=x; Path=/; Secure",
            "__Host-noevia_csrf=x; Path=/; Secure",
            "__HOST-NOEVIA_CSRF=x; Path=/; Secure",
            "__host-noevia_csrf=x; Path=/; Secure",
            "noevia_novie_pass=x; Path=/",
            "garbage",
        ] {
            assert!(
                pin_set_cookie(forbidden, "/app/n8n").is_none(),
                "must refuse Set-Cookie: {forbidden}"
            );
        }
    }

    #[test]
    fn workflow_pages_are_told_apart_from_the_editor() {
        for p in [
            "/app/n8n/webhook/x",
            "/app/n8n/webhook-test/x/y",
            "/app/n8n/webhook-waiting/1",
            "/app/n8n/form/a",
            "/app/n8n/form-test/a",
            "/app/n8n/form-waiting/9",
            "/app/n8n/form",
            "/app/n8n/Webhook/x",
            "/app/n8n/FORM/a",
        ] {
            assert!(is_workflow_page(p), "{p}");
        }
        for p in [
            "/app/n8n/",
            "/app/n8n/home/workflows",
            "/app/n8n/formula",
            "/app/n8n/webhooks",
            "/app/n8n/rest/form/x",
            "/webhook/x",
        ] {
            assert!(!is_workflow_page(p), "{p}");
        }
    }

    #[test]
    fn a_redirect_stays_inside_the_subpath() {
        let p = "/app/n8n";
        assert_eq!(pin_location("/app/n8n/signin", p, None), "/app/n8n/signin");
        assert_eq!(pin_location("/signin", p, None), "/app/n8n/signin");
        assert_eq!(pin_location("/app/n8n/%2e%2e/api/x", p, None), "/app/n8n/");
        assert_eq!(pin_location("/app/n8n/../x?y=1", p, None), "/app/n8n/");
        assert_eq!(pin_location("//evil.test/x", p, None), "/app/n8n/");
        assert_eq!(
            pin_location("https://evil.test/x", p, Some("noevia.test")),
            "/app/n8n/"
        );
        assert_eq!(
            pin_location("https://noevia.test/app/n8n/home", p, Some("noevia.test")),
            "/app/n8n/home"
        );
        assert_eq!(pin_location("relative", p, None), "/app/n8n/");
        assert_eq!(pin_location("/a\r\nSet-Cookie: x=1", p, None), "/app/n8n/");
    }

    #[test]
    fn n8n_login_file_must_be_private_regular_json_and_never_leak() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("n8n-login-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, body: &str, mode: u32| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
            p
        };
        let pw = "S3cret-Random-Owner-Pass-2026!";
        let good_json = format!(r#"{{"email":"owner@example.test","password":"{pw}"}}"#);
        let good_path = write("ok.json", &good_json, 0o600);
        let parsed = read_n8n_login_file(&good_path.display().to_string()).unwrap();
        assert_eq!(parsed.email.as_str(), "owner@example.test");
        assert_eq!(parsed.password.as_str(), pw);
        let dbg = format!("{parsed:?}");
        assert!(!dbg.contains("owner@example.test") && !dbg.contains(pw));

        // Symlink to a valid 0600 file is refused.
        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&good_path, &link).unwrap();
        assert!(read_n8n_login_file(&link.display().to_string()).is_err());

        for (name, body, mode, why) in [
            (
                "open.json",
                good_json.as_str(),
                0o644,
                "group/world readable",
            ),
            (
                "short.json",
                r#"{"email":"owner@example.test","password":"short"}"#,
                0o600,
                "short password",
            ),
            (
                "bademail.json",
                r#"{"email":"not-an-email","password":"S3cret-Random-Owner-Pass-2026!"}"#,
                0o600,
                "bad email",
            ),
            (
                "extra.json",
                r#"{"email":"owner@example.test","password":"S3cret-Random-Owner-Pass-2026!","extra":1}"#,
                0o600,
                "unknown field",
            ),
            (
                "space.json",
                r#"{"email":"owner@example.test","password":"S3cret Random Owner Pass 2026!"}"#,
                0o600,
                "whitespace in password",
            ),
            ("badjson.json", "not json", 0o600, "invalid json"),
        ] {
            let fp = write(name, body, mode);
            let err = read_n8n_login_file(&fp.display().to_string()).unwrap_err();
            assert!(err.starts_with(N8N_LOGIN_FILE_ENV), "{why}: {err}");
            assert!(
                !err.contains(pw) && !err.contains("owner@example.test"),
                "{why}: error leaks secret: {err}"
            );
        }
        assert!(read_n8n_login_file("relative/login.json").is_err());
        assert!(read_n8n_login_file(&dir.join("missing.json").display().to_string()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn n8n_auth_cookie_parsing_and_stripping_rules() {
        assert_eq!(
            workspace_cookies_for("cowork_session=s; n8n-auth=stale; n8n-browserId=b", true)
                .as_deref(),
            Some("n8n-browserId=b")
        );
        assert_eq!(workspace_cookies_for("N8N-AUTH=stale", true), None);
        assert!(is_n8n_auth_set_cookie("n8n-auth=jwt; Path=/; HttpOnly"));
        assert!(is_n8n_auth_set_cookie("N8N-Auth=jwt; Path=/"));
        assert!(!is_n8n_auth_set_cookie("n8n-other=1; Path=/"));

        assert_eq!(
            parse_n8n_auth_set_cookie(
                "n8n-auth=abc.def.ghi; Max-Age=604800; Path=/; HttpOnly; Secure"
            ),
            Some(CookieUpdate::Set {
                value: zeroize::Zeroizing::new("abc.def.ghi".to_string()),
                max_age: Some(604800),
            })
        );
        assert_eq!(
            parse_n8n_auth_set_cookie("n8n-auth=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT"),
            Some(CookieUpdate::Clear)
        );
        assert_eq!(
            parse_n8n_auth_set_cookie("n8n-auth=old; Max-Age=0; Path=/"),
            Some(CookieUpdate::Clear)
        );
        assert_eq!(parse_n8n_auth_set_cookie("other=abc; Path=/"), None);

        assert!(should_inject_n8n_auth(&Method::GET, "/", false));
        assert!(should_inject_n8n_auth(&Method::GET, "/rest/login", false));
        assert!(should_inject_n8n_auth(
            &Method::POST,
            "/rest/workflows",
            false
        ));
        assert!(!should_inject_n8n_auth(&Method::POST, "/rest/login", false));
        assert!(!should_inject_n8n_auth(
            &Method::POST,
            "/REST/LOGIN?x=1",
            false
        ));
        assert!(!should_inject_n8n_auth(&Method::GET, "/healthz", false));
        assert!(!should_inject_n8n_auth(
            &Method::GET,
            "/healthz/readiness",
            false
        ));
        assert!(!should_inject_n8n_auth(
            &Method::POST,
            "/rest/login/",
            false
        ));
        assert!(!should_inject_n8n_auth(
            &Method::POST,
            "/REST/LOGIN/?x=1",
            false
        ));
        assert!(!should_inject_n8n_auth(
            &Method::POST,
            "/rest/%6cogin/",
            false
        ));
        assert!(!should_inject_n8n_auth(&Method::GET, "/healthz/", false));
        assert!(!should_inject_n8n_auth(&Method::GET, "/%68ealthz", false));
        assert!(!should_inject_n8n_auth(
            &Method::GET,
            "/webhook/hello",
            true
        ));
        assert!(is_workflow_page("/app/n8n/%77ebhook/demo"));
        assert!(is_workflow_page("/app/n8n/%57ebhook/demo"));
        assert!(is_workflow_page("/app/n8n/%66orm/a"));
        assert!(!is_workflow_page("/app/n8n/webhooks"));
    }

    #[tokio::test]
    async fn n8n_observe_clear_only_wipes_matching_injected_cookie() {
        let bridge = N8nAuthBridge::new(N8nLogin {
            email: zeroize::Zeroizing::new("owner@example.test".into()),
            password: zeroize::Zeroizing::new("S3cret-Random-Owner-Pass-2026!".into()),
        });
        {
            let mut st = bridge.state.lock().await;
            st.cookie = Some(zeroize::Zeroizing::new("fresh-tok".into()));
        }
        let mut clear_hdrs = HeaderMap::new();
        clear_hdrs.insert(
            header::SET_COOKIE,
            HeaderValue::from_static("n8n-auth=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT"),
        );
        // Clear on a response whose request carried no injected cookie must NOT wipe fresh-tok.
        bridge.observe_response(&clear_hdrs, None).await;
        assert_eq!(
            bridge
                .state
                .lock()
                .await
                .cookie
                .as_deref()
                .map(String::as_str),
            Some("fresh-tok")
        );
        // Clear on a response whose request carried an older cookie must NOT wipe fresh-tok.
        bridge.observe_response(&clear_hdrs, Some("old-tok")).await;
        assert_eq!(
            bridge
                .state
                .lock()
                .await
                .cookie
                .as_deref()
                .map(String::as_str),
            Some("fresh-tok")
        );
        // Clear on a response whose request carried fresh-tok DOES wipe fresh-tok.
        bridge
            .observe_response(&clear_hdrs, Some("fresh-tok"))
            .await;
        assert!(bridge.state.lock().await.cookie.is_none());
    }

    #[test]
    fn strip_hermes_google_fonts_removes_remote_font_links_only() {
        let html = concat!(
            "<!doctype html><head>",
            "<link rel=\"preconnect\" href=\"https://fonts.googleapis.com\">",
            "<LINK rel='preconnect' href='https://fonts.gstatic.com' crossorigin>",
            "<link href=\"https://fonts.googleapis.com/css2?family=Courier+Prime:wght@400;700&display=swap\" rel=\"stylesheet\">",
            "<link rel=\"stylesheet\" href=\"/app/hermes/assets/index.css\">",
            "</head><body>ok</body>"
        );
        let cleaned = strip_hermes_google_fonts(html);
        assert_eq!(
            cleaned,
            "<!doctype html><head><link rel=\"stylesheet\" href=\"/app/hermes/assets/index.css\"></head><body>ok</body>"
        );
        assert!(!HERMES_CSP.contains("fonts.googleapis.com"));
        assert!(!HERMES_CSP.contains("fonts.gstatic.com"));
    }

    #[test]
    fn hermes_html_path_scopes_html_only_and_preserves_js_media_api() {
        assert!(is_hermes_html_path("/"));
        assert!(is_hermes_html_path("/settings"));
        assert!(is_hermes_html_path("/index.html"));
        assert!(is_hermes_html_path("/shell.HTM"));
        assert!(!is_hermes_html_path("/assets/backend-sync-BKTnd3Tq.js"));
        assert!(!is_hermes_html_path("/assets/mod.mjs"));
        assert!(!is_hermes_html_path("/assets/app.css"));
        assert!(!is_hermes_html_path("/assets/clip.mp4"));
        assert!(!is_hermes_html_path("/assets/audio.mp3"));
        assert!(!is_hermes_html_path("/assets/logo.png"));
        assert!(!is_hermes_html_path("/assets/font.woff2"));
        assert!(!is_hermes_html_path("/api/sessions"));
        assert!(!is_hermes_html_path("/ws/events"));
    }

    #[test]
    fn hermes_body_encoding_inspects_all_headers() {
        let mut h = HeaderMap::new();
        assert_eq!(hermes_body_encoding(&h), Some(HermesEncoding::Identity));
        h.append(
            header::CONTENT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        h.append(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert_eq!(hermes_body_encoding(&h), Some(HermesEncoding::Gzip));
        h.append(header::CONTENT_ENCODING, HeaderValue::from_static("br"));
        assert_eq!(hermes_body_encoding(&h), None);
    }
}
