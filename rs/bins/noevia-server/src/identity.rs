//! The validated identity for Rust-owned routes (full-Rust migration M2): server-auth's port of
//! core index.cjs's session gate over a read-only `UI_DATA_DIR/cowork.db`.
//!
//! A Rust-owned handler takes [`ValidatedIdentity`] as an argument; the request then only
//! reaches the handler when Node's gate would have let it through, and is refused with Node's
//! exact 401/403 otherwise. The M3 account routes (account_routes.rs, crates/server-account) run
//! the same gate inside their own pipeline, because Node's open mounts come before it.
//!
//! Fail closed: until `cowork.db` exists and has the schema this build knows, or when the auth
//! environment is invalid (an unknown NOEVIA_FEATURE_NATIVE_CLIENT_AUTH value, which also stops
//! Node), every extraction answers 503 and nothing is treated as signed in. Rust owns sign-in
//! (permanent since sbstndalton/noevia#1071), so main() exits on [`Status::Refused`] (schema newer
//! than known); config.rs already refuses to start without UI_DATA_DIR or with an invalid auth
//! environment.

use crate::reply;
use crate::App;
use axum::body::Body;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{header, HeaderValue, Response, StatusCode};
use axum::response::IntoResponse;
use server_auth::{Authenticator, Creds, Identity, Refusal};
use server_store::{Store, StoreError};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// What [`IdentityLayer::status`] reports at startup (never a token or path content).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Ready,
    /// Not usable yet (no UI_DATA_DIR, no database yet, Node not finished migrating).
    Unavailable(String),
    /// Usable never without an update: the schema is newer than this build, or the auth
    /// environment is invalid.
    Refused(String),
}

pub struct IdentityLayer {
    data_dir: Option<PathBuf>,
    auth: Result<Authenticator, String>,
    /// Opened on first use and kept once it opens; a failed open is retried next time.
    store: Mutex<Option<Arc<Store>>>,
}

impl IdentityLayer {
    pub fn new(config: &crate::config::Config) -> Self {
        IdentityLayer {
            data_dir: config.data_dir.clone(),
            auth: config.auth.clone().map(Authenticator::new),
            store: Mutex::new(None),
        }
    }

    fn store(&self) -> Result<Arc<Store>, StoreError> {
        let mut slot = self.store.lock().map_err(|_| StoreError::Poisoned)?;
        if let Some(s) = slot.as_ref() {
            return Ok(Arc::clone(s));
        }
        let dir = self
            .data_dir
            .as_ref()
            .ok_or_else(|| StoreError::NotReady("UI_DATA_DIR is not set".into()))?;
        let store = Arc::new(Store::open(dir)?);
        *slot = Some(Arc::clone(&store));
        Ok(store)
    }

    /// The request gate's authenticator, unless the auth environment is invalid.
    pub fn authenticator(&self) -> Option<&Authenticator> {
        self.auth.as_ref().ok()
    }

    /// The read-only store (blocking: opens it the first time).
    pub fn store_blocking(&self) -> Result<Arc<Store>, StoreError> {
        self.store()
    }

    /// Blocking: opens the store if needed.
    pub fn status(&self) -> Status {
        let auth = match &self.auth {
            Ok(a) => a,
            Err(e) => return Status::Refused(e.clone()),
        };
        match self.store() {
            Ok(store) => {
                if !auth.config().old_cookie_names {
                    if let Ok(Some(where_found)) = store.read(|r| auth.has_http_own_address(r)) {
                        return Status::Refused(format!(
                            "NOEVIA_OLD_COOKIE_NAMES=0 requires https:// addresses only (found http:// in {where_found})"
                        ));
                    }
                }
                Status::Ready
            }
            Err(e @ StoreError::SchemaTooNew { .. }) => Status::Refused(e.to_string()),
            Err(e) => Status::Unavailable(e.to_string()),
        }
    }

    /// Fresh header-only admission for framing preferences. Read the clock
    /// inside the store transaction, after lazy store/lock admission.
    pub fn gate_current_blocking(
        &self,
        creds: &Creds,
        pathname: &str,
    ) -> Result<Identity, Rejection> {
        let auth = self.auth.as_ref().map_err(|_| Rejection::Unavailable)?;
        let store = self.store().map_err(|_| Rejection::Unavailable)?;
        match store.read(|reader| auth.gate_in(reader, creds, pathname, now_ms())) {
            Ok(Ok(id)) => Ok(id),
            Ok(Err(why)) => Err(Rejection::Refused(why)),
            Err(_) => Err(Rejection::Unavailable),
        }
    }

    /// The gate of an embedded same-origin workspace (`server_auth::Authenticator::gate_embedded_in`).
    /// Blocking (SQLite).
    pub fn gate_embedded_blocking(
        &self,
        creds: &Creds,
        now_ms: i64,
    ) -> Result<Identity, Rejection> {
        let auth = self.auth.as_ref().map_err(|_| Rejection::Unavailable)?;
        let store = self.store().map_err(|_| Rejection::Unavailable)?;
        match store.read(|reader| auth.gate_embedded_in(reader, creds, now_ms)) {
            Ok(Ok(id)) => Ok(id),
            Ok(Err(refusal)) => Err(Rejection::Refused(refusal)),
            Err(_) => Err(Rejection::Unavailable),
        }
    }

    /// [`gate_embedded_blocking`](Self::gate_embedded_blocking) for a WebSocket that only our own pages may open
    /// (`server_auth::Authenticator::gate_own_page_in`). Blocking (SQLite).
    pub fn gate_own_page_blocking(
        &self,
        creds: &Creds,
        now_ms: i64,
    ) -> Result<Identity, Rejection> {
        let auth = self.auth.as_ref().map_err(|_| Rejection::Unavailable)?;
        let store = self.store().map_err(|_| Rejection::Unavailable)?;
        match store.read(|reader| auth.gate_own_page_in(reader, creds, now_ms)) {
            Ok(Ok(id)) => Ok(id),
            Ok(Err(refusal)) => Err(Rejection::Refused(refusal)),
            Err(_) => Err(Rejection::Unavailable),
        }
    }

