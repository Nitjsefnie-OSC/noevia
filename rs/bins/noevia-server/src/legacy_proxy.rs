//! TEMPORARY (full-Rust migration, deleted in M11 together with Node): the streaming reverse
//! proxy to the Node server for every route routes.toml does not give to Rust.
//!
//! - One fresh loopback HTTP/1.1 connection per request, driven by a task that is aborted the
//!   moment the client's response is dropped: a client that goes away closes Node's socket, so
//!   Node sees `close` and stops (a chat stops generating), exactly as when it faced the client.
//! - Nothing is buffered: request and response bodies pass frame by frame, so SSE events and
//!   streamed fetch bodies reach the client as Node writes them.
//! - Request bodies are capped at 33 MiB, except POST /api/projects/:id/upload,
//!   which allows 80 MiB + 512 KiB: base64 for a 60 MiB PDF plus Node's bounded JSON envelope
//!   (noevia#1273). Both declared and streamed lengths are checked; Node still applies its own
//!   file, tenant and route limits.
//! - Headers pass unchanged (several Set-Cookie included) except hop-by-hop ones and
//!   X-Forwarded-For, which Node reads as the client address only with TRUST_PROXY=true
//!   (auth.cjs clientAddress: the rightmost entry, if it is an IP). The proxy works that address
//!   out the same way from what it received and sends exactly it, so a client cannot add entries
//!   Node would pick up; without TRUST_PROXY no X-Forwarded-For reaches Node at all.
//! - The front also sends its answer for the client address in X-Noevia-Client-Ip (#1245), with
//!   or without TRUST_PROXY, after dropping any copy the client sent. Node reads it only from a
//!   loopback peer with NOEVIA_FRONT=rust, so per-client limits and session addresses no longer
//!   collapse into the front's own address.

use crate::config::Upstream;
use crate::reply;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode};
use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

