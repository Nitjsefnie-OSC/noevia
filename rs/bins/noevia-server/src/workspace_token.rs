//! The `workspace:hermes` token on `/app/hermes/`: how a native app (the Hermes Agent phone app)
//! signs in without a browser session (docs/hermes-phone-app.md). Only workspace_proxy.rs calls this.
//!
//! The token is a service token (`server_auth::service`) holding that one scope, minted and revoked by
//! an administrator. It may arrive as `Authorization: Bearer`, `X-Noevia-Proxy-Token`, the app's own
//! `X-Hermes-Session-Token`, or (websocket handshakes only) `?token=`. None of them reaches Hermes:
//! the proxy drops them and puts the deployment's own session token in their place, in a header. A
//! handshake takes no header and Hermes logs addresses, so the gateway socket is given a one-use
//! ticket the proxy asks for with that header.

use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use axum::response::IntoResponse;
use server_account::rate::RateLimiter;
use server_auth::request::SERVICE_PREFIX;
use server_auth::service::{self, Scope, ServiceTokenDenied, ServiceTokenInfo};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use url::form_urlencoded;
use zeroize::Zeroizing;

const PROXY_TOKEN_HEADER: &str = "x-noevia-proxy-token";
const SESSION_TOKEN_HEADER: &str = "x-hermes-session-token";
/// Where the app asks, before and after signing in, how this server wants to be signed in to.
pub(crate) const STATUS_PATH: &str = "/app/hermes/api/status";
/// The one websocket a token opens: Hermes's chat gateway.
const GATEWAY_WS_PATH: &str = "/api/ws";
/// Where Hermes hands out one-use socket tickets.
pub(crate) const TICKET_PATH: &str = "/api/webapp/socket-ticket";
/// What of Hermes's own status crosses to a signed-in app. `auth_required` is always answered
/// `false`: that is what keeps the app in token mode.
const STATUS_KEEP: [&str; 5] = [
    "version",
    "release_date",
    "gateway_running",
    "gateway_state",
    "active_agents",
];
const FAILURES_PER_MINUTE: u64 = 10;
const PROBES_PER_MINUTE: u64 = 60;
const MINUTE_MS: i64 = 60_000;
/// How long "does any app token exist" is remembered; minting or revoking one forgets it at once.
const GRANTS_SEEN_MS: i64 = 10_000;

/// What the request carries.
pub(crate) enum Presented {
    /// No Noevia token: the request is the browser's, or nobody's.
    None,
    Token(Zeroizing<String>),
    /// Two different tokens: refused rather than one picked.
    Conflicting,
}

/// The token this request presents. Values that are not Noevia tokens are left alone (the browser's
/// own requests keep their rules), except in `X-Noevia-Proxy-Token`, which names nothing else.
pub(crate) fn presented(h: &HeaderMap, query: Option<&str>, websocket: bool) -> Presented {
    let mut found: Vec<Zeroizing<String>> = Vec::new();
    let mut add = |value: &str| {
        if !found.iter().any(|f| f.as_str() == value) {
            found.push(Zeroizing::new(value.to_string()));
        }
    };
    for v in h.get_all(PROXY_TOKEN_HEADER) {
        let v = v.to_str().map(str::trim).unwrap_or(SERVICE_PREFIX);
        if !v.is_empty() {
            add(v);
        }
    }
    for v in h.get_all(SESSION_TOKEN_HEADER) {
        if let Some(v) = v.to_str().ok().map(str::trim) {
            if v.starts_with(SERVICE_PREFIX) {
                add(v);
            }
        }
    }
    for v in h.get_all(header::AUTHORIZATION) {
        let bearer = v.to_str().ok().and_then(|v| {
            let (scheme, rest) = v.trim().split_once(' ')?;
            scheme.eq_ignore_ascii_case("bearer").then(|| rest.trim())
        });
        if let Some(v) = bearer {
            if v.starts_with(SERVICE_PREFIX) {
                add(v);
            }
        }
    }
    if websocket {
        for (k, v) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
            if k == "token" && v.starts_with(SERVICE_PREFIX) {
                add(&v);
            }
        }
    }
    match (found.pop(), found.is_empty()) {
        (None, _) => Presented::None,
        (Some(one), true) => Presented::Token(one),
        (Some(_), false) => Presented::Conflicting,
    }
}