    /// Node's gate for an /api/ request outside publicAuthRoutes. Blocking (SQLite).
    pub fn gate_blocking(
        &self,
        creds: &Creds,
        pathname: &str,
        now_ms: i64,
    ) -> Result<Identity, Rejection> {
        let auth = self.auth.as_ref().map_err(|_| Rejection::Unavailable)?;
        let store = self.store().map_err(|_| Rejection::Unavailable)?;
        match auth.gate(&store, creds, pathname, now_ms) {
            Ok(Ok(id)) => Ok(id),
            Ok(Err(refusal)) => Err(Rejection::Refused(refusal)),
            Err(_) => Err(Rejection::Unavailable),
        }
    }

    /// Whether a request comes from this server's own pages, or from no browser at all: the rule of the routes that
    /// answer before sign-in, for a read that needs it too. Blocking (SQLite).
    pub fn from_here_blocking(&self, creds: &Creds) -> Result<bool, Rejection> {
        let auth = self.auth.as_ref().map_err(|_| Rejection::Unavailable)?;
        let store = self.store().map_err(|_| Rejection::Unavailable)?;
        let origin = store
            .read(|r| auth.origin_valid(r, creds))
            .map_err(|_| Rejection::Unavailable)?;
        Ok(origin && server_auth::identity::open_fetch_site_valid(creds))
    }

    /// Checks whether an `/api/` request satisfies [`api_read_policy`] for `method` and `path`.
    /// Fails closed (returns `Ok(false)` -> 403) when origin or fetch-site is disallowed.
    pub fn api_origin_allowed_blocking(
        &self,
        creds: &Creds,
        method: &str,
        path: &str,
    ) -> Result<bool, Rejection> {
        let policy = api_read_policy(method, path);
        if policy == ApiReadPolicy::AllowWithout {
            return Ok(true);
        }
        let auth = self.auth.as_ref().map_err(|_| Rejection::Unavailable)?;
        let old_cookie_names = auth.config().old_cookie_names;
        let has_origin = creds.origin.as_deref().is_some_and(|o| !o.is_empty());
        if !has_origin {
            // Without an Origin header the verdict depends only on Sec-Fetch-Site / cookies,
            // never on the stored origin, so we avoid opening the store (keeps probes and
            // pre-setup routes answering as their own handler would, never 503 here).
            return Ok(api_origin_allowed(
                creds,
                method,
                policy,
                true,
                true,
                old_cookie_names,
            ));
        }
        let store = self.store().map_err(|_| Rejection::Unavailable)?;
        let (origin_ok, origin_known) = store
            .read(|r| {
                let current = auth.current_origin(r)?;
                let valid = auth.origin_valid(r, creds)?;
                Ok((valid, current != server_auth::CurrentOrigin::Unset))
            })
            .map_err(|_| Rejection::Unavailable)?;
        Ok(api_origin_allowed(
            creds,
            method,
            policy,
            origin_ok,
            origin_known,
            old_cookie_names,
        ))
    }
}

/// Origin / `Sec-Fetch-Site` policy for `/api/` routes (reads included).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiReadPolicy {
    /// Default for every `/api` route (including any future route not listed below).
    OwnPageOnly,
    /// Return from an external sign-in page (OAuth callback): GET only, top-level navigation
    /// (`Sec-Fetch-Mode: navigate` and `Sec-Fetch-Dest: document`), never embedded or fetched
    /// cross-site, and only for routes that check a one-use state bound to the user's session.
    SignInReturn,
    /// Direct download links (`<a href download>`): allows `same-origin` or `none` (new tab),
    /// while still refusing `same-site` and `cross-site`.
    LinkDownload,
    /// Exempt from the Origin / `Sec-Fetch-Site` check (webhooks, readiness probe, internal
    /// loopback bridge). Route-level auth/state/token checks still apply.
    AllowWithout,
}

/// Routes that accept a top-level browser return (`GET`, `Sec-Fetch-Mode: navigate`,
/// `Sec-Fetch-Dest: document`) from another sign-in page. Each route checks a one-use `state`
/// bound to the signed-in session.
/// Adding an entry here requires a security review.
pub const SIGN_IN_RETURNS: &[&str] = &[
    "/api/mcp-oauth/callback",
    "/api/providers/{kind}/auth/callback",
];

/// Explicit exceptions to [`ApiReadPolicy::OwnPageOnly`]: `(method, pattern, policy)`.
/// `method == "*"` matches any method. Every `/api` route NOT listed here defaults to
/// [`ApiReadPolicy::OwnPageOnly`].
/// Adding an entry here requires a security review.
pub const API_ROUTE_EXCEPTIONS: &[(&str, &str, ApiReadPolicy)] = &[
    ("GET", "/api/ready", ApiReadPolicy::AllowWithout),
    ("POST", "/api/flows/hooks/{id}", ApiReadPolicy::AllowWithout),
    (
        "*",
        "/api/internal/hermes-diary/v1{*?}",
        ApiReadPolicy::AllowWithout,
    ),
    (
        "GET",
        "/api/projects/{id}/documents/original",
        ApiReadPolicy::LinkDownload,
    ),
    (
        "GET",
        "/api/projects/{id}/uploads/original",
        ApiReadPolicy::LinkDownload,
    ),
    (
        "GET",
        "/api/projects/{id}/{*}/original",
        ApiReadPolicy::LinkDownload,
    ),
    (
        "GET",
        "/api/projects/{id}/assets/{assetId}",
        ApiReadPolicy::LinkDownload,
    ),
];