/// Default request limit: 33 MiB (stored history and workspace imports allow 32 MiB).
pub const BODY_CAP: u64 = 33 * 1024 * 1024;
type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Single top-level explicit allowlist of strictly local-only routes permitted while a tenant is
/// Diary-tainted (or for unbound/legacy callers while any tenant is tainted), enforced by BOTH
/// `lib.rs::handle_request` (covering Rust and Node routes alike regardless of `NOEVIA_RUST_*`
/// switches) and `LegacyProxy::forward_with` (R9, R8-1, R8-2).
///
/// DENY-BY-DEFAULT: every route NOT listed here (including `/api/chat`, `/api/model-manager/*`,
/// `/api/models/pull`, `/api/models/mtp-artifact`, `/api/models/machines`, `/api/projects/*/browser`,
/// `/api/web-search`, `/api/providers`, `/api/mcp`, `/api/research`, `/api/flows`, `/api/agents`,
/// `/api/code`, `/app/n8n/*`, `/app/hermes/*`, and any newly added route) is refused with
/// `403 diary_tainted_external_refused`. Each entry MUST carry a one-line non-egress reason.
/// `/app/hermes/*` is let past this list by `lib.rs::answer` alone, to `workspace_proxy::serve`, which refuses by the
/// key it verified.
pub const TAINTED_LOCAL_ONLY_ALLOWLIST: &[(&str, &str)] = &[
    // Owner-explicit Diary bridge control/grant/clear/status endpoints (loopback Diary reader & local SQLite only; required to clear taint).
    (
        "/api/diary/hermes-bridge",
        "Local Diary bridge policy/status/revoke/clear endpoints; loopback SQLite/Diary only",
    ),
    // Auth/session/passkey/CSRF status: reads/writes local SQLite auth tables only; zero outbound network calls.
    (
        "/api/auth",
        "Local SQLite session/WebAuthn/CSRF auth endpoints; never initiates outbound requests",
    ),
    // Process liveness/readiness/version/config/feature probes: answered purely from local in-memory state.
    (
        "/api/health",
        "In-memory process health probe; zero outbound network I/O",
    ),
    (
        "/api/ready",
        "In-memory process readiness probe; zero outbound network I/O",
    ),
    (
        "/api/version",
        "Static local build version metadata; zero outbound network I/O",
    ),
    (
        "/api/config",
        "Local client-visible config flags from in-memory env; zero outbound network I/O",
    ),
    (
        "/api/features",
        "Local feature-flag read from in-memory config/SQLite; zero outbound network I/O",
    ),
    // Answered before anybody is signed in, so the caller is always unbound and one locked token of any account would
    // refuse them: the container's health check, the public pages and what the sign-in page loads.
    (
        "/api/setup/status",
        "Whether an account exists and the app's own address, from local SQLite; also the container health check",
    ),
    ("/about", "Built-in public page; zero outbound network I/O"),
    ("/privacy", "Built-in public page; zero outbound network I/O"),
    ("/device", "Static SPA page for approving a device; its calls are checked under /api/auth"),
    ("/.well-known/webauthn", "The app's own configured addresses for passkeys; zero outbound network I/O"),
    // Workspace metadata and local user/UI settings: SQLite/filesystem state only; zero external egress.
    (
        "/api/workspace",
        "Local SQLite/filesystem workspace metadata; never performs external egress",
    ),
    (
        "/api/account",
        "Local SQLite user account profile/preferences; zero outbound network calls",
    ),
    (
        "/api/preferences",
        "Local SQLite UI preference reads/writes; zero outbound network calls",
    ),
    (
        "/api/settings/ui",
        "Local SQLite UI appearance settings; zero outbound network calls",
    ),
    // Local chat history CRUD, audit log, and usage/stats: local SQLite queries only; zero external egress.
    (
        "/api/chats",
        "Local SQLite chat transcript CRUD; zero outbound network calls",
    ),
    (
        "/api/conversations",
        "Local SQLite conversation list CRUD; zero outbound network calls",
    ),
    (
        "/api/audit",
        "Local SQLite audit log queries; zero outbound network calls",
    ),
    (
        "/api/usage",
        "Local SQLite token/tool usage queries; zero outbound network calls",
    ),
    (
        "/api/stats",
        "Local SQLite/engine telemetry reads; zero outbound network calls",
    ),
    // Static SPA shell & bundled v2/classic frontend assets served from local dist/; zero outbound network I/O (R9-2).
    ("/", "Static SPA index from local dist/; zero outbound network I/O"),
    ("/index.html", "Static SPA index HTML from local dist/; zero outbound network I/O"),
    ("/ui-v2.html", "Static v2 SPA shell HTML from local dist/; zero outbound network I/O"),
    ("/v2-boot.js", "Static v2 SPA boot script from local dist/; zero outbound network I/O"),
    ("/layout-mode.js", "Static layout-mode script from local dist/; zero outbound network I/O"),
    ("/version.json", "Static build version JSON from local dist/; zero outbound network I/O"),
    ("/v2-assets/", "Static compiled v2 JS/CSS/font bundles from local dist/v2-assets/; zero outbound network I/O"),
    ("/assets/", "Static compiled classic JS/CSS/font assets from local dist/; zero outbound network I/O"),
    ("/favicon.ico", "Static favicon from local dist/; zero outbound network I/O"),
    ("/viewport.js", "Static viewport script from local dist/; zero outbound network I/O"),
    ("/plain-sound-worklet.js", "Static audio script from local dist/ (speaking into Novie's box); zero outbound network I/O"),
    ("/icon.svg", "Static icon from local dist/; zero outbound network I/O"),
    ("/icon-192.png", "Static icon from local dist/; zero outbound network I/O"),
    ("/icon-512.png", "Static icon from local dist/; zero outbound network I/O"),
    ("/icon-maskable.svg", "Static icon from local dist/; zero outbound network I/O"),
    ("/icon-maskable-512.png", "Static icon from local dist/; zero outbound network I/O"),
    ("/apple-touch-icon.png", "Static icon from local dist/; zero outbound network I/O"),
    ("/favicon-32.png", "Static icon from local dist/; zero outbound network I/O"),
    ("/manifest.webmanifest", "Static web manifest from local dist/; zero outbound network I/O"),
    ("/sw.js", "Static service worker script from local dist/; zero outbound network I/O"),
];