/// Whether `token` is a live `workspace:hermes` token of an administrator.
pub(crate) async fn verify(
    app: &Arc<App>,
    token: Zeroizing<String>,
) -> Result<ServiceTokenInfo, ServiceTokenDenied> {
    let app = Arc::clone(app);
    tokio::task::spawn_blocking(move || {
        let store = app
            .identity
            .store_blocking()
            .map_err(|_| ServiceTokenDenied::Unavailable)?;
        let writer = app
            .writes
            .writer()
            .map_err(|_| ServiceTokenDenied::Unavailable)?;
        service::verify_service_bearer(
            &store,
            &writer,
            &token,
            Scope::WorkspaceHermes,
            identity::now_ms(),
        )
    })
    .await
    .unwrap_or(Err(ServiceTokenDenied::Unavailable))
}

/// Per-address counters of this server: tokens not accepted, and first probes answered.
pub(crate) struct Limits {
    failures: Mutex<RateLimiter>,
    probes: Mutex<RateLimiter>,
    /// When the grants were last looked through, and whether a live token was among them.
    grants: Mutex<Option<(i64, bool)>>,
}

impl Limits {
    pub(crate) fn new(now: i64) -> Self {
        Limits {
            failures: Mutex::new(RateLimiter::new(now)),
            probes: Mutex::new(RateLimiter::new(now)),
            grants: Mutex::new(None),
        }
    }

    /// Called after a service token is minted or revoked.
    pub(crate) fn forget_grants(&self) {
        if let Ok(mut g) = self.grants.lock() {
            *g = None;
        }
    }

    fn seen_grants(&self, now: i64) -> Option<bool> {
        let seen = (*self.grants.lock().ok()?)?;
        (now.saturating_sub(seen.0) < GRANTS_SEEN_MS).then_some(seen.1)
    }
}

fn limited(
    slot: &Mutex<RateLimiter>,
    app: &App,
    h: &HeaderMap,
    peer: SocketAddr,
    limit: u64,
) -> bool {
    let now = identity::now_ms();
    let key = crate::legacy_proxy::client_address(app.config.trust_proxy, peer.ip(), h);
    match slot.lock() {
        Ok(mut l) => l.charge(&key, limit, MINUTE_MS, now).limited,
        Err(_) => true,
    }
}

/// The refusal for an address that already sent too many tokens that were not accepted, so that its
/// next one is not looked up at all.
pub(crate) fn throttled(app: &App, h: &HeaderMap, peer: SocketAddr) -> Option<Response<Body>> {
    let now = identity::now_ms();
    let key = crate::legacy_proxy::client_address(app.config.trust_proxy, peer.ip(), h);
    let blocked = app
        .hermes_limits
        .failures
        .lock()
        .map_or(true, |l| l.blocked(&key, FAILURES_PER_MINUTE, now));
    blocked.then(too_many)
}

fn too_many() -> Response<Body> {
    let mut res = reply::json(
        StatusCode::TOO_MANY_REQUESTS,
        &serde_json::json!({"error": "too many attempts"}),
        true,
    );
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    res
}

/// The answer to a token that was not accepted. Repeated failures from one address are answered 429,
/// and then [`throttled`] answers for that address until the minute ends.
pub(crate) fn refuse(
    app: &App,
    h: &HeaderMap,
    peer: SocketAddr,
    why: ServiceTokenDenied,
) -> Response<Body> {
    if why == ServiceTokenDenied::Unavailable {
        return identity::Rejection::Unavailable.into_response();
    }
    if limited(
        &app.hermes_limits.failures,
        app,
        h,
        peer,
        FAILURES_PER_MINUTE,
    ) {
        return too_many();
    }
    if why.status() == 403 {
        return identity::forbidden();
    }
    identity::Rejection::Refused(server_auth::identity::Refusal::Unauthorized).into_response()
}

