//! The `workspace:hermes` token on `/app/hermes/`: how a native app (the Hermes Agent phone app)
//! signs in without a browser session (docs/hermes-phone-app.md). Only workspace_proxy.rs calls this.
//!
//! The token is a service token (`server_auth::service`) holding that one scope, minted and revoked by
//! an administrator. It may arrive as `Authorization: Bearer`, `X-Noevia-Proxy-Token`, the app's own
//! `X-Hermes-Session-Token`, or (websocket handshakes only) `?token=`. None of them reaches Hermes:
//! the proxy drops them and puts the deployment's own session token in their place.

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
/// What of Hermes's own status crosses to the app. `auth_required` is always answered `false`: that is
/// what keeps the app in token mode.
const STATUS_KEEP: [&str; 4] = [
    "version",
    "release_date",
    "gateway_running",
    "gateway_state",
];
const FAILURES_PER_MINUTE: u64 = 10;
const PROBES_PER_MINUTE: u64 = 60;
const MINUTE_MS: i64 = 60_000;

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
}

impl Limits {
    pub(crate) fn new(now: i64) -> Self {
        Limits {
            failures: Mutex::new(RateLimiter::new(now)),
            probes: Mutex::new(RateLimiter::new(now)),
        }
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

/// The answer to a token that was not accepted. Repeated failures from one address are answered 429;
/// a good token is never held back by them.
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
    let shared = Arc::clone(app);
    let any = tokio::task::spawn_blocking(move || {
        let store = shared.identity.store_blocking().ok()?;
        service::any_live_admin_grant(&store, Scope::WorkspaceHermes, identity::now_ms()).ok()
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(false);
    if any && limited(&app.hermes_limits.probes, app, h, peer, PROBES_PER_MINUTE) {
        return Err(Box::new(too_many()));
    }
    Ok(any)
}

/// Hermes's status as the app is told it: the sign-in fields say "a token is enough", and nothing
/// but [`STATUS_KEEP`] comes along. `None` when Hermes did not answer with a JSON object.
pub(crate) fn token_mode_status(body: &[u8]) -> Option<serde_json::Value> {
    let parsed: serde_json::Value = serde_json::from_slice(body).ok()?;
    let from = parsed.as_object()?;
    let mut out = serde_json::Map::new();
    for key in STATUS_KEEP {
        if let Some(v) = from.get(key) {
            out.insert(key.to_string(), v.clone());
        }
    }
    out.insert("auth_required".into(), false.into());
    out.insert(
        "auth_providers".into(),
        serde_json::Value::Array(Vec::new()),
    );
    out.insert("auth_flows".into(), serde_json::Value::Array(Vec::new()));
    Some(serde_json::Value::Object(out))
}

/// Whether the request names an `Origin` that is not this site. A native app sends none; a page on
/// another site always sends its own.
pub(crate) fn foreign_origin(h: &HeaderMap, own: impl Fn(&HeaderMap) -> bool) -> bool {
    h.contains_key(header::ORIGIN) && (h.get_all(header::ORIGIN).iter().count() != 1 || !own(h))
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

/// The upstream address of a token holder's websocket. Hermes reads no header on a handshake, only
/// `?token=` or a ticket, so without a ticket the deployment token goes there.
pub(crate) fn websocket_target(
    path_and_query: String,
    h: &HeaderMap,
    deployment_token: Option<&str>,
) -> String {
    let Some(token) = deployment_token else {
        return path_and_query;
    };
    if has_ticket(&path_and_query, h) {
        return path_and_query;
    }
    let sep = if path_and_query.contains('?') {
        '&'
    } else {
        '?'
    };
    let value: String = form_urlencoded::byte_serialize(token.as_bytes()).collect();
    format!("{path_and_query}{sep}token={value}")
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
        let h = HeaderMap::new();
        assert_eq!(
            websocket_target("/api/ws".into(), &h, Some("a b&c")),
            "/api/ws?token=a+b%26c"
        );
        assert_eq!(
            websocket_target("/api/ws?ticket=t".into(), &h, Some("d")),
            "/api/ws?ticket=t"
        );
        let proto = headers(&[("sec-websocket-protocol", "hermes-gateway-ticket.abc")]);
        assert_eq!(
            websocket_target("/api/ws".into(), &proto, Some("d")),
            "/api/ws"
        );
    }

    #[test]
    fn the_status_the_app_sees_keeps_no_more_than_it_needs() {
        let out = token_mode_status(
            br#"{"auth_required":true,"auth_providers":["session-token"],"version":"1.0.4","components":{"a":1},"gateway_state":"running"}"#,
        )
        .unwrap();
        assert_eq!(
            out,
            serde_json::json!({"version":"1.0.4","gateway_state":"running","auth_required":false,"auth_providers":[],"auth_flows":[]})
        );
        assert!(token_mode_status(b"<html>").is_none());
        assert!(token_mode_status(b"[1]").is_none());
    }
}