/// Conditional routes that CAN egress depending on caller-selected model/provider, NOT on
/// `TAINTED_LOCAL_ONLY_ALLOWLIST` (R9). Admitted ONLY at `lib.rs::handle_request` when owned by
/// Rust's `gateway::serve`, which performs a mandatory per-request model locality check and refuses
/// any cloud/external model with `403 diary_tainted_external_refused`. Never forwarded to Node.
pub const TAINTED_CONDITIONAL_EGRESS_GATED_ROUTES: &[(&str, &str)] = &[
    ("/v1/chat/completions", "OpenAI-compatible gateway; Rust gateway::serve checks requested model and refuses external/cloud models"),
    ("/v1/completions", "OpenAI-compatible gateway; Rust gateway::serve checks requested model and refuses external/cloud models"),
    ("/v1/responses", "OpenAI-compatible gateway; Rust gateway::serve checks requested model and refuses external/cloud models"),
    ("/v1/embeddings", "OpenAI-compatible gateway; Rust gateway::serve checks active embedding target and refuses external URLs"),
    ("/v1/models", "OpenAI-compatible gateway; Rust gateway::serve filters out external/cloud models for tainted tenants"),
    ("/api/providers/test", "Rust provider_probe::serve validates baseUrl per-request via egress::Client, allowing local-only probes and refusing external URLs"),
    ("/api/diary/today", "Rust diary_routes::diary_ctx enforces storage.kind == Local when tainted; read-only local Diary view (R9-1)"),
    ("/api/diary/source", "Rust diary_routes::diary_ctx enforces storage.kind == Local when tainted; read-only local Diary month list (R9-1)"),
    ("/api/diary/files", "Rust diary_routes::diary_ctx enforces storage.kind == Local when tainted; read-only local Diary file list (R9-1)"),
    ("/api/diary/on-this-day", "Rust diary_routes::diary_ctx enforces storage.kind == Local when tainted; read-only local Diary lookup (R9-1)"),
    ("/api/diary/storage-status", "Rust diary_routes::diary_ctx enforces storage.kind == Local when tainted; read-only local Diary storage status (R9-1)"),
    ("/api/flows/hooks", "Rust flows_routes::hook: a workflow's own secret first; a whole-account lock of its owner refuses the call there, and while any account has a lock every outside call of the run is refused"),
    ("/app/novies-place", "Rust novies_place_routes::serve is strictly read-only local static HTML with zero egress, zero writes, and owner-session-only auth"),
    ("/api/novie-screen/live", "Rust novie_screen::serve, watch only: what goes to the other computer is screen-view's five constant messages, no byte of the browser's; the picture only comes in"),
    ("/api/novie-tab", "Rust novie_tab::serve, the one account's chat with Novie: goes only to her door, at one configured private address with a pinned host key; her side's Diary guard checks every request where it leaves her machine. /hear takes his voice the same way, to one configured private address of his own with a key and a pinned host key of its own, and brings back words for his message box only"),
    ("/api/novie-door", "Rust novie_door::serve, the one account's switch for Novie's door and what she did last: files in the account's folder and local SQLite; he must be able to turn it off while a lock is on"),
];

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Canonicalizes a request path for deny-by-default allowlist matching (R7-1, R8-2):
/// 1. Percent-decodes `%XX` escapes (failing closed on malformed escapes, NUL/control bytes, or
///    backslashes).
/// 2. Rejects double-encoded `%` sequences.
/// 3. Collapses repeated slashes (`//` -> `/`).
/// 4. Resolves `.` and `..` dot segments (failing closed if `..` climbs above root).
/// 5. Preserves exact segment case (R9-2) so mixed-case dynamic segments (e.g. Vite asset hashes
///    or model IDs) match while uppercase static prefixes remain refused by exact allowlist checks.
///
/// Returns `None` on any malformed or non-canonicalisable input (caller MUST treat `None` as denied).
pub fn normalize_legacy_path(raw: &str) -> Option<String> {
    if raw.is_empty() || !raw.starts_with('/') {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hi = hex_nibble(*bytes.get(i + 1)?)?;
            let lo = hex_nibble(*bytes.get(i + 2)?)?;
            let ch = (hi << 4) | lo;
            if ch < 0x20 || ch == 0x7f || ch == b'\\' {
                return None;
            }
            decoded.push(ch);
            i += 3;
        } else {
            if b < 0x20 || b == 0x7f || b == b'\\' {
                return None;
            }
            decoded.push(b);
            i += 1;
        }
    }
    let decoded_str = String::from_utf8(decoded).ok()?;
    if decoded_str.contains('%') {
        return None;
    }
    let trailing_slash = decoded_str.len() > 1 && decoded_str.ends_with('/');
    let mut segments: Vec<String> = Vec::new();
    for seg in decoded_str.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            segments.pop()?;
            continue;
        }
        segments.push(seg.to_owned());
    }
    if segments.is_empty() {
        return Some("/".to_owned());
    }
    let mut out = format!("/{}", segments.join("/"));
    if trailing_slash {
        out.push('/');
    }
    Some(out)
}

fn matches_allowlist_entry(norm: &str, trimmed: &str, allowed: &str) -> bool {
    if allowed == "/" {
        norm == "/"
    } else if allowed.ends_with('/') {
        norm.starts_with(allowed)
    } else {
        trimmed == allowed
            || trimmed
                .strip_prefix(allowed)
                .is_some_and(|rest| rest.starts_with('/'))
    }
}

/// Returns `true` ONLY when `raw_path` is ALREADY strictly canonical (`normalize_legacy_path(raw_path) == Some(raw_path)`)
/// AND matches `TAINTED_LOCAL_ONLY_ALLOWLIST` (or `TAINTED_CONDITIONAL_EGRESS_GATED_ROUTES` when
/// `allow_conditional_gateway` is `true`, used exclusively by `lib.rs::handle_request`).
///
/// R8-2: Refusing whenever `raw_path != norm` eliminates all Rust-vs-Node parser differentials
/// (`%2f%2e%2e`, leading `//`, `/./`, `/../`, and mixed-case tricks).
pub fn is_canonical_tainted_path_allowed(raw_path: &str, allow_conditional_gateway: bool) -> bool {
    let Some(norm) = normalize_legacy_path(raw_path) else {
        return false;
    };
    if raw_path != norm {
        return false;
    }
    let trimmed = if norm.len() > 1 {
        norm.trim_end_matches('/')
    } else {
        norm.as_str()
    };
    if TAINTED_LOCAL_ONLY_ALLOWLIST
        .iter()
        .any(|(allowed, _reason)| matches_allowlist_entry(&norm, trimmed, allowed))
    {
        return true;
    }
    if allow_conditional_gateway
        && TAINTED_CONDITIONAL_EGRESS_GATED_ROUTES
            .iter()
            .any(|(allowed, _reason)| matches_allowlist_entry(&norm, trimmed, allowed))
    {
        return true;
    }
    false
}