/// Whether this is the app's first question, asked before it has sent any credential: a plain GET of
/// the status with no token and no Noevia session cookie.
pub(crate) fn is_first_probe(method: &Method, path: &str, h: &HeaderMap) -> bool {
    method == Method::GET
        && path == STATUS_PATH
        && !h.contains_key(header::AUTHORIZATION)
        && !h.contains_key(PROXY_TOKEN_HEADER)
        && !h.contains_key(SESSION_TOKEN_HEADER)
        && !h
            .get_all(header::COOKIE)
            .iter()
            .any(|v| v.to_str().is_ok_and(|v| v.contains("cowork_")))
}

/// Whether the first probe is answered at all: only while an administrator has a live token, so a
/// server nobody connected an app to says `unauthorized` as before. `Some` is a refusal to send.
pub(crate) async fn probe_allowed(
    app: &Arc<App>,
    h: &HeaderMap,
    peer: SocketAddr,
) -> Result<bool, Box<Response<Body>>> {
    // Counted before anything is looked up: this address has not signed in.
    if limited(&app.hermes_limits.probes, app, h, peer, PROBES_PER_MINUTE) {
        return Err(Box::new(too_many()));
    }
    let now = identity::now_ms();
    if let Some(any) = app.hermes_limits.seen_grants(now) {
        return Ok(any);
    }
    let shared = Arc::clone(app);
    let any = tokio::task::spawn_blocking(move || {
        let store = shared.identity.store_blocking().ok()?;
        service::any_live_admin_grant(&store, Scope::WorkspaceHermes, identity::now_ms()).ok()
    })
    .await
    .ok()
    .flatten();
    if let (Some(any), Ok(mut seen)) = (any, app.hermes_limits.grants.lock()) {
        *seen = Some((now, any));
    }
    Ok(any.unwrap_or(false))
}

/// All a caller without a credential is told: no sign-in page is in the way. Nothing of Hermes.
pub(crate) fn signed_out_status() -> serde_json::Value {
    serde_json::json!({"auth_required": false, "auth_providers": [], "auth_flows": []})
}

fn status_value_ok(key: &str, value: &serde_json::Value) -> bool {
    match key {
        "version" | "release_date" => value.is_string(),
        "gateway_running" => value.is_boolean(),
        "gateway_state" => value.is_string() || value.is_null(),
        "active_agents" => value.as_u64().is_some(),
        _ => false,
    }
}

/// Hermes's status as a signed-in app is told it: the sign-in fields say "a token is enough", and
/// nothing but [`STATUS_KEEP`] comes along (each checked by type; malformed values are dropped).
/// A missing `active_agents` defaults to `0` so older upstream builds match the app's decoder.
/// `None` when Hermes did not answer with a JSON object.
pub(crate) fn token_mode_status(body: &[u8]) -> Option<serde_json::Value> {
    let parsed: serde_json::Value = serde_json::from_slice(body).ok()?;
    let from = parsed.as_object()?;
    let mut out = signed_out_status();
    if let Some(to) = out.as_object_mut() {
        for key in STATUS_KEEP {
            if let Some(v) = from.get(key) {
                if status_value_ok(key, v) {
                    to.insert(key.to_string(), v.clone());
                }
            } else if key == "active_agents" {
                to.insert(key.to_string(), serde_json::json!(0));
            }
        }
    }
    Some(out)
}

/// Whether the request names an `Origin` that is not this site. A native app sends none; a page on
/// another site always sends its own.
pub(crate) fn foreign_origin(h: &HeaderMap, own: impl Fn(&HeaderMap) -> bool) -> bool {
    h.contains_key(header::ORIGIN) && (h.get_all(header::ORIGIN).iter().count() != 1 || !own(h))
}

/// The `Origin` a packaged desktop app (Hermes Desktop, Electron) sends when its `file://` page dials
/// the gateway socket: exactly `file://`, and only one `Origin` header. Anything else stays foreign,
/// an `https://` site and the opaque `null` included: any web page can send `null` (from a sandboxed
/// frame or a `data:` page), but only a local file can send `file://`.
pub(crate) fn desktop_origin(h: &HeaderMap) -> bool {
    let mut all = h.get_all(header::ORIGIN).iter();
    matches!(
        (all.next(), all.next()),
        (Some(v), None) if v.as_bytes() == b"file://"
    )
}