/// Matches a `routes.toml`-style path pattern (`{id}`, `{*}`, `{*?}`) against a concrete path.
pub fn api_pattern_matches(pattern: &str, path: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix("{*?}") {
        let base = prefix.trim_end_matches('/');
        return path == base
            || path
                .strip_prefix(base)
                .is_some_and(|rest| rest.starts_with('/'));
    }
    if !pattern.contains('{') {
        return pattern == path;
    }
    let mut pat_parts = pattern.split('/');
    let mut path_parts = path.split('/');
    loop {
        match (pat_parts.next(), path_parts.next()) {
            (None, None) => return true,
            (Some(p), Some(s)) => {
                if p.starts_with('{') && p.ends_with('}') {
                    if s.is_empty() {
                        return false;
                    }
                } else if p != s {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// Returns the effective [`ApiReadPolicy`] for `method` and `path`.
/// Any `/api` path without an explicit exception defaults to [`ApiReadPolicy::OwnPageOnly`].
pub fn api_read_policy(method: &str, path: &str) -> ApiReadPolicy {
    if method.eq_ignore_ascii_case("GET")
        && SIGN_IN_RETURNS
            .iter()
            .any(|pattern| api_pattern_matches(pattern, path))
    {
        return ApiReadPolicy::SignInReturn;
    }
    for (pat_method, pattern, policy) in API_ROUTE_EXCEPTIONS {
        if (*pat_method == "*" || pat_method.eq_ignore_ascii_case(method))
            && api_pattern_matches(pattern, path)
        {
            return *policy;
        }
    }
    ApiReadPolicy::OwnPageOnly
}

/// Pure header verdict for [`IdentityLayer::api_origin_allowed_blocking`].
/// In Release A (`old_cookie_names == true`), a request with neither `Origin` nor
/// `Sec-Fetch-Site` stays allowed, and `Sec-Fetch-Site: none` on `GET` stays allowed on every
/// `/api/` address. Refused in Release A are `same-site` / `cross-site` (outside `SIGN_IN_RETURNS`)
/// and foreign `Origin` headers. In Release B (`old_cookie_names == false`), the stricter rules
/// apply. On a `SignInReturn` top-level `GET` navigation (`navigate`/`document`), `Origin: null`
/// is allowed because a cross-site form redirect can send it; the route's one-use `state` decides.
pub fn api_origin_allowed(
    creds: &Creds,
    method: &str,
    policy: ApiReadPolicy,
    origin_valid: bool,
    origin_known: bool,
    old_cookie_names: bool,
) -> bool {
    if policy == ApiReadPolicy::AllowWithout {
        return true;
    }
    let is_top_level_get_nav = method.eq_ignore_ascii_case("GET")
        && creds.sec_fetch_mode.as_deref() == Some("navigate")
        && creds.sec_fetch_dest.as_deref() == Some("document");
    let origin = creds.origin.as_deref().unwrap_or("");
    let has_origin = !origin.is_empty();
    let sign_in_null_origin =
        policy == ApiReadPolicy::SignInReturn && is_top_level_get_nav && origin == "null";
    if has_origin
        && !sign_in_null_origin
        && (!origin_valid || (!old_cookie_names && !origin_known))
    {
        return false;
    }
    match creds.sec_fetch_site.as_deref() {
        Some("same-origin") => true,
        Some("none") => {
            (old_cookie_names && method.eq_ignore_ascii_case("GET"))
                || policy == ApiReadPolicy::LinkDownload
                || (policy == ApiReadPolicy::SignInReturn && is_top_level_get_nav)
        }
        Some("cross-site") | Some("same-site") => {
            policy == ApiReadPolicy::SignInReturn && is_top_level_get_nav
        }
        Some(_) => false,
        None => {
            if has_origin && origin_known && origin_valid {
                true
            } else if old_cookie_names {
                true
            } else {
                !server_auth::request::has_session_cookie_with(creds, false)
            }
        }
    }
}

/// 403 `{"error":"origin not allowed"}` for cross-origin or same-site `/api/` requests.
pub fn origin_forbidden() -> Response<Body> {
    reply::json(
        StatusCode::FORBIDDEN,
        &serde_json::json!({"error": "origin not allowed"}),
        true,
    )
}

/// The credential-bearing headers of a request, as Node's `req.headers` presents them.
pub fn creds_of(parts: &Parts) -> Creds {
    Creds::from_headers(
        parts.method.as_str(),
        parts
            .headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_bytes())),
    )
}

/// `Date.now()`.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// `new URL(req.url, 'http://h').pathname`, or None when it does not parse.
pub fn whatwg_pathname(parts: &Parts) -> Option<String> {
    whatwg_pathname_of(&parts.uri)
}

/// [`whatwg_pathname`] for a request URI.
pub fn whatwg_pathname_of(uri: &axum::http::Uri) -> Option<String> {
    let target = uri
        .path_and_query()
        .map_or_else(|| uri.path(), |pq| pq.as_str());
    let base = url::Url::parse("http://h").ok()?;
    let parsed = url::Url::options()
        .base_url(Some(&base))
        .parse(target)
        .ok()?;
    Some(parsed.path().to_string())
}

/// Path prefixes that authorise a service token themselves, with `server_auth::service::verify_service_bearer`
/// (the inbound `/v1` gateway adds its own here when it mounts). None today: every other path is denied
/// to a service token.
pub const GATEWAY_PREFIXES: &[&str] = &[];

/// The front's own check of a request that carries a service token (`Authorization: Bearer nvs_…`),
/// run before any dispatch (so before HEAD is served as GET, and for routes Node would answer): only the
/// three routes a scope can allow (`POST /api/chat`, `POST /api/agents/runs`,
/// `GET /api/brain/pages/<name>`) pass, matched on the path as sent and on its WHATWG pathname, which
/// must be the same; which of them THIS token may use is the gate's check, by its scopes
/// (`server_auth::service`). Anything else is the one 403 body, whether or not the token is any good.
/// `None`: no service token, or a request that goes on to the gate.
pub async fn service_scope_check(
    app: &Arc<App>,
    creds: Creds,
    path: String,
    method: String,
) -> Option<Response<Body>> {
    // A route some scope allows: a live token must hold THAT scope, here, so the answer is the same
    // whichever handler (or Node) would have served the route. A token that is no good goes on and the
    // gate refuses it 401.
    let layer = Arc::clone(&app.identity);
    let (agent_run, request_path, request_method) =
        (is_agent_run(&method, &path), path.clone(), method.clone());
    let bridge = Arc::clone(&app.hermes_diary_bridge);
    let data_dir = app.config.data_dir.clone();
    let lineage = crate::egress::current_context()
        .map(|c| c.lineage())
        .unwrap_or(crate::hermes_diary_bridge::LineageHeader::Absent);
    // R3-4: fail CLOSED (500) on SQLite store, auth DB, or blocking-task errors (never fall through).
    enum ScopeVerdict {
        NoAuth,
        Denied,
        Tainted(String, crate::egress::CredentialScope),
        Allowed,
    }
    let verdict: Result<ScopeVerdict, ()> = tokio::task::spawn_blocking(move || {
        let Some(auth) = layer.authenticator() else {
            return Ok(ScopeVerdict::NoAuth);
        };
        let store = layer.store_blocking().map_err(|_| ())?;
        let now = now_ms();
        let Some(who) = auth.authenticate(&store, &creds, now).map_err(|_| ())? else {
            return Ok(ScopeVerdict::NoAuth);
        };
        let denied = server_auth::identity::service_denied(&who, &request_path, &request_method);
        if denied {
            return Ok(ScopeVerdict::Denied);
        }
        let cred_scope = match &who.credential {
            server_auth::Credential::Device {
                grant_id,
                client_name,
                ..
            } if server_auth::service::parse_client_name(client_name).is_some() => {
                crate::egress::CredentialScope::ServiceToken {
                    token_id: grant_id.clone(),
                }
            }
            _ => crate::egress::CredentialScope::Unbound,
        };
        let tainted = bridge.is_request_tainted_blocking(
            data_dir.as_deref(),
            &who.user.id,
            &cred_scope,
            &lineage,
        );
        if tainted {
            Ok(ScopeVerdict::Tainted(who.user.id, cred_scope))
        } else {
            Ok(ScopeVerdict::Allowed)
        }
    })
    .await
    .map_err(|_| ())
    .and_then(|r| r);
    match verdict {
        Err(()) => Some(reply::json(
            StatusCode::INTERNAL_SERVER_ERROR,
            &serde_json::json!({"error": "auth_store_unavailable"}),
            true,
        )),
        Ok(ScopeVerdict::Denied) => Some(forbidden()),
        Ok(ScopeVerdict::Tainted(uid, cred)) => {
            let lin = crate::egress::current_context()
                .map(|c| c.lineage())
                .unwrap_or(crate::hermes_diary_bridge::LineageHeader::Absent);
            crate::hermes_diary_bridge::record_refusal_audit(
                app,
                &uid,
                &cred,
                &lin,
                "service_scope_check",
            );
            Some(crate::hermes_diary_bridge::diary_tainted_refused_response())
        }
        // A live token that holds the agent scope, with no agents feed to serve the run: Node has no such
        // route, so say so plainly instead of the 404 or 401 a relay would bring back.
        Ok(ScopeVerdict::Allowed) if agent_run && !app.config.agents_feed => Some(reply::json(
            StatusCode::NOT_IMPLEMENTED,
            &serde_json::json!({"error": "agent runs are not enabled on this server"}),
            true,
        )),
        Ok(_) => None,
    }
}

fn is_agent_run(method: &str, path: &str) -> bool {
    method == "POST" && path == "/api/agents/runs"
}

/// What [`service_scope_pre`] decided from the request alone.
pub enum Pre {
    Pass,
    Deny,
    Check(Creds, String, String),
}

pub fn service_scope_pre(req: &axum::http::Request<Body>) -> Pre {
    let creds = Creds::from_headers(
        req.method().as_str(),
        req.headers()
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_bytes())),
    );
    if server_auth::request::service_bearer_token(&creds).is_none() {
        return Pre::Pass;
    }
    let raw = req.uri().path();
    if GATEWAY_PREFIXES.iter().any(|p| raw.starts_with(p)) {
        return Pre::Pass;
    }
    let same = whatwg_pathname_of(req.uri()).as_deref() == Some(raw);
    if !(same && server_auth::service::route_scope(req.method().as_str(), raw).is_some()) {
        return Pre::Deny;
    }
    Pre::Check(creds, raw.to_string(), req.method().to_string())
}

/// A request Node's gate lets through, with who it is.
#[derive(Debug, Clone)]
pub struct ValidatedIdentity(pub Identity);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    Refused(Refusal),
    /// The store or the auth configuration is not usable: 503, never signed in.
    Unavailable,
    /// The path is not the one WHATWG URL parsing gives (http.cjs badRequestUrl): 400.
    BadUrl,
}