const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

pub(crate) fn strip_hop_by_hop(h: &mut HeaderMap) {
    let listed: Vec<HeaderName> = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|t| HeaderName::from_bytes(t.trim().as_bytes()).ok())
        .collect();
    for name in listed {
        h.remove(name);
    }
    for name in HOP_BY_HOP {
        h.remove(*name);
    }
}

/// The client address Node's auth.cjs clientAddress(req, trustProxy) would derive from this
/// request, or `None` without TRUST_PROXY (Node then ignores the header).
pub fn forwarded_for(trust_proxy: bool, peer: IpAddr, headers: &HeaderMap) -> Option<String> {
    if !trust_proxy {
        return None;
    }
    // Node joins repeated X-Forwarded-For headers with ", ".
    let joined = headers
        .get_all("x-forwarded-for")
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .collect::<Vec<_>>()
        .join(", ");
    let last = joined
        .split(',')
        .map(str::trim)
        .rfind(|s| !s.is_empty())
        .and_then(|s| s.parse::<IpAddr>().ok());
    Some(last.unwrap_or(peer).to_string())
}

/// The header this front sends Node with the client's address (#1245). Node takes it only from a
/// loopback peer and only with NOEVIA_FRONT=rust (core auth.cjs clientAddress); any copy the client
/// sends under this name is replaced, so a client cannot choose its own address.
pub const CLIENT_ADDRESS_HEADER: &str = "x-noevia-client-ip";

/// The client address this front sends Node: what [`forwarded_for`] gives with TRUST_PROXY, else
/// the socket peer. Without TRUST_PROXY the peer is the real client on a direct connection, which
/// is what Node reads from its own socket when no front is in between. Behind a tunnel the peer
/// is the tunnel's address, as it has always been without TRUST_PROXY.
pub fn client_address(trust_proxy: bool, peer: IpAddr, headers: &HeaderMap) -> String {
    forwarded_for(trust_proxy, peer, headers).unwrap_or_else(|| peer.to_string())
}

/// Aborts the connection task (closing Node's socket) when dropped.
pub(crate) struct AbortOnDrop(tokio::task::AbortHandle);