/// Whether `path_and_query` (as Hermes sees it) is the gateway socket's address.
pub(crate) fn is_gateway_socket(path_and_query: &str) -> bool {
    path_and_query
        .split_once('?')
        .map_or(path_and_query, |(p, _)| p)
        == GATEWAY_WS_PATH
}

/// `path_and_query` without any Noevia token in a `token` parameter; with `every`, without any `token`
/// parameter at all. Other parameters are kept byte for byte.
pub(crate) fn without_token_params(path_and_query: &str, every: bool) -> String {
    let Some((path, query)) = path_and_query.split_once('?') else {
        return path_and_query.to_string();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            !form_urlencoded::parse(pair.as_bytes())
                .any(|(k, v)| k == "token" && (every || v.trim().starts_with(SERVICE_PREFIX)))
        })
        .collect();
    if kept.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", kept.join("&"))
    }
}

/// What a token holder may do at Hermes, by the path Hermes will see (`path_and_query` after the
/// prefix). The token opens the chat and nothing else, so only the gateway socket may be upgraded, and
/// the only ticket it may ask for is the gateway's: Hermes also mints tickets for its host terminal,
/// voice, relay and plugin sockets, and for the browser-window handoff, and the deployment token
/// Noevia adds would let it. The answer is the refusal's reason.
pub(crate) fn token_may(
    method: &Method,
    path_and_query: &str,
    websocket: bool,
    h: &HeaderMap,
) -> Result<(), &'static str> {
    let (path, query) = path_and_query
        .split_once('?')
        .unwrap_or((path_and_query, ""));
    // Hermes decodes the path (`/w%65bapp` is `/webapp`) after the checks below read it raw, and
    // nothing the app asks for is encoded: refuse any `%` in the path, whatever follows.
    if path.contains('%') {
        return Err("this token's requests use a plain path");
    }
    if websocket {
        return if path == GATEWAY_WS_PATH {
            Ok(())
        } else {
            Err("this token opens the gateway socket only")
        };
    }
    let lower = path.to_ascii_lowercase();
    let handoff = lower.starts_with("/api/webapp") || lower.starts_with("/webapp");
    if !handoff {
        return Ok(());
    }
    const ONLY: &str = "this token may ask for a gateway socket ticket only";
    let mut sockets = Vec::new();
    let mut profiles = 0;
    let mut others = 0;
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "socket" => sockets.push(v.into_owned()),
            "profile" => profiles += 1,
            _ => others += 1,
        }
    }
    let no_body = h.get_all(header::CONTENT_LENGTH).iter().count() <= 1
        && h.get(header::CONTENT_LENGTH)
            .is_none_or(|v| v.as_bytes() == b"0")
        && !h.contains_key(header::TRANSFER_ENCODING);
    let exact = path == TICKET_PATH
        && *method == Method::POST
        && sockets == ["gateway"]
        && profiles <= 1
        && others == 0
        && no_body;
    if exact {
        Ok(())
    } else {
        Err(ONLY)
    }
}

/// Whether a websocket handshake already carries a Hermes one-use ticket.
fn has_ticket(path_and_query: &str, h: &HeaderMap) -> bool {
    let query = path_and_query.split_once('?').map_or("", |(_, q)| q);
    form_urlencoded::parse(query.as_bytes()).any(|(k, _)| k == "ticket")
        || h.get_all(header::SEC_WEBSOCKET_PROTOCOL).iter().any(|v| {
            v.to_str().is_ok_and(|v| {
                v.contains("hermes-gateway-ticket.") || v.contains("hermes-plugin-ticket.")
            })
        })
}

/// Whether a token holder's handshake needs a ticket before it is forwarded: the gateway socket,
/// when the app did not bring one. Any other socket is forwarded as it is, and Hermes refuses it.
pub(crate) fn needs_ticket(path_and_query: &str, h: &HeaderMap) -> bool {
    let path = path_and_query
        .split_once('?')
        .map_or(path_and_query, |(p, _)| p);
    path == GATEWAY_WS_PATH && !has_ticket(path_and_query, h)
}