/// 403 `{"error":"forbidden"}`: what a service token gets for anything but its three operations.
pub fn forbidden() -> Response<Body> {
    reply::json(
        StatusCode::FORBIDDEN,
        &serde_json::json!({"error": "forbidden"}),
        true,
    )
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response<Body> {
        match self {
            // http.cjs unauthorized().
            Rejection::Refused(Refusal::Unauthorized) => {
                let mut res = reply::json(StatusCode::UNAUTHORIZED, &serde_json::json!({"error": "unauthorized"}), true);
                res.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    HeaderValue::from_static("Bearer realm=\"cowork\""),
                );
                res
            }
            Rejection::Refused(Refusal::Csrf) => {
                reply::json(StatusCode::FORBIDDEN, &serde_json::json!({"error": "invalid CSRF token"}), true)
            }
            // Node's key order: error, then code.
            Rejection::Refused(Refusal::BrowserOnly) => reply::json_text(
                StatusCode::FORBIDDEN,
                r#"{"error":"This needs a signed-in browser session.","code":"browser_session_required"}"#.to_string(),
                true,
            ),
            // A service token outside its three operations: one body for every denied route.
            Rejection::Refused(Refusal::ServiceScope) => forbidden(),
            Rejection::BadUrl => {
                reply::json(StatusCode::BAD_REQUEST, &serde_json::json!({"error": "invalid URL"}), true)
            }
            Rejection::Unavailable => reply::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Sign-in is unavailable right now. Try again shortly.",
                true,
            ),
        }
    }
}

impl FromRequestParts<Arc<App>> for ValidatedIdentity {
    type Rejection = Rejection;

