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
//! - Bodies stream in both directions; a request body is capped at 33 MiB; the connection is closed when the
//!   client goes away.

use crate::legacy_proxy::{strip_hop_by_hop, AbortOnDrop, UpstreamBody};
use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{
    header, HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode,
};
use axum::response::IntoResponse;
use http_body_util::Limited;
use serde_json::json;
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
/// The longest one relayed WebSocket lives. The session is checked when it opens, so this bounds how long a
/// signed-out or revoked session could keep a socket; the Hermes page reconnects on its own.
const WS_MAX_LIFETIME: Duration = Duration::from_secs(60 * 60);
/// Names the knob for how often an open websocket re-checks its owner session (milliseconds; tests shorten it).
pub const WS_RECHECK_ENV: &str = "NOEVIA_WORKSPACE_HERMES_WS_RECHECK_MS";
/// WebSockets open at once across the Hermes workspace (a chat uses two or three).
const WS_MAX_OPEN: usize = 8;

const BODY_CAP: usize = 33 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HEADER_TIMEOUT: Duration = Duration::from_secs(120);

/// The strict policy for a proxied n8n page. The editor needs inline and eval'd script (it compiles
/// workflow expressions), so `script-src` carries them for this subpath only; everything else stays
/// same-origin and the page can neither be framed by another origin nor post a form elsewhere.
/// Workflow-built pages (webhook responses, forms) carry HTML the workflow author chose, on the Noevia origin.
/// They get a sandbox without `allow-same-origin`, so script in them cannot reach Noevia's own origin.
const WORKFLOW_PAGE_SANDBOX: &str = "sandbox allow-forms allow-scripts";

/// Paths under the subpath whose responses are workflow-built pages, not the n8n editor.
pub fn is_workflow_page(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(N8N_PREFIX) else {
        return false;
    };
    // n8n's routes match case-insensitively, so /Webhook/x is a workflow page too.
    let rest = rest.to_ascii_lowercase();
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
            !pair.is_empty() && !name.starts_with("cowork_")
        })
        .collect();
    (!kept.is_empty()).then(|| kept.join("; "))
}

