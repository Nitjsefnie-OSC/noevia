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
        if let Err(e) = &self.auth {
            return Status::Refused(e.clone());
        }
        match self.store() {
            Ok(_) => Status::Ready,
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