impl AbortOnDrop {
    pub(crate) fn new(handle: tokio::task::AbortHandle) -> Self {
        AbortOnDrop(handle)
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The client's request body on its way to Node, cut at the selected route limit.
struct CappedBody {
    inner: Body,
    seen: u64,
    cap: u64,
    over: Arc<AtomicBool>,
}

impl HttpBody for CappedBody {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        match Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    self.seen = self.seen.saturating_add(data.len() as u64);
                    if self.seen > self.cap {
                        self.over.store(true, Ordering::SeqCst);
                        return Poll::Ready(Some(Err("request body over the cap".into())));
                    }
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(Box::new(e)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// Node's response body; holds the connection task alive exactly as long as the client reads.
pub(crate) struct UpstreamBody {
    inner: hyper::body::Incoming,
    _conn: AbortOnDrop,
}

impl UpstreamBody {
    pub(crate) fn new(inner: hyper::body::Incoming, conn: AbortOnDrop) -> Self {
        UpstreamBody { inner, _conn: conn }
    }
}

impl HttpBody for UpstreamBody {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// In-process executor for an explicitly assembled native backend. The ordinary
/// front constructor continues to use its existing upstream contract.
pub type NativeExecutor = Arc<
    dyn Fn(
            SocketAddr,
            Request<Body>,
        ) -> Pin<Box<dyn std::future::Future<Output = Response<Body>> + Send>>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct LegacyProxy {
    upstream: Upstream,
    trust_proxy: bool,
    old_cookie_names: bool,
    native: Option<NativeExecutor>,
}

impl LegacyProxy {
    pub fn new(upstream: Upstream, trust_proxy: bool) -> Self {
        LegacyProxy {
            upstream,
            trust_proxy,
            old_cookie_names: true,
            native: None,
        }
    }

    pub fn with_old_cookie_names(mut self, old_cookie_names: bool) -> Self {
        self.old_cookie_names = old_cookie_names;
        self
    }

    /// Replaces every legacy delegation site with the same owned native executor.
    /// No connection to the configured legacy upstream can be made in this mode.
    pub fn in_process(upstream: Upstream, trust_proxy: bool, native: NativeExecutor) -> Self {
        Self {
            upstream,
            trust_proxy,
            old_cookie_names: true,
            native: Some(native),
        }
    }
    pub fn is_in_process(&self) -> bool {
        self.native.is_some()
    }
    pub async fn forward(&self, peer: SocketAddr, req: Request<Body>) -> Response<Body> {
        self.forward_with(peer, req, &[]).await
    }

    /// [`Self::forward`] with `extra` headers of the front's own (chat port S8: the admission lease),
    /// set after the client's headers were sanitized, so that nothing the client sends (a
    /// `Connection` header naming one of them, or a copy under the same name) can remove or replace
    /// them.
    pub async fn forward_with(
        &self,
        peer: SocketAddr,
        mut req: Request<Body>,
        extra: &[(&'static str, HeaderValue)],
    ) -> Response<Body> {
        // noevia-rs#679: every /api/ write this front forwards passes here. Node's originValid still
        // accepts a cookie write without an Origin, so the front applies its own rule first: a
        // cookie-session write with neither Origin nor `Sec-Fetch-Site: same-origin` gets the CSRF 403
        // and never reaches Node. Bearer, device and legacy tokens are Node's to judge.
        if req.uri().path().starts_with("/api/") {
            let creds = server_auth::Creds::from_headers(
                req.method().as_str(),
                req.headers()
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_bytes())),
            );
            if server_auth::identity::forwarded_write_refused_with(&creds, self.old_cookie_names) {
                return axum::response::IntoResponse::into_response(
                    crate::identity::Rejection::Refused(server_auth::Refusal::Csrf),
                );
            }
        }
        if let Some(native) = &self.native {
            crate::owner_loop::strip_owner_loop_headers(req.headers_mut());
            for (name, value) in extra {
                req.headers_mut().insert(*name, value.clone());
            }
            let address = client_address(self.trust_proxy, peer.ip(), req.headers())
                .parse()
                .unwrap_or(peer.ip());
            return native(SocketAddr::new(address, peer.port()), req).await;
        }
        let req_path = req.uri().path();
        let api = req_path.starts_with("/api/");
        // R8-2/R9: Deny-by-default on Node-forwarded paths while Diary-tainted; refuse any
        // non-canonical path (raw != norm) and any path outside TAINTED_LOCAL_ONLY_ALLOWLIST.
        if !is_canonical_tainted_path_allowed(req_path, false)
            && crate::egress::check_external_egress_allowed_async()
                .await
                .is_err()
        {
            return crate::hermes_diary_bridge::diary_tainted_refused_response();
        }
        let too_large = || {
            reply::error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request exceeds size limit",
                api,
            )
        };
        let unavailable = || {
            reply::error(
                StatusCode::BAD_GATEWAY,
                "The server is not answering. Please retry.",
                api,
            )
        };
        let cap = BODY_CAP;
        let declared = req
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if declared.is_some_and(|n| n > cap) {
            return too_large();
        }
        let (mut parts, body) = req.into_parts();
        let target = parts
            .uri
            .path_and_query()
            .map(|pq| pq.as_str().to_string())
            .unwrap_or_else(|| "/".into());
        let Ok(uri) = target.parse() else {
            return reply::error(StatusCode::BAD_REQUEST, "invalid URL", api);
        };
        parts.uri = uri;
        parts.version = axum::http::Version::HTTP_11;
        strip_hop_by_hop(&mut parts.headers);
        crate::owner_loop::strip_owner_loop_headers(&mut parts.headers);
        // Computed from what the client sent, before either header is rewritten below.
        let xff = forwarded_for(self.trust_proxy, peer.ip(), &parts.headers);
        let client = client_address(self.trust_proxy, peer.ip(), &parts.headers);
        parts.headers.remove("x-forwarded-for");
        if let Some(v) = xff.and_then(|a| HeaderValue::from_str(&a).ok()) {
            parts.headers.insert("x-forwarded-for", v);
        }
        // Node's clientAddress takes the front's own answer from this header (#1245). Whatever the
        // client sent under that name is dropped: the value is this front's, or nothing.
        parts.headers.remove(CLIENT_ADDRESS_HEADER);
        if let Ok(v) = HeaderValue::from_str(&client) {
            parts.headers.insert(CLIENT_ADDRESS_HEADER, v);
        }
        for (name, value) in extra {
            parts.headers.insert(*name, value.clone());
        }
        let over = Arc::new(AtomicBool::new(false));
        let body = CappedBody {
            inner: body,
            seen: 0,
            cap,
            over: Arc::clone(&over),
        };
        let upstream_req = Request::from_parts(parts, body);
        match self.exchange(upstream_req).await {
            Ok(res) => res,
            Err(()) if over.load(Ordering::SeqCst) => too_large(),
            Err(()) => unavailable(),
        }
    }

    /// One request on a fresh loopback connection to Node: its response with the hop-by-hop headers
    /// gone and a body that closes Node's socket when dropped, or `Err` when Node could not be
    /// reached or failed before its headers.
    async fn exchange<B>(&self, upstream_req: Request<B>) -> Result<Response<Body>, ()>
    where
        B: HttpBody<Data = Bytes, Error = BoxError> + Send + 'static,
    {
        if !self.upstream.ip.is_loopback() {
            return Err(());
        }
        let Ok((mut sender, conn)) = crate::egress::http1_connect_and_handshake(
            &self.upstream.ip.to_string(),
            self.upstream.port,
            false,
        )
        .await
        else {
            return Err(());
        };
        let guard = AbortOnDrop(tokio::spawn(conn).abort_handle());
        let res = sender.send_request(upstream_req).await.map_err(|_| ())?;
        let (mut parts, incoming) = res.into_parts();
        strip_hop_by_hop(&mut parts.headers);
        let body = UpstreamBody {
            inner: incoming,
            _conn: guard,
        };
        Ok(Response::from_parts(parts, Body::new(body)))
    }

    /// Chat port S5 (chat_turn.rs): the client's request, unread, to one of Node's loopback paths
    /// for the front's own calls, on the same exchange as [`Self::forward`] (one connection, frames
    /// as they come, Node's socket closed when the client's response is dropped).
    ///
    /// - The request goes to `target` (no query), with `extra` headers (the per-start secret, the
    ///   user) replacing any copy the client sent.
    /// - The client's address is worked out as [`Self::forward`] does, and carried under
    ///   [`RELAY_CLIENT_HEADER`] / [`RELAY_FORWARDED_HEADER`]: Node's trusted-front check refuses a
    ///   call carrying `x-noevia-client-ip` or `x-forwarded-for` (those mark a proxied request),
    ///   and puts them back under their own names once the call is trusted. Whatever the client
    ///   sent under any of these four names is dropped.
    /// - At most `limit` body bytes reach Node: the rest is cut and the body ends there (a
    ///   declared length over the limit is dropped, so the cut body is sent chunked). Node's own
    ///   cap below the limit then answers as it always has.
    ///
    /// `None`: Node could not be reached or failed before its headers. The in-process native
    /// executor mode has no Node: callers forward instead.
    pub async fn relay(
        &self,
        peer: SocketAddr,
        req: Request<Body>,
        target: &str,
        extra: &[(&'static str, HeaderValue)],
        limit: u64,
    ) -> Option<Response<Body>> {
        let (mut parts, body) = req.into_parts();
        parts.uri = target.parse().ok()?;
        parts.version = axum::http::Version::HTTP_11;
        strip_hop_by_hop(&mut parts.headers);
        crate::owner_loop::strip_owner_loop_headers(&mut parts.headers);
        let xff = forwarded_for(self.trust_proxy, peer.ip(), &parts.headers);
        let client = client_address(self.trust_proxy, peer.ip(), &parts.headers);
        for name in [
            "x-forwarded-for",
            CLIENT_ADDRESS_HEADER,
            RELAY_CLIENT_HEADER,
            RELAY_FORWARDED_HEADER,
        ] {
            parts.headers.remove(name);
        }
        if let Some(v) = xff.and_then(|a| HeaderValue::from_str(&a).ok()) {
            parts.headers.insert(RELAY_FORWARDED_HEADER, v);
        }
        if let Ok(v) = HeaderValue::from_str(&client) {
            parts.headers.insert(RELAY_CLIENT_HEADER, v);
        }
        for (name, value) in extra {
            parts.headers.insert(*name, value.clone());
        }
        let declared = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if declared.is_none_or(|n| n > limit) {
            parts.headers.remove(header::CONTENT_LENGTH);
        }
        let body = TruncatedBody {
            inner: body,
            left: limit,
        };
        self.exchange(Request::from_parts(parts, body)).await.ok()
    }
}

/// Node's name, on a relayed call, for the client address the proxy would send as
/// [`CLIENT_ADDRESS_HEADER`] (core rust-chat-turn.cjs `RELAY_CLIENT_HEADER`).
pub const RELAY_CLIENT_HEADER: &str = "x-noevia-relay-client-ip";
/// And for the `X-Forwarded-For` it would send (core `RELAY_FORWARDED_HEADER`).
pub const RELAY_FORWARDED_HEADER: &str = "x-noevia-relay-forwarded-for";

/// The client's request body on its way to Node, ended (not failed) after `left` more bytes.
struct TruncatedBody {
    inner: Body,
    left: u64,
}

impl HttpBody for TruncatedBody {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        match Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => match frame.into_data() {
                Ok(mut data) => {
                    let len = data.len() as u64;
                    if len > self.left {
                        data.truncate(usize::try_from(self.left).unwrap_or(usize::MAX));
                    }
                    self.left = self.left.saturating_sub(len);
                    Poll::Ready(Some(Ok(Frame::data(data))))
                }
                // Trailers are not part of what Node reads; a cut body never sends them.
                Err(frame) if self.left > 0 => Poll::Ready(Some(Ok(frame))),
                Err(_) => Poll::Ready(None),
            },
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(Box::new(e)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0 || self.inner.is_end_stream()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn in_process_executor_never_contacts_the_old_upstream() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = Arc::clone(&count);
        let native: NativeExecutor = Arc::new(move |peer, request| {
            assert_eq!(peer.ip().to_string(), "192.0.2.7");
            assert_eq!(request.uri().path(), "/api/chat");
            observed.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Response::builder()
                    .status(418)
                    .body(Body::from("owned native executor"))
                    .unwrap()
            })
        });
        let service = LegacyProxy::in_process(
            Upstream {
                ip: address.ip(),
                port: address.port(),
            },
            true,
            native,
        );
        let request = Request::post("/api/chat")
            .header("x-forwarded-for", "192.0.2.7")
            .body(Body::empty())
            .unwrap();
        let reply = service.forward(address, request).await;
        assert_eq!(reply.status(), 418);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
    }

    fn xff(values: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in values {
            h.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn forwarded_for_matches_node_client_address() {
        let peer: IpAddr = "172.18.0.4".parse().unwrap();
        assert_eq!(forwarded_for(false, peer, &xff(&["1.2.3.4"])), None);
        assert_eq!(
            forwarded_for(true, peer, &xff(&[])).as_deref(),
            Some("172.18.0.4")
        );
        // A client-supplied first entry never wins: the rightmost is what the trusted proxy added.
        assert_eq!(
            forwarded_for(true, peer, &xff(&["6.6.6.6, 203.0.113.9"])).as_deref(),
            Some("203.0.113.9")
        );
        assert_eq!(
            forwarded_for(true, peer, &xff(&["6.6.6.6", "203.0.113.9"])).as_deref(),
            Some("203.0.113.9")
        );
        assert_eq!(
            forwarded_for(true, peer, &xff(&["203.0.113.9, not-an-ip"])).as_deref(),
            Some("172.18.0.4")
        );
        assert_eq!(
            forwarded_for(true, peer, &xff(&["2001:db8::1 , "])).as_deref(),
            Some("2001:db8::1")
        );
    }

    #[test]
    fn client_address_is_the_peer_without_trust_and_the_rightmost_entry_with_it() {
        let peer: IpAddr = "192.168.1.20".parse().unwrap();
        // Direct LAN client, no TRUST_PROXY: the real address, never a forwarded one (#1245).
        assert_eq!(
            client_address(false, peer, &xff(&["1.2.3.4"])),
            "192.168.1.20"
        );
        assert_eq!(client_address(false, peer, &xff(&[])), "192.168.1.20");
        assert_eq!(
            client_address(true, peer, &xff(&["6.6.6.6, 203.0.113.9"])),
            "203.0.113.9"
        );
        assert_eq!(
            client_address(true, peer, &xff(&["203.0.113.9, nope"])),
            "192.168.1.20"
        );
        let mapped: IpAddr = "::ffff:10.0.0.7".parse().unwrap();
        assert_eq!(client_address(false, mapped, &xff(&[])), "::ffff:10.0.0.7");
    }

    #[test]
    fn hop_by_hop_headers_go() {
        let mut h = HeaderMap::new();
        h.insert(
            "connection",
            HeaderValue::from_static("keep-alive, x-secret-hop"),
        );
        h.insert("x-secret-hop", HeaderValue::from_static("1"));
        h.insert("keep-alive", HeaderValue::from_static("timeout=5"));
        h.insert("transfer-encoding", HeaderValue::from_static("chunked"));
        h.append("set-cookie", HeaderValue::from_static("a=1"));
        h.append("set-cookie", HeaderValue::from_static("b=2"));
        strip_hop_by_hop(&mut h);
        assert_eq!(h.len(), 2);
        assert_eq!(h.get_all("set-cookie").iter().count(), 2);
    }

    /// A locked token must never make the container look broken or strip the sign-in page: the address the health check
    /// asks and every file the web app is served with as it is (web/public) stay open.
    #[test]
    fn the_health_check_and_every_static_file_are_on_the_allowlist() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let supervisor = std::fs::read_to_string(root.join("build/web-supervisor.sh")).unwrap();
        let probe = supervisor
            .split_once("health_probe()")
            .and_then(|(_, body)| body.split_once("GET /"))
            .and_then(|(_, line)| line.split_whitespace().next())
            .unwrap();
        assert!(
            is_canonical_tainted_path_allowed(&format!("/{probe}"), false),
            "health check: /{probe}"
        );
        // The folders too: the icons moved into one (#4634).
        let public = root.join("web/public");
        let (mut folders, mut files) = (vec![public.clone()], 0);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    folders.push(entry.path());
                    continue;
                }
                let inside = entry.path();
                let path = format!(
                    "/{}",
                    inside.strip_prefix(&public).unwrap().to_str().unwrap()
                );
                assert!(is_canonical_tainted_path_allowed(&path, false), "{path}");
                files += 1;
            }
        }
        assert!(files > 5, "{files}");
    }

    #[test]
    fn r7_legacy_proxy_deny_by_default_and_path_normalization() {
        // Every allowlist & conditional-route entry must carry a non-empty justification.
        for (path, reason) in TAINTED_LOCAL_ONLY_ALLOWLIST
            .iter()
            .chain(TAINTED_CONDITIONAL_EGRESS_GATED_ROUTES.iter())
        {
            assert!(!reason.trim().is_empty(), "missing reason for {path}");
        }

        // Explicitly allowlisted strictly canonical local-only routes pass.
        for ok_path in [
            "/api/diary/hermes-bridge/status",
            "/api/auth/status",
            "/api/workspace",
            "/api/health",
            "/api/ready",
            "/",
            "/ui-v2.html",
            "/v2-boot.js",
            "/layout-mode.js",
            "/version.json",
            "/v2-assets/v2-Bx9K2a.js",
            "/assets/AppHash-Z9.js",
        ] {
            assert!(
                is_canonical_tainted_path_allowed(ok_path, false),
                "expected canonical local-only path to be allowed: {ok_path}"
            );
        }

        // Conditional gateway routes are allowed ONLY when allow_conditional_gateway == true
        // (never forwarded to Node via legacy_proxy).
        assert!(!is_canonical_tainted_path_allowed(
            "/v1/chat/completions",
            false
        ));
        assert!(is_canonical_tainted_path_allowed(
            "/v1/chat/completions",
            true
        ));
        assert!(is_canonical_tainted_path_allowed("/v1/models", true));
        // R9-2: Mixed-case dynamic segments (model IDs, asset hashes) MUST remain allowed!
        assert!(is_canonical_tainted_path_allowed(
            "/v1/models/local:Qwen3",
            true
        ));
        // R9-1: Blanket /api/diary writes & storage-import are DENIED; read-only /api/diary/today
        // is conditional on Rust diary_routes (never allowed on legacy_proxy).
        assert!(!is_canonical_tainted_path_allowed(
            "/api/diary/today",
            false
        ));
        assert!(is_canonical_tainted_path_allowed("/api/diary/today", true));
        assert!(!is_canonical_tainted_path_allowed(
            "/api/diary/storage-import",
            true
        ));
        assert!(!is_canonical_tainted_path_allowed(
            "/api/diary/entries/edit",
            true
        ));
        assert!(!is_canonical_tainted_path_allowed(
            "/api/diary/exchanges",
            true
        ));
        // R9-2: Uppercase static prefixes remain DENIED.
        assert!(!is_canonical_tainted_path_allowed(
            "/V2-ASSETS/v2-Bx9K2a.js",
            false
        ));
        assert!(!is_canonical_tainted_path_allowed(
            "/V1/models/local:Qwen3",
            true
        ));

        // Deny-by-default & R8-2 strict canonicality: /api/chat, model-manager, pull, mtp-artifact,
        // browser, AND EVERY non-canonical spelling (//, /./, %2f%2e%2e, uppercase, etc.) MUST be refused!
        for denied_path in [
            "/api/chat",
            "/api/chat/history",
            "/api/./workspace",
            "//api/workspace",
            "/API/Workspace",
            "/api/models/x%2f%2e%2e%2f%2e%2e%2fworkspace",
            "/api/model-manager/status%2f%2e%2e%2f%2e%2e%2fauth",
            "/api/models/x%2f%2e%2e%2f%2e%2e%2fchat",
            "/api/projects/p1/browser",
            "/api/projects/p1/browser/t1/act",
            "/api/models/mtp-artifact",
            "/api/models/pull",
            "/api/models/machines",
            "/api/model-manager/status",
            "/api/model-manager/card",
            "/api/web-search",
            "/api/providers",
            "/api/mcp/servers",
            "/api/unported-future-route",
            "/api/./models/mtp-artifact",
            "//api/models/mtp-artifact",
            "/api/workspace/../models/mtp-artifact",
            "/api/workspace/%2e%2e/models/mtp-artifact",
            "/api/workspace%2F..%2Fmodels%2Fmtp-artifact",
            "/API/MODELS/MTP-ARTIFACT",
            "/api/workspace/%252e%252e/models/mtp-artifact",
            "/api/workspace%00/evil",
            r"/api/workspace\..\models",
            "/api/workspace/%ZZ",
        ] {
            assert!(
                !is_canonical_tainted_path_allowed(denied_path, true),
                "expected non-allowlisted or non-canonical path to be DENIED: {denied_path}"
            );
        }
    }
}