/// A workspace `Set-Cookie` pinned to its subpath, or `None` for a cookie that must not be set
/// (a `cowork_*` name, or a malformed line).
pub fn pin_set_cookie(line: &str, prefix: &str) -> Option<String> {
    let mut parts = line.split(';');
    let pair = parts.next()?.trim();
    let (name, _) = pair.split_once('=')?;
    let name = name.trim();
    if name.is_empty() || name.to_ascii_lowercase().starts_with("cowork_") {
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

/// A WebSocket opening handshake (RFC 6455 §4.1): a GET with the upgrade tokens, a key and version 13.
fn is_ws_handshake(method: &Method, h: &HeaderMap) -> bool {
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

/// What an open websocket needs to ask again whether its session is still the owner's: the same identity layer
/// and the credentials of the handshake request, which are never sent upstream.
struct Recheck {
    layer: Arc<identity::IdentityLayer>,
    creds: server_auth::Creds,
    every: Duration,
}

/// True while the session is still a valid owner (Admin) session, by the same gate as the HTTP requests.
/// Fails closed: a store that cannot answer ends the socket (the dashboard reconnects on its own).
async fn still_owner(r: &Recheck) -> bool {
    let layer = Arc::clone(&r.layer);
    let creds = r.creds.clone();
    let now = identity::now_ms();
    matches!(
        tokio::task::spawn_blocking(move || layer.gate_embedded_blocking(&creds, now)).await,
        Ok(Ok(id)) if id.user.role == server_auth::Role::Admin
    )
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

/// The request to the workspace: Noevia credentials out, forwarding headers rebuilt.
fn upstream_headers(app: &App, peer: SocketAddr, h: &HeaderMap, prefix: &str) -> HeaderMap {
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
    let cookies: Vec<String> = h
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(workspace_cookies)
        .collect();
    if !cookies.is_empty() {
        if let Ok(v) = HeaderValue::from_str(&cookies.join("; ")) {
            out.insert(header::COOKIE, v);
        }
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
        out.insert(
            "x-forwarded-prefix",
            HeaderValue::from_static(HERMES_PREFIX),
        );
        if let Some(token) = app.config.workspace_hermes_token.as_ref() {
            if let Ok(mut v) = HeaderValue::from_str(&format!("Bearer {}", token.as_str())) {
                v.set_sensitive(true);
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
) {
    for name in DROPPED_RESPONSE {
        h.remove(*name);
    }
    let cookies: Vec<String> = h
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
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
    let creds = identity::creds_of(&parts);
    let recheck = Recheck {
        layer: Arc::clone(&app.identity),
        creds: creds.clone(),
        every: app.config.workspace_ws_recheck,
    };
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let who = match tokio::task::spawn_blocking(move || layer.gate_embedded_blocking(&creds, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if who.user.role != server_auth::Role::Admin {
        return deny(StatusCode::FORBIDDEN, "owner only");
    }
    if path == prefix {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::PERMANENT_REDIRECT;
        if let Ok(to) = HeaderValue::from_str(&format!("{prefix}/")) {
            res.headers_mut().insert(header::LOCATION, to);
        }
        reply::security_headers(res.headers_mut(), false);
        return res;
    }
    let mut ws_permit = None;
    if wants_upgrade(&parts.headers) {
        if prefix != HERMES_PREFIX || !is_ws_handshake(&parts.method, &parts.headers) {
            return deny(
                StatusCode::NOT_IMPLEMENTED,
                "this workspace is reached over plain HTTP and server-sent events only",
            );
        }
        if !origin_is_own(&parts.headers) {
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
    let mut headers = upstream_headers(app, peer, &up_parts.headers, prefix);
    if ws {
        // Hop-by-hop headers were stripped above; this one request is a deliberate upgrade.
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
    up_parts.headers = headers;
    up_parts.version = axum::http::Version::HTTP_11;
    let target_uri = up_parts
        .uri
        .path_and_query()
        .map(|pq| upstream_target_at(prefix, pq.as_str()))
        .unwrap_or_else(|| "/".into());
    let Ok(uri) = target_uri.parse() else {
        return deny(StatusCode::BAD_REQUEST, "bad path");
    };
    up_parts.uri = uri;
    let declared = up_parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<usize>().ok());
    if declared.is_some_and(|n| n > BODY_CAP) {
        return deny(StatusCode::PAYLOAD_TOO_LARGE, "request too large");
    }
    let upstream_req = Request::from_parts(up_parts, Limited::new(body, BODY_CAP));

    let unavailable = || deny(StatusCode::BAD_GATEWAY, "the workspace is not answering");
    let Ok(Ok(stream)) = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio::net::TcpStream::connect((target.host.as_str(), target.port)),
    )
    .await
    else {
        return unavailable();
    };
    let _ = stream.set_nodelay(true);
    let Ok((mut sender, conn)) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await
    else {
        return unavailable();
    };
    let driver = if ws {
        tokio::spawn(conn.with_upgrades())
    } else {
        tokio::spawn(conn)
    };
    let guard = AbortOnDrop::new(driver.abort_handle());
    let res = match tokio::time::timeout(HEADER_TIMEOUT, sender.send_request(upstream_req)).await {
        Ok(Ok(res)) => res,
        Ok(Err(_)) => return unavailable(),
        Err(_) => return deny(StatusCode::GATEWAY_TIMEOUT, "the workspace took too long"),
    };
    if let (true, StatusCode::SWITCHING_PROTOCOLS, Some(on_client), Some(permit)) =
        (ws, res.status(), on_client, ws_permit)
    {
        return relay_websocket(res, on_client, guard, permit, recheck);
    }
    let (mut rparts, incoming) = res.into_parts();
    strip_hop_by_hop(&mut rparts.headers);
    pin_response(
        &mut rparts.headers,
        rparts.status,
        prefix,
        own_host.as_deref(),
        is_workflow_page(&path),
    );
    let body = UpstreamBody::new(incoming, guard);
    Response::from_parts(rparts, Body::new(body))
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
        assert_eq!(
            workspace_cookies("cowork_session=s; n8n-auth=a; COWORK_csrf=c; n8n-browserId=b")
                .as_deref(),
            Some("n8n-auth=a; n8n-browserId=b")
        );
        assert_eq!(workspace_cookies("cowork_session=s; cowork_csrf=c"), None);
        assert_eq!(workspace_cookies(""), None);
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
        assert!(pin_set_cookie("cowork_session=x; Path=/", "/app/n8n").is_none());
        assert!(pin_set_cookie("Cowork_CSRF=x", "/app/n8n").is_none());
        assert!(pin_set_cookie("garbage", "/app/n8n").is_none());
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
}