    async fn from_request_parts(
        parts: &mut Parts,
        app: &Arc<App>,
    ) -> Result<Self, Self::Rejection> {
        // Node gates on `new URL(req.url, base).pathname`; a path that WHATWG parsing changes
        // ("..", "%2e", "\\") would be gated here on a different path than Node's, so it is refused
        // before the gate, like Node's badRequestUrl (review F2).
        let path = parts.uri.path().to_string();
        if whatwg_pathname(parts).as_deref() != Some(path.as_str()) {
            return Err(Rejection::BadUrl);
        }
        let creds = creds_of(parts);
        let layer = Arc::clone(&app.identity);
        let now = now_ms();
        tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &path, now))
            .await
            .map_err(|_| Rejection::Unavailable)?
            .map(ValidatedIdentity)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod api_origin_policy_tests {
    use super::*;

    fn mk_creds(method: &str, headers: &[(&str, &str)]) -> Creds {
        Creds::from_headers(
            method,
            headers.iter().map(|(k, v)| (*k, v.as_bytes())),
        )
    }

    #[test]
    fn exception_lists_are_pinned() {
        assert_eq!(
            SIGN_IN_RETURNS,
            &[
                "/api/mcp-oauth/callback",
                "/api/providers/{kind}/auth/callback",
            ]
        );
        assert_eq!(
            API_ROUTE_EXCEPTIONS,
            &[
                ("GET", "/api/ready", ApiReadPolicy::AllowWithout),
                ("POST", "/api/flows/hooks/{id}", ApiReadPolicy::AllowWithout),
                (
                    "*",
                    "/api/internal/hermes-diary/v1{*?}",
                    ApiReadPolicy::AllowWithout,
                ),
                (
                    "GET",
                    "/api/projects/{id}/documents/original",
                    ApiReadPolicy::LinkDownload,
                ),
                (
                    "GET",
                    "/api/projects/{id}/uploads/original",
                    ApiReadPolicy::LinkDownload,
                ),
                (
                    "GET",
                    "/api/projects/{id}/{*}/original",
                    ApiReadPolicy::LinkDownload,
                ),
                (
                    "GET",
                    "/api/projects/{id}/assets/{assetId}",
                    ApiReadPolicy::LinkDownload,
                ),
            ]
        );
        // Planned routes must not be listed before they exist.
        assert!(!SIGN_IN_RETURNS.contains(&"/api/mail/google/back"));
    }

    #[test]
    fn every_routes_toml_api_entry_is_classified_and_new_routes_default_to_own_page_only() {
        const CLASSIFIED: &[&str] = &[
            "/api/account/instructions",
            "/api/account/memory",
            "/api/account/preferences",
            "/api/account/retention",
            "/api/admin/decision-settings",
            "/api/admin/decision-settings/test",
            "/api/admin/default-roles",
            "/api/admin/quota-hub",
            "/api/mods/describe",
            "/api/brain/status",
            "/api/brain/activity",
            "/api/brain/views",
            "/api/brain/views/change",
            "/api/brain/pages{*?}",
            "/api/brain/harness/now",
            "/api/brain/harness/feed",
            "/api/brain/harness/mind",
            "/api/brain/harness/memories",
            "/api/brain/harness/who",
            "/api/brain/harness/tick",
            "/api/code/policy",
            "/api/code/harnesses",
            "/api/code/egress",
            "/api/engine/devices",
            "/api/engine/brain-mode",
            "/api/admin/features",
            "/api/admin/features/{name}",
            "/api/admin/invitations",
            "/api/admin/mcp-directory",
            "/api/admin/mcp-directory/custom",
            "/api/admin/mcp-directory/custom/preview",
            "/api/admin/mcp-directory/{*}",
            "/api/admin/mcp-directory/{*}/keys",
            "/api/admin/mcp-directory/{id}/oauth-client",
            "/api/admin/offsite-backup",
            "/api/admin/offsite-backup/copy",
            "/api/admin/offsite-backup/google/connect",
            "/api/admin/offsite-backup/google/disconnect",
            "/api/admin/offsite-backup/new-store",
            "/api/admin/offsite-backup/recovery-key",
            "/api/admin/offsite-backup/run",
            "/api/admin/offsite-backup/verify",
            "/api/admin/users",
            "/api/admin/users/{id}",
            "/api/admin/users/{id}/disabled",
            "/api/admin/users/{id}/recovery",
            "/api/admin/web-address",
            "/api/admin/web-address/remove",
            "/api/admin/service-tokens",
            "/api/admin/service-tokens/{id}",
            "/api/instance",
            "/api/auth/device/approve",
            "/api/auth/device/code",
            "/api/auth/device/token",
            "/api/auth/device/lookup",
            "/api/auth/devices",
            "/api/auth/devices/{id}",
            "/api/auth/invitations/accept",
            "/api/auth/login/passkey/options",
            "/api/auth/login/passkey/verify",
            "/api/auth/login/mfa",
            "/api/auth/login/password",
            "/api/auth/logout",
            "/api/auth/mfa",
            "/api/auth/mfa/confirm",
            "/api/auth/mfa/disable",
            "/api/auth/mfa/enroll",
            "/api/auth/passkeys/register/options",
            "/api/auth/passkeys/register/verify",
            "/api/auth/passkeys/{id}",
            "/api/auth/recovery/complete",
            "/api/auth/session",
            "/api/auth/sessions/{id}",
            "/api/auto-roles",
            "/api/specialists",
            "/api/specialists/{id}",
            "/api/specialists/{id}/events",
            "/api/specialists/{id}/runs",
            "/api/specialists/{id}/runs/{runId}",
            "/api/specialists/{id}/runs/{runId}/events",
            "/api/specialists/{id}/runs/{runId}/cancel",
            "/api/specialists/{id}/runs/{runId}/interrupt",
            "/api/spaces",
            "/api/spaces/{id}",
            "/api/spaces/{id}/pages",
            "/api/spaces/{id}/pages/{pageId}",
            "/api/chat",
            "/api/chat-framing/preferences",
            "/api/memory/settings",
            "/api/chat-framing/suggest",
            "/api/admin/framing-settings",
            "/api/chat-vault-mirror/preferences",
            "/api/chats/{chatId}/context",
            "/api/chats/{chatId}/context-window",
            "/api/chats/{chatId}/history",
            "/api/chats/{chatId}/move",
            "/api/chats/search",
            "/api/chats/{chatId}/export",
            "/api/code/active",
            "/api/code/tasks",
            "/api/connectors",
            "/api/connectors/gdrive/backup-copy",
            "/api/connectors/gdrive/connect",
            "/api/connectors/gdrive/disconnect",
            "/api/connectors/gdrive/policy",
            "/api/connectors/nextcloud/policy",
            "/api/diary",
            "/api/diary-connector",
            "/api/diary/context",
            "/api/diary/exchanges",
            "/api/diary/tag-suggestions",
            "/api/diary/on-this-day",
            "/api/diary/local-exchange",
            "/api/diary/source",
            "/api/diary/storage-import",
            "/api/diary/storage-status",
            "/api/diary/today",
            "/api/diary/workspace-export",
            "/api/diary/workspace-import",
            "/api/embedding",
            "/api/export/conversations",
            "/api/features",
            "/api/freechats",
            "/api/freechats/{chatId}",
            "/api/health",
            "/api/import/conversations",
            "/api/integrations/storage",
            "/api/integrations/storage/file",
            "/api/integrations/storage/files{*?}",
            "/api/integrations/storage/former-folder",
            "/api/integrations/storage/folder",
            "/api/integrations/storage/nextcloud/cancel",
            "/api/integrations/storage/nextcloud/poll",
            "/api/integrations/storage/nextcloud/start",
            "/api/integrations/storage/space",
            "/api/integrations/storage/test",
            "/api/mcp-keys/servers",
            "/api/mcp-keys/{*}",
            "/api/mcp-oauth/callback",
            "/api/mcp-oauth/servers",
            "/api/mcp-oauth/{id}",
            "/api/mcp-oauth/{id}/connect",
            "/api/model-manager",
            "/api/model-manager/models",
            "/api/models/assignments",
            "/api/models/autotune",
            "/api/models/autotune/cancel",
            "/api/models/autotune/clear",
            "/api/models/autotune/resume",
            "/api/models/autotune/settings",
            "/api/models/autotune/untuned",
            "/api/models/calibration",
            "/api/models/calibration/cancel",
            "/api/models/capabilities",
            "/api/models/delete",
            "/api/models/downloads",
            "/api/models/helpers",
            "/api/model-library",
            "/api/inference/queue",
            "/api/agent/status",
            "/api/models/estimate",
            "/api/models/evidence",
            "/api/models/evidence/import",
            "/api/models/evidence/recheck",
            "/api/models/hardware",
            "/api/models/inference-budget",
            "/api/models/idle-unload",
            "/api/models/installed",
            "/api/models/load",
            "/api/models/unload",
            "/api/models/machines",
            "/api/models/autotune/queue",
            "/api/models/autotune/queue/{id}/start",
            "/api/models/autotune/restore",
            "/api/models/autotune/snapshots",
            "/api/models/plan",
            "/api/models/preset",
            "/api/models/preset/suggest",
            "/api/models/prune-missing",
            "/api/models/reranker",
            "/api/models/presets/reload",
            "/api/models/{*}",
            "/api/plugins/directory",
            "/api/profile",
            "/api/profile/app-passwords",
            "/api/profile/app-passwords/{*}",
            "/api/profile/appearance",
            "/api/profile/diary-connectors",
            "/api/profile/diary-connectors/{*}",
            "/api/profile/features",
            "/api/profile/onboarding",
            "/api/profile/sharing",
            "/api/projects",
            "/api/projects/{projectId}",
            "/api/projects/{id}/assets",
            "/api/projects/{id}/assets/{assetId}",
            "/api/projects/{projectId}/browser",
            "/api/projects/{projectId}/browser/{task}",
            "/api/projects/{projectId}/chats",
            "/api/projects/{projectId}/chats/{chatId}",
            "/api/projects/{projectId}/code",
            "/api/projects/{projectId}/code/{task}",
            "/api/projects/{projectId}/code/{task}/changes",
            "/api/projects/{projectId}/code/{task}/approve",
            "/api/projects/{projectId}/code/{task}/cancel",
            "/api/projects/{projectId}/config",
            "/api/projects/{id}/documents/original",
            "/api/projects/{id}/documents/pages",
            "/api/projects/{id}/documents",
            "/api/projects/{id}/files",
            "/api/projects/{id}/folder-import/plan",
            "/api/projects/{projectId}/instruction-skills",
            "/api/projects/{projectId}/instruction-skills/manifests",
            "/api/projects/{projectId}/instruction-skills/manifests/{skillId}/content",
            "/api/projects/{projectId}/research",
            "/api/projects/{projectId}/research/plan",
            "/api/projects/{projectId}/research/{job}",
            "/api/projects/{projectId}/research/{job}/cancel",
            "/api/projects/{projectId}/research/{job}/save",
            "/api/projects/{project}/skills/install",
            "/api/projects/{id}/sources/sync",
            "/api/projects/{id}/source-jobs/{jobId}",
            "/api/projects/{id}/sources/text",
            "/api/projects/{id}/upload",
            "/api/projects/{id}/{*}/original",
            "/api/providers",
            "/api/providers/chatgpt",
            "/api/providers/chatgpt/device",
            "/api/providers/chatgpt/device/cancel",
            "/api/providers/chatgpt/device/poll",
            "/api/providers/chatgpt/models",
            "/api/providers/test",
            "/api/providers/drivers",
            "/api/providers/status",
            "/api/providers/discover",
            "/api/providers/slots",
            "/api/providers/slots/{slot}",
            "/api/providers/slots/status",
            "/api/providers/{id}",
            "/api/providers/{kind}/auth/start",
            "/api/providers/{kind}/auth/poll",
            "/api/providers/{kind}/auth/cancel",
            "/api/providers/{kind}/auth/callback",
            "/api/providers/{providerId}/models{*?}",
            "/api/providers/{id}/models/{modelId}",
            "/api/ai/machines",
            "/api/ready",
            "/api/reasoning-settings",
            "/api/routing-default",
            "/api/routing-mode",
            "/api/routing-mode/allowed",
            "/api/sampling-settings",
            "/api/setup/complete",
            "/api/setup/status",
            "/api/stats",
            "/api/tool-approvals",
            "/api/tool-approvals/{approvalId}",
            "/api/toolboxes",
            "/api/toolboxes/permitted",
            "/api/usage",
            "/api/usage/aggregate",
            "/api/workspace",
            "/api/workspace/search",
            "/api/agents/feed",
            "/api/agents/feed/{id}/read",
            "/api/agents/feed/{id}/dismiss",
            "/api/agents/summary",
            "/api/agents/runs",
            "/api/agents/runs/{id}",
            "/api/agents/runs/{id}/cancel",
            "/api/agents/runs/{id}/archive",
            "/api/agents/settings",
            "/api/agents/stop",
            "/api/agents/audit",
            "/api/admin/agents",
            "/api/admin/agents/stop",
            "/api/diary/files",
            "/api/diary/file",
            "/api/diary/workspace-trash",
            "/api/diary/history",
            "/api/diary/external-sources",
            "/api/diary/external-sources/import",
            "/api/diary/entries/edit",
            "/api/flows",
            "/api/flows/draft",
            "/api/flows/dry-run",
            "/api/flows/review",
            "/api/flows/runs",
            "/api/flows/runs/{runId}",
            "/api/flows/runs/{runId}/cancel",
            "/api/flows/{id}",
            "/api/flows/{id}/enabled",
            "/api/flows/{id}/run",
            "/api/flows/{id}/schedule",
            "/api/flows/{id}/hook",
            "/api/flows/hooks/{id}",
            "/api/constitution",
            "/api/admin/constitution",
            "/api/admin/constitution/history",
            "/api/admin/constitution/versions/{seq}",
            "/api/admin/constitution/rollback",
        ];
        let toml_text = include_str!("../../../contracts/http/routes.toml");
        let mut in_route = false;
        let mut found = 0usize;
        let mut missing = Vec::new();
        for raw in toml_text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line == "[[route]]" {
                in_route = true;
                continue;
            }
            if line.starts_with('[') {
                in_route = false;
                continue;
            }
            if in_route {
                if let Some(p) = line
                    .strip_prefix("path = \"")
                    .and_then(|rest| rest.strip_suffix('"'))
                {
                    if p.starts_with("/api") {
                        found += 1;
                        if !CLASSIFIED.contains(&p) {
                            missing.push(p.to_owned());
                        }
                    }
                }
            }
        }
        assert!(found >= 298, "expected all routes.toml /api entries, saw {found}");
        assert!(
            missing.is_empty(),
            "new /api route(s) missing origin-policy classification: {missing:?}"
        );
        // Any future unlisted route defaults to OwnPageOnly and refuses same-site/cross-site in A
        // (and also refuses none in Release B).
        assert_eq!(
            api_read_policy("GET", "/api/future-unlisted-route"),
            ApiReadPolicy::OwnPageOnly
        );
        for site in ["same-site", "cross-site"] {
            let c = mk_creds(
                "GET",
                &[
                    ("sec-fetch-site", site),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(
                !api_origin_allowed(&c, "GET", ApiReadPolicy::OwnPageOnly, true, true, true),
                "{site} must be refused in A"
            );
            assert!(
                !api_origin_allowed(&c, "GET", ApiReadPolicy::OwnPageOnly, true, true, false),
                "{site} must be refused in B"
            );
        }
        let none_get = mk_creds(
            "GET",
            &[
                ("sec-fetch-site", "none"),
                ("cookie", "__Host-noevia_session=s"),
            ],
        );
        assert!(api_origin_allowed(&none_get, "GET", ApiReadPolicy::OwnPageOnly, true, true, true));
        assert!(!api_origin_allowed(&none_get, "GET", ApiReadPolicy::OwnPageOnly, true, true, false));
    }

    #[test]
    fn sensitive_reads_refuse_same_site_cross_site_and_none() {
        for path in [
            "/api/novie-tab/status",
            "/api/novie-screen/live",
            "/api/novie-screen/hand",
            "/api/diary/today",
            "/api/auth/session",
            "/api/account/preferences",
            "/api/profile",
            "/api/auth/passkeys/p1",
            "/api/auth/devices",
            "/api/auth/sessions/s1",
            "/api/admin/service-tokens",
            "/api/providers",
            "/api/cli-providers/claude/status",
            "/api/admin/offsite-backup/recovery-key",
        ] {
            let pol = api_read_policy("GET", path);
            assert_eq!(pol, ApiReadPolicy::OwnPageOnly, "{path}");
            for site in ["same-site", "cross-site", "same-origin, cross-site", ""] {
                let c = mk_creds(
                    "GET",
                    &[
                        ("sec-fetch-site", site),
                        ("cookie", "__Host-noevia_session=s"),
                    ],
                );
                assert!(!api_origin_allowed(&c, "GET", pol, true, true, true), "{path} {site}");
            }
            // Sec-Fetch-Site: none on GET stays allowed in Release A, refused in Release B.
            // On POST it is refused even in Release A.
            let none_get = mk_creds(
                "GET",
                &[
                    ("sec-fetch-site", "none"),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(api_origin_allowed(&none_get, "GET", pol, true, true, true), "{path} none GET A");
            assert!(!api_origin_allowed(&none_get, "GET", pol, true, true, false), "{path} none GET B");
            let none_post = mk_creds(
                "POST",
                &[
                    ("sec-fetch-site", "none"),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(!api_origin_allowed(&none_post, "POST", pol, true, true, true), "{path} none POST A");
            // Origin: null is refused on non-callback routes even for GET navigate/document.
            let null_origin = mk_creds(
                "GET",
                &[
                    ("origin", "null"),
                    ("sec-fetch-site", "cross-site"),
                    ("sec-fetch-mode", "navigate"),
                    ("sec-fetch-dest", "document"),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(!api_origin_allowed(&null_origin, "GET", pol, false, true, true), "{path} null origin");
            // Same-origin passes.
            let ok = mk_creds(
                "GET",
                &[
                    ("sec-fetch-site", "same-origin"),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(api_origin_allowed(&ok, "GET", pol, true, true, true), "{path}");
            // Wrong Origin with same-origin Sec-Fetch-Site is refused.
            let bad_origin = mk_creds(
                "GET",
                &[
                    ("sec-fetch-site", "same-origin"),
                    ("origin", "https://other.example"),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(!api_origin_allowed(&bad_origin, "GET", pol, false, true, true), "{path}");
            // Missing Sec-Fetch-Site and Origin with session cookie: allowed in Release A (plain HTTP
            // and legacy clients), refused in Release B (NOEVIA_OLD_COOKIE_NAMES=0).
            let no_hdrs = mk_creds("GET", &[("cookie", "__Host-noevia_session=s")]);
            assert!(api_origin_allowed(&no_hdrs, "GET", pol, true, true, true), "{path} release A");
            assert!(!api_origin_allowed(&no_hdrs, "GET", pol, true, true, false), "{path} release B");
            // Release check: exact configured Origin without Sec-Fetch-Site passes in both A and B.
            let release_check = mk_creds(
                "GET",
                &[
                    ("origin", "https://noevia.example"),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(api_origin_allowed(&release_check, "GET", pol, true, true, true), "{path}");
            assert!(api_origin_allowed(&release_check, "GET", pol, true, true, false), "{path}");
        }
    }

    #[test]
    fn sign_in_returns_allow_only_top_level_get_navigation() {
        for path in [
            "/api/mcp-oauth/callback",
            "/api/providers/openrouter/auth/callback",
        ] {
            let pol = api_read_policy("GET", path);
            assert_eq!(pol, ApiReadPolicy::SignInReturn, "{path}");
            // Top-level browser return from external sign-in page passes.
            let nav = mk_creds(
                "GET",
                &[
                    ("sec-fetch-site", "cross-site"),
                    ("sec-fetch-mode", "navigate"),
                    ("sec-fetch-dest", "document"),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(api_origin_allowed(&nav, "GET", pol, true, true, true), "{path} nav");
            // Top-level browser return with Origin: null (form POST redirect) also passes.
            let nav_null = mk_creds(
                "GET",
                &[
                    ("origin", "null"),
                    ("sec-fetch-site", "cross-site"),
                    ("sec-fetch-mode", "navigate"),
                    ("sec-fetch-dest", "document"),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(api_origin_allowed(&nav_null, "GET", pol, false, true, true), "{path} nav null origin");
            // Embedded image with Origin: null is still refused.
            let img_null = mk_creds(
                "GET",
                &[
                    ("origin", "null"),
                    ("sec-fetch-site", "cross-site"),
                    ("sec-fetch-mode", "no-cors"),
                    ("sec-fetch-dest", "image"),
                    ("cookie", "__Host-noevia_session=s"),
                ],
            );
            assert!(!api_origin_allowed(&img_null, "GET", pol, false, true, true), "{path} img null origin");
            // Embedded image, frame, fetch, or non-GET method are all refused.
            for (method, mode, dest) in [
                ("GET", "no-cors", "image"),
                ("GET", "navigate", "iframe"),
                ("GET", "cors", "empty"),
                ("GET", "no-cors", "empty"),
                ("GET", "navigate", "embed"),
                ("POST", "navigate", "document"),
            ] {
                let c = mk_creds(
                    method,
                    &[
                        ("sec-fetch-site", "cross-site"),
                        ("sec-fetch-mode", mode),
                        ("sec-fetch-dest", dest),
                        ("cookie", "__Host-noevia_session=s"),
                    ],
                );
                let p = api_read_policy(method, path);
                assert!(
                    !api_origin_allowed(&c, method, p, true, true, true),
                    "{path} {method} {mode}/{dest} must be refused"
                );
            }
        }
        // Planned route is not exempted yet.
        assert_eq!(
            api_read_policy("GET", "/api/mail/google/back"),
            ApiReadPolicy::OwnPageOnly
        );
    }

    #[test]
    fn link_downloads_allow_none_but_refuse_same_site_and_cross_site() {
        for path in [
            "/api/projects/p1/documents/original",
            "/api/projects/p1/uploads/original",
            "/api/projects/p1/other/original",
            "/api/projects/p1/assets/a1",
        ] {
            let pol = api_read_policy("GET", path);
            assert_eq!(pol, ApiReadPolicy::LinkDownload, "{path}");
            for ok_site in ["same-origin", "none"] {
                let c = mk_creds(
                    "GET",
                    &[
                        ("sec-fetch-site", ok_site),
                        ("cookie", "__Host-noevia_session=s"),
                    ],
                );
                assert!(api_origin_allowed(&c, "GET", pol, true, true, true), "{path} {ok_site}");
            }
            for bad_site in ["same-site", "cross-site"] {
                let c = mk_creds(
                    "GET",
                    &[
                        ("sec-fetch-site", bad_site),
                        ("cookie", "__Host-noevia_session=s"),
                    ],
                );
                assert!(!api_origin_allowed(&c, "GET", pol, true, true, true), "{path} {bad_site}");
            }
        }
    }

    #[test]
    fn no_fetch_site_without_cookie_is_not_anonymous_on_protected_routes() {
        let dir = tempfile::tempdir().unwrap();
        let db = server_store::rusqlite::Connection::open(server_store::db_path(dir.path())).unwrap();
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))
        .unwrap();
        db.execute(
            "INSERT INTO settings(key,value) VALUES('public_origin','https://noevia.example')",
            [],
        )
        .unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(
            server_auth::AuthConfig::from_lookup(|k| match k {
                "PUBLIC_ORIGIN" => Some("https://noevia.example".into()),
                _ => None,
            })
            .unwrap(),
        );
        // Passes the origin check only because there is no session cookie...
        let anon = mk_creds("GET", &[]);
        assert!(api_origin_allowed(&anon, "GET", ApiReadPolicy::OwnPageOnly, true, true, false));
        // ...but the auth gate still refuses it with Unauthorized (not anonymous).
        assert_eq!(
            auth.gate(&store, &anon, "/api/account/preferences", now_ms())
                .unwrap()
                .err(),
            Some(Refusal::Unauthorized)
        );
        // Invalid bearer without cookie is also Unauthorized.
        let bad_bearer = mk_creds("GET", &[("authorization", "Bearer nva_invalid")]);
        assert!(api_origin_allowed(&bad_bearer, "GET", ApiReadPolicy::OwnPageOnly, true, true, false));
        assert_eq!(
            auth.gate(&store, &bad_bearer, "/api/account/preferences", now_ms())
                .unwrap()
                .err(),
            Some(Refusal::Unauthorized)
        );
    }
}