/// What to ask Hermes for: a gateway ticket, for the profile the handshake names.
pub(crate) fn ticket_target(path_and_query: &str) -> String {
    let query = path_and_query.split_once('?').map_or("", |(_, q)| q);
    let mut out = format!("{TICKET_PATH}?socket=gateway");
    for pair in query.split('&') {
        if form_urlencoded::parse(pair.as_bytes()).any(|(k, _)| k == "profile") {
            out.push('&');
            out.push_str(pair);
        }
    }
    out
}

/// The handshake's address with the ticket in `body` (Hermes's answer) added. `None` unless that is
/// a ticket: what goes into an address is only ever URL-safe characters.
pub(crate) fn with_ticket(path_and_query: &str, body: &[u8]) -> Option<String> {
    let answer: serde_json::Value = serde_json::from_slice(body).ok()?;
    let ticket = answer.get("ticket")?.as_str()?;
    let plain = !ticket.is_empty()
        && ticket.len() <= 512
        && ticket
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    let sep = if path_and_query.contains('?') {
        '&'
    } else {
        '?'
    };
    plain.then(|| format!("{path_and_query}{sep}ticket={ticket}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    fn token(p: Presented) -> Option<String> {
        match p {
            Presented::Token(t) => Some(t.to_string()),
            _ => None,
        }
    }

    #[test]
    fn each_carrier_is_read_and_two_different_tokens_are_refused() {
        for h in [
            headers(&[("authorization", "Bearer nvs_a")]),
            headers(&[("authorization", "bearer   nvs_a ")]),
            headers(&[("x-noevia-proxy-token", "nvs_a")]),
            headers(&[("x-hermes-session-token", "nvs_a")]),
            headers(&[
                ("authorization", "Bearer nvs_a"),
                ("x-hermes-session-token", "nvs_a"),
            ]),
        ] {
            assert_eq!(token(presented(&h, None, false)).as_deref(), Some("nvs_a"));
        }
        let none = headers(&[("authorization", "Bearer nva_device")]);
        assert!(matches!(presented(&none, None, false), Presented::None));
        let other = headers(&[("x-hermes-session-token", "deployment-token")]);
        assert!(matches!(presented(&other, None, false), Presented::None));
        assert!(matches!(
            presented(&HeaderMap::new(), Some("token=nvs_a"), false),
            Presented::None
        ));
        assert_eq!(
            token(presented(&HeaderMap::new(), Some("x=1&token=nvs_a"), true)).as_deref(),
            Some("nvs_a")
        );
        let two = headers(&[
            ("authorization", "Bearer nvs_a"),
            ("x-noevia-proxy-token", "nvs_b"),
        ]);
        assert!(matches!(
            presented(&two, None, false),
            Presented::Conflicting
        ));
    }

    #[test]
    fn no_noevia_token_is_left_in_the_upstream_address() {
        for (from, some, every) in [
            ("/api/ws?token=nvs_a", "/api/ws", "/api/ws"),
            (
                "/api/ws?a=1&token=nvs_a&b=%20",
                "/api/ws?a=1&b=%20",
                "/api/ws?a=1&b=%20",
            ),
            ("/api/ws?%74oken=nvs%5Fa&a=1", "/api/ws?a=1", "/api/ws?a=1"),
            ("/api/ws?token=other", "/api/ws?token=other", "/api/ws"),
            ("/api/ws?ticket=t", "/api/ws?ticket=t", "/api/ws?ticket=t"),
            ("/x", "/x", "/x"),
        ] {
            assert_eq!(without_token_params(from, false), some, "{from}");
            assert_eq!(without_token_params(from, true), every, "{from}");
        }
    }

    #[test]
    fn only_the_gateway_socket_is_ticketed_and_only_with_a_plain_ticket() {
        let h = HeaderMap::new();
        assert!(needs_ticket("/api/ws", &h));
        assert!(needs_ticket("/api/ws?profile=a", &h));
        for other in [
            "/api/ws?ticket=t",
            "/api/wsx",
            "/api/ws/",
            "/api/pty",
            "/ws",
        ] {
            assert!(!needs_ticket(other, &h), "{other}");
        }
        let proto = headers(&[("sec-websocket-protocol", "hermes-gateway-ticket.abc")]);
        assert!(!needs_ticket("/api/ws", &proto));
        assert_eq!(
            ticket_target("/api/ws"),
            "/api/webapp/socket-ticket?socket=gateway"
        );
        assert_eq!(
            ticket_target("/api/ws?x=1&profile=a%20b&socket=plugin"),
            "/api/webapp/socket-ticket?socket=gateway&profile=a%20b"
        );
        let answer = br#"{"ticket":"aB-9_.z","ttl_seconds":30}"#;
        assert_eq!(
            with_ticket("/api/ws", answer).as_deref(),
            Some("/api/ws?ticket=aB-9_.z")
        );
        assert_eq!(
            with_ticket("/api/ws?profile=a", answer).as_deref(),
            Some("/api/ws?profile=a&ticket=aB-9_.z")
        );
        let long = format!(r#"{{"ticket":"{}"}}"#, "a".repeat(513));
        for bad in [
            "",
            "<html>",
            "{}",
            r#"{"ticket":""}"#,
            r#"{"ticket":7}"#,
            r#"{"ticket":"a&token=b"}"#,
            r#"{"ticket":"a b"}"#,
            &long,
        ] {
            assert_eq!(with_ticket("/api/ws", bad.as_bytes()), None, "{bad}");
        }
    }

    #[test]
    fn only_a_file_page_is_a_desktop_origin() {
        let origin = |v: &str| desktop_origin(&headers(&[("origin", v)]));
        assert!(origin("file://"));
        for other in [
            "file:///",
            "file:///etc/passwd",
            "file://host",
            "FILE://",
            "null",
            "Null",
            "NULL",
            "https://evil.example",
            "http://localhost",
            "app://x",
            "",
            " file://",
            "file:// ",
        ] {
            assert!(!origin(other), "{other:?}");
        }
        assert!(!desktop_origin(&HeaderMap::new()));
        let mut two = HeaderMap::new();
        two.append(header::ORIGIN, HeaderValue::from_static("file://"));
        two.append(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!desktop_origin(&two));
        assert!(is_gateway_socket("/api/ws"));
        assert!(is_gateway_socket("/api/ws?profile=a"));
        for other in [
            "/api/ws/",
            "/api/wsx",
            "/api/host-terminal",
            "/ws",
            "/api/sessions",
            "/",
        ] {
            assert!(!is_gateway_socket(other), "{other}");
        }
    }

    #[test]
    fn a_token_reaches_the_gateway_socket_and_a_gateway_ticket_only() {
        let none = HeaderMap::new();
        let ok = |m: &Method, pq: &str, ws: bool| token_may(m, pq, ws, &none).is_ok();
        // Sockets: only /api/ws.
        assert!(ok(&Method::GET, "/api/ws", true));
        assert!(ok(&Method::GET, "/api/ws?ticket=a&profile=b", true));
        for other in [
            "/ws",
            "/ws?x=1",
            "/api/host-terminal",
            "/api/host-terminal?ticket=a",
            "/api/audio/speak",
            "/api/relay/x/ws",
            "/api/plugins/p/ws",
            "/api/ws/",
            "/api/wsx",
            "/API/ws",
        ] {
            assert!(!ok(&Method::GET, other, true), "{other}");
        }
        // Tickets: exactly socket=gateway, optionally a profile, no body.
        let t = "/api/webapp/socket-ticket";
        assert!(ok(&Method::POST, &format!("{t}?socket=gateway"), false));
        assert!(ok(
            &Method::POST,
            &format!("{t}?socket=gateway&profile=a"),
            false
        ));
        for bad in [
            t.to_string(),
            format!("{t}?socket=host-terminal"),
            format!("{t}?socket=speak-stream"),
            format!("{t}?socket=gateway&socket=host-terminal"),
            format!("{t}?socket=host-terminal&socket=gateway"),
            format!("{t}?socket=gateway&plugin=x"),
            format!("{t}?socket=gateway&connection_id=x"),
            format!("{t}?socket=gateway&profile=a&profile=b"),
            format!("{t}?socket=Gateway"),
            format!("{t}/?socket=gateway"),
            format!("{}?socket=gateway", t.to_uppercase()),
            "/api/webapp/window-ticket".to_string(),
            "/webapp/window-session".to_string(),
            "/api/webapp".to_string(),
        ] {
            assert!(!ok(&Method::POST, &bad, false), "{bad}");
        }
        assert!(!ok(&Method::GET, &format!("{t}?socket=gateway"), false));
        // An encoded path gets past a raw match and is decoded by Hermes: refused, in any case.
        for encoded in [
            "/api/w%65bapp/socket-ticket?socket=host-terminal",
            "/api/webapp/socket%2Dticket?socket=host-terminal",
            "/%61pi/webapp/socket-ticket?socket=host-terminal",
            "/api/webapp/%73ocket-ticket?socket=gateway",
            "/%61pi/webapp/window-ticket",
            "/w%65bapp/window-session",
            "/api/webapp/w%6Findow-ticket",
            "/api/%70lugins/x",
            "/api/sessions%2f..%2fhost-terminal",
        ] {
            assert!(!ok(&Method::POST, encoded, false), "{encoded}");
            assert!(!ok(&Method::GET, encoded, true), "{encoded}");
        }
        // A `%` in the query is only a value, and the plain flow has one: a profile with a space.
        assert!(ok(
            &Method::POST,
            "/api/webapp/socket-ticket?socket=gateway&profile=a%20b",
            false
        ));
        assert!(ok(&Method::GET, "/api/ws?profile=a%20b", true));
        // A batch rides in the body.
        let ask = format!("{t}?socket=gateway");
        for (name, value) in [("content-length", "40"), ("transfer-encoding", "chunked")] {
            let h = headers(&[(name, value)]);
            assert!(token_may(&Method::POST, &ask, false, &h).is_err(), "{name}");
        }
        assert!(token_may(
            &Method::POST,
            &ask,
            false,
            &headers(&[("content-length", "0")])
        )
        .is_ok());
        // Everything else Hermes serves is not this rule's business.
        assert!(ok(&Method::GET, "/api/sessions", false));
        assert!(ok(&Method::GET, "/api/status", false));
    }

    #[test]
    fn the_status_the_app_sees_keeps_no_more_than_it_needs() {
        let out = token_mode_status(
            br#"{"auth_required":true,"auth_providers":["session-token"],"version":"1.0.4","release_date":"2026-12-01","components":{"a":1},"gateway_running":true,"gateway_state":"running","active_agents":2,"gateway_busy":true,"gateway_drainable":true,"active_sessions":9,"hermes_home":"/secret/path","install_id":"abc","profiles":["default"]}"#,
        )
        .unwrap();
        assert_eq!(
            out,
            serde_json::json!({
                "version":"1.0.4",
                "release_date":"2026-12-01",
                "gateway_running":true,
                "gateway_state":"running",
                "active_agents":2,
                "auth_required":false,
                "auth_providers":[],
                "auth_flows":[]
            })
        );
        let missing = token_mode_status(br#"{"version":"1.0.4","gateway_state":null}"#).unwrap();
        assert_eq!(
            missing,
            serde_json::json!({
                "version":"1.0.4",
                "gateway_state":null,
                "active_agents":0,
                "auth_required":false,
                "auth_providers":[],
                "auth_flows":[]
            })
        );
        assert!(token_mode_status(b"<html>").is_none());
        assert!(token_mode_status(b"[1]").is_none());
    }

    #[test]
    fn status_drops_wrong_types_and_extra_fields() {
        for bad in [r#""2""#, "-1", "1.5", "1.0", "true", "null", "[]", "{}"] {
            let body = format!(
                r#"{{"version":123,"release_date":false,"gateway_running":"yes","gateway_state":42,"active_agents":{bad},"active_sessions":3,"gateway_busy":false,"gateway_drainable":true,"hermes_home":"/tmp/x","profiles":["p"]}}"#
            );
            let out = token_mode_status(body.as_bytes()).unwrap();
            assert_eq!(
                out,
                serde_json::json!({
                    "auth_required":false,
                    "auth_providers":[],
                    "auth_flows":[]
                }),
                "active_agents={bad}"
            );
        }
    }
}
