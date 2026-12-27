//! core device-auth.cjs `createRequestAuth` over auth.cjs `authenticate` / `csrfValid` /
//! `originValid` and device-auth.cjs `authenticate` / `browserOnly`, read-only.
//!
//! Verdicts are Node's. What Node also does on each request (a valid session's `last_seen_at`
//! moved to now, a rejected session row deleted, a device grant's `last_used_at` touched) is not
//! done here: this reads only. Since M3 (permanent since #1071) the front does it first, through
//! [`crate::upkeep`].

use crate::config::AuthConfig;
use crate::js;
use crate::request::{self, Creds};
use server_store::rusqlite::types::Value;
use server_store::{Reader, Store, StoreError};

/// auth.cjs `IDLE_MS`.
pub const IDLE_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Member,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Member => "member",
        }
    }
    pub(crate) fn parse(v: &Value) -> Option<Role> {
        match js::text(v)? {
            "admin" => Some(Role::Admin),
            "member" => Some(Role::Member),
            _ => None,
        }
    }
}

/// auth.cjs `publicUser(row)`. `role` is the effective role (`member` for a device token).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicUser {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub disabled: bool,
    pub diary_enabled: bool,
    pub onboarded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential {
    /// A `cowork_session` cookie. `csrf_hash` is the row's, for [`csrf_valid`];
    /// `credential_epoch` is the account's `users.credential_epoch` read with the session
    /// (Node's `authn.session.credential_epoch`; `None` when not an integer).
    Session {
        id_hash: String,
        csrf_hash: String,
        credential_epoch: Option<i64>,
    },
    /// UI_AUTH_TOKEN with LEGACY_AUTH_COMPAT: acts as the oldest enabled admin.
    Legacy,
    /// A native-client access token (`nva_…`).
    Device {
        grant_id: String,
        client_name: String,
        expires_at: i64,
    },
}

/// A validated identity: Node's `authn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub user: PublicUser,
    /// The account's own role (`authn.accountRole`, set for device tokens only; equals
    /// `user.role` otherwise).
    pub account_role: Role,
    pub credential: Credential,
}

/// A device grant whose `client_name` starts with this is a service grant: the n8n node's dedicated,
/// scoped credential (see [`service_allows`]). The restriction only narrows what a token can do, so it does
/// not matter that a device-flow client could pick such a name.
pub const SERVICE_CLIENT_PREFIX: &str = "service:";

impl Identity {
    pub fn is_device(&self) -> bool {
        matches!(self.credential, Credential::Device { .. })
    }

    /// A service grant (`client_name` starting `service:`): it may only do what its scopes allow
    /// ([`crate::service`]).
    pub fn is_service(&self) -> bool {
        matches!(&self.credential, Credential::Device { client_name, .. }
            if client_name.starts_with(SERVICE_CLIENT_PREFIX))
    }

    /// The scopes of a service grant (empty when its name is malformed); `None` for any other credential.
    pub fn service_scopes(&self) -> Option<Vec<crate::service::Scope>> {
        match &self.credential {
            Credential::Device { client_name, .. } => {
                crate::service::parse_client_name(client_name).map(|n| n.scopes)
            }
            _ => None,
        }
    }
}

fn get(row: &server_store::rusqlite::Row<'_>, name: &str) -> server_store::rusqlite::Result<Value> {
    row.get::<_, Value>(name)
}

struct UserRow {
    id: Value,
    username: Value,
    display_name: Value,
    role: Value,
    disabled_at: Value,
}

const USER_COLS: &str = "u.id AS id, u.username AS username, u.display_name AS display_name, u.role AS role, u.disabled_at AS disabled_at";

fn user_row(row: &server_store::rusqlite::Row<'_>) -> server_store::rusqlite::Result<UserRow> {
    Ok(UserRow {
        id: get(row, "id")?,
        username: get(row, "username")?,
        display_name: get(row, "display_name")?,
        role: get(row, "role")?,
        disabled_at: get(row, "disabled_at")?,
    })
}

/// `publicUser(row)`; `None` (refused) for a row Node could not have written.
fn public_user(r: &Reader<'_>, u: &UserRow) -> Result<Option<PublicUser>, StoreError> {
    let (Some(id), Some(username), Some(display_name), Some(role)) = (
        js::text(&u.id),
        js::text(&u.username),
        js::text(&u.display_name),
        Role::parse(&u.role),
    ) else {
        return Ok(None);
    };
    let feature = r.row(
        "SELECT diary_enabled, onboarded FROM user_features WHERE user_id=?1",
        [id],
        |row| Ok((row.get::<_, Value>(0)?, row.get::<_, Value>(1)?)),
    )?;
    let (diary_enabled, onboarded) = match feature {
        // `!!feature?.diary_enabled`, `!!(feature?.onboarded ?? 1)`.
        Some((d, o)) => (js::truthy(&d), matches!(o, Value::Null) || js::truthy(&o)),
        None => (false, true),
    };
    Ok(Some(PublicUser {
        id: id.to_string(),
        username: username.to_string(),
        display_name: display_name.to_string(),
        role,
        disabled: js::truthy(&u.disabled_at),
        diary_enabled,
        onboarded,
    }))
}

/// `a > b` in JS for the numbers [`js::number`] accepts; false otherwise.
fn gt(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| a > b)
}

/// The request gate's credential check, Node's `requestAuth.authenticate(req)`.
pub struct Authenticator {
    config: AuthConfig,
}

impl Authenticator {
    pub fn new(config: AuthConfig) -> Self {
        Authenticator { config }
    }

    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    /// `features.enabled('nativeClientAuth')`, read from the settings Node keeps.
    pub fn native_client_auth(&self, r: &Reader<'_>) -> Result<bool, StoreError> {
        let stored = setting(
            r,
            server_features::spec(server_features::Feature::NativeClientAuth).setting,
        )?;
        Ok(self.config.native_client_auth(stored.as_deref()))
    }

    /// `Ok(None)` is Node's `null` (401 on a non-public /api/ route). A store error fails closed:
    /// callers answer 503, never "signed in".
    pub fn authenticate(
        &self,
        store: &Store,
        creds: &Creds,
        now_ms: i64,
    ) -> Result<Option<Identity>, StoreError> {
        store.read(|r| self.authenticate_in(r, creds, now_ms))
    }

    pub fn authenticate_in(
        &self,
        r: &Reader<'_>,
        creds: &Creds,
        now_ms: i64,
    ) -> Result<Option<Identity>, StoreError> {
        // A service token (`nvs_…`) is honoured by its own check, whatever the nativeClientAuth switch
        // says: its grant row exists and is unexpired. It never falls through to the session or legacy
        // paths (fail closed), and a cookie beside it is ambiguous, so refused like a device token's.
        if let Some(raw) = request::service_bearer_token(creds) {
            if request::has_session_cookie_with(creds, self.config.old_cookie_names) {
                return Ok(None);
            }
            return Ok(device(r, raw, now_ms)?.filter(Identity::is_service));
        }
        let bearer = request::bearer_token(creds);
        if !bearer.is_empty() && self.native_client_auth(r)? {
            if request::has_session_cookie_with(creds, self.config.old_cookie_names) {
                return Ok(None);
            }
            return device(r, bearer, now_ms);
        }
        self.session_or_legacy(r, creds, now_ms)
    }

    /// auth.cjs `authenticate`, reading `__Host-noevia_session` first and never consulting
    /// `cowork_session` when the new name is present. Duplicate names are refused.
    fn session_or_legacy(
        &self,
        r: &Reader<'_>,
        creds: &Creds,
        now_ms: i64,
    ) -> Result<Option<Identity>, StoreError> {
        let now = now_ms as f64;
        match creds.session_cookie(self.config.old_cookie_names) {
            request::AuthCookie::Duplicate => return Ok(None),
            request::AuthCookie::Value { value: raw, .. } if !raw.is_empty() => {
                let sql = format!(
                    "SELECT s.id_hash AS id_hash, s.csrf_hash AS csrf_hash, s.expires_at AS expires_at, s.last_seen_at AS last_seen_at, u.credential_epoch AS credential_epoch, {USER_COLS}
                     FROM sessions s JOIN users u ON u.id=s.user_id WHERE s.id_hash=?1"
                );
                let found = r.row(&sql, [js::digest(&raw)], |row| {
                    Ok((
                        user_row(row)?,
                        get(row, "id_hash")?,
                        get(row, "csrf_hash")?,
                        get(row, "expires_at")?,
                        get(row, "last_seen_at")?,
                        get(row, "credential_epoch")?,
                    ))
                })?;
                if let Some((u, id_hash, csrf_hash, expires_at, last_seen_at, epoch)) = found {
                    let live = !js::truthy(&u.disabled_at)
                        && gt(js::number(&expires_at), now)
                        && gt(js::number(&last_seen_at).map(|l| l + IDLE_MS), now);
                    if live {
                        if let (Some(user), Some(id_hash), Some(csrf_hash)) = (
                            public_user(r, &u)?,
                            js::text(&id_hash),
                            js::text(&csrf_hash),
                        ) {
                            return Ok(Some(Identity {
                                account_role: user.role,
                                user,
                                credential: Credential::Session {
                                    id_hash: id_hash.to_string(),
                                    csrf_hash: csrf_hash.to_string(),
                                    credential_epoch: match epoch {
                                        Value::Integer(i) => Some(i),
                                        _ => None,
                                    },
                                },
                            }));
                        }
                    }
                }
                // Node deletes the row here; read-only, it stays (it is refused again next time).
            }
            request::AuthCookie::Value { .. } | request::AuthCookie::Absent => {}
        }
        let cfg = &self.config;
        if cfg.legacy_compat && !cfg.legacy_token.is_empty() && user_count(r)? > 0 {
            // timingSafeEqual after a length check in Node; here the digests are compared in
            // constant time, so neither the length nor the first difference leaks.
            if js::ct_eq(request::legacy_supplied(creds), &cfg.legacy_token) {
                let sql = format!(
                    "SELECT {USER_COLS} FROM users u WHERE u.role='admin' AND u.disabled_at IS NULL ORDER BY u.created_at LIMIT 1"
                );
                if let Some(u) = r.row(&sql, [], user_row)? {
                    if let Some(user) = public_user(r, &u)? {
                        return Ok(Some(Identity {
                            account_role: user.role,
                            user,
                            credential: Credential::Legacy,
                        }));
                    }
                }
            }
        }
        Ok(None)
    }

    /// `requestAuth.csrfValid(req, authn)`. Reads `__Host-noevia_csrf` first; never consults
    /// `cowork_csrf` when the new name is present; refuses duplicate new names.
    pub fn csrf_valid(&self, creds: &Creds, authn: &Identity) -> bool {
        match &authn.credential {
            Credential::Legacy => true,
            Credential::Device { .. } => {
                !request::has_session_cookie_with(creds, self.config.old_cookie_names)
            }
            Credential::Session { csrf_hash, .. } => {
                let value = creds.csrf.as_deref().unwrap_or("");
                let cookie = match creds.csrf_cookie(self.config.old_cookie_names) {
                    request::AuthCookie::Value { value, .. } => value,
                    request::AuthCookie::Absent | request::AuthCookie::Duplicate => {
                        return false;
                    }
                };
                // value && value === cookie && digest(value) === csrf_hash, with both
                // comparisons constant-time and both always evaluated.
                let same = js::ct_eq(value, &cookie);
                let stored = {
                    use subtle::ConstantTimeEq;
                    bool::from(js::digest(value).as_bytes().ct_eq(csrf_hash.as_bytes()))
                };
                !value.is_empty() & same & stored
            }
        }
    }

    /// True when the server knows this request is served over HTTPS:
    /// - If the request carries a non-empty `Origin` that matches one of the app's own trusted
    ///   addresses (`current_origin`, `ADDITIONAL_TRUSTED_ORIGINS`, or stored `previous_origins`),
    ///   that trusted address's scheme decides.
    /// - Otherwise (absent or foreign `Origin`), the server's main configured origin decides, or
    ///   `X-Forwarded-Proto: https` when `TRUST_PROXY=true`. A foreign `Origin` never decides.
    pub fn is_https(&self, r: &Reader<'_>, creds: &Creds) -> Result<bool, StoreError> {
        let configured = match self.current_origin(r)? {
            CurrentOrigin::Exact(o) => o,
            CurrentOrigin::Unset | CurrentOrigin::Ambiguous => String::new(),
        };
        let supplied = creds.origin.as_deref().unwrap_or("");
        if !supplied.is_empty() {
            let is_trusted_own = (!configured.is_empty() && configured == supplied)
                || self.config.additional_origins.iter().any(|o| o == supplied)
                || previous_origins(r)?.iter().any(|o| o == supplied);
            if is_trusted_own {
                return Ok(supplied.to_ascii_lowercase().starts_with("https://"));
            }
        }
        if configured.to_ascii_lowercase().starts_with("https://") {
            return Ok(true);
        }
        if self.config.trust_proxy {
            let proto = creds
                .x_forwarded_proto
                .as_deref()
                .unwrap_or("")
                .split(',')
                .map(str::trim)
                .rfind(|s| !s.is_empty())
                .unwrap_or("");
            if proto.eq_ignore_ascii_case("https") {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Returns a description of any `http://` address among the app's own stored addresses
    /// (`current_origin` or `previous_origins`), used to refuse `NOEVIA_OLD_COOKIE_NAMES=0`.
    pub fn has_http_own_address(&self, r: &Reader<'_>) -> Result<Option<&'static str>, StoreError> {
        let is_http = |s: &str| s.trim().to_ascii_lowercase().starts_with("http://");
        if let CurrentOrigin::Exact(o) = self.current_origin(r)? {
            if is_http(&o) {
                return Ok(Some("public_origin"));
            }
        }
        if previous_origins(r)?.iter().any(|o| is_http(o)) {
            return Ok(Some("previous_origins"));
        }
        Ok(None)
    }

    /// Returns `Set-Cookie` headers to issue missing `__Host-` cookies for an active legacy
    /// session (HTTPS only, using the session's remaining lifetime as `Max-Age`) or to clear
    /// legacy cookie names when `NOEVIA_OLD_COOKIE_NAMES=0`.
    pub fn transition_cookies(
        &self,
        r: &Reader<'_>,
        creds: &Creds,
        authn: Option<&Identity>,
        now_ms: i64,
    ) -> Result<Vec<String>, StoreError> {
        let secure = self.is_https(r, creds)?;
        if !self.config.old_cookie_names {
            if request::has_legacy_auth_cookie(creds) {
                let s = if secure { "; Secure" } else { "" };
                return Ok(vec![
                    format!(
                        "{}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{s}",
                        request::LEGACY_SESSION_COOKIE
                    ),
                    format!(
                        "{}=; Path=/; SameSite=Lax; Max-Age=0{s}",
                        request::LEGACY_CSRF_COOKIE
                    ),
                ]);
            }
            return Ok(Vec::new());
        }
        if !secure {
            return Ok(Vec::new());
        }
        let Some(Identity {
            credential:
                Credential::Session {
                    id_hash, csrf_hash, ..
                },
            ..
        }) = authn
        else {
            return Ok(Vec::new());
        };
        let expires_at = r.row(
            "SELECT expires_at FROM sessions WHERE id_hash=?1",
            [id_hash.as_str()],
            |row| row.get::<_, Value>(0),
        )?;
        let Some(remaining_secs) = expires_at
            .as_ref()
            .and_then(js::number)
            .map(|exp| ((exp - now_ms as f64) / 1000.0).floor() as i64)
            .filter(|secs| *secs > 0)
        else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        if creds.cookie_state(request::SESSION_COOKIE) == request::CookieState::Absent {
            if let Some(raw) = creds.cookie(request::LEGACY_SESSION_COOKIE) {
                if !raw.is_empty() {
                    out.push(format!(
                        "{}={raw}; Path=/; HttpOnly; SameSite=Lax; Max-Age={remaining_secs}; Secure",
                        request::SESSION_COOKIE
                    ));
                }
            }
        }
        // Only copy the legacy CSRF value when its SHA-256 matches the session's stored csrf_hash.
        if creds.cookie_state(request::CSRF_COOKIE) == request::CookieState::Absent {
            if let Some(raw) = creds.cookie(request::LEGACY_CSRF_COOKIE) {
                use subtle::ConstantTimeEq;
                if !raw.is_empty()
                    && bool::from(js::digest(&raw).as_bytes().ct_eq(csrf_hash.as_bytes()))
                {
                    out.push(format!(
                        "{}={raw}; Path=/; SameSite=Lax; Max-Age={remaining_secs}; Secure",
                        request::CSRF_COOKIE
                    ));
                }
            }
        }
        Ok(out)
    }

    /// auth.cjs `originValid(req)`. Node holds `origin` and the trusted set in memory from boot
    /// (and updates them on Settings → Web address); this reads the same settings rows each time:
    /// `public_origin_admin || PUBLIC_ORIGIN || public_origin`, and ADDITIONAL_TRUSTED_ORIGINS plus
    /// `previous_origins`. Where the two could differ (an origin renamed out of the five kept, until
    /// Node restarts; first-run setup choosing an address other than PUBLIC_ORIGIN, see
    /// [`CurrentOrigin::Ambiguous`]) this one refuses and Node accepts, never the reverse.
    pub fn origin_valid(&self, r: &Reader<'_>, creds: &Creds) -> Result<bool, StoreError> {
        let current = self.current_origin(r)?;
        let supplied = creds.origin.as_deref().unwrap_or("");
        match &current {
            CurrentOrigin::Unset => return Ok(true),
            _ if supplied.is_empty() => return Ok(true),
            CurrentOrigin::Exact(o) if o == supplied => return Ok(true),
            _ => {}
        }
        if self.config.additional_origins.iter().any(|o| o == supplied) {
            return Ok(true);
        }
        Ok(previous_origins(r)?.iter().any(|o| o == supplied))
    }

    /// The origin Node's `originValid` compares with, as far as the database can tell.
    pub fn current_origin(&self, r: &Reader<'_>) -> Result<CurrentOrigin, StoreError> {
        if let Some(a) = setting(r, "public_origin_admin")?.filter(|s| !s.is_empty()) {
            return Ok(CurrentOrigin::Exact(a));
        }
        let setup = setting(r, "public_origin")?.unwrap_or_default();
        if !self.config.public_origin.is_empty() && self.config.origin_from_settings {
            // M3: Node reads the address again on every use, the way a restart does.
            return Ok(CurrentOrigin::Exact(self.config.public_origin.clone()));
        }
        if !self.config.public_origin.is_empty() {
            if !setup.is_empty() && setup != self.config.public_origin {
                return Ok(CurrentOrigin::Ambiguous);
            }
            return Ok(CurrentOrigin::Exact(self.config.public_origin.clone()));
        }
        if setup.is_empty() {
            return Ok(CurrentOrigin::Unset);
        }
        Ok(CurrentOrigin::Exact(setup))
    }
}

/// What [`Authenticator::current_origin`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CurrentOrigin {
    /// No address anywhere: Node's `originValid` accepts every request.
    Unset,
    /// The one address Node compares with.
    Exact(String),
    /// No `public_origin_admin`, PUBLIC_ORIGIN set, and a first-run setup address that differs.
    /// Node compares with the setup address from setup until it restarts and with PUBLIC_ORIGIN
    /// after; nothing in the database says which, so neither matches (only an empty Origin,
    /// ADDITIONAL_TRUSTED_ORIGINS and `previous_origins` are accepted).
    Ambiguous,
}

/// `JSON.parse(setting('previous_origins') || '[]').filter(o => typeof o === 'string')`, `[]` when
/// it does not parse.
fn previous_origins(r: &Reader<'_>) -> Result<Vec<String>, StoreError> {
    let raw = setting(r, "previous_origins")?.filter(|s| !s.is_empty());
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    Ok(match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(serde_json::Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| match v {
                serde_json::Value::String(s) => Some(s),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}

fn setting(r: &Reader<'_>, key: &str) -> Result<Option<String>, StoreError> {
    let v = r.row("SELECT value FROM settings WHERE key=?1", [key], |row| {
        row.get::<_, Value>(0)
    })?;
    Ok(v.as_ref().and_then(js::text).map(str::to_string))
}

fn user_count(r: &Reader<'_>) -> Result<i64, StoreError> {
    Ok(
        r.row("SELECT count(*) FROM users", [], |row| row.get::<_, i64>(0))?
            .unwrap_or(0),
    )
}

/// device-auth.cjs `authenticate(req)`.
fn device(r: &Reader<'_>, raw: &str, now_ms: i64) -> Result<Option<Identity>, StoreError> {
    let at = now_ms as f64;
    let row = r.row(
        "SELECT t.kind AS kind, t.expires_at AS token_expires_at, g.id AS grant_id, g.user_id AS user_id,
                g.client_name AS client_name, g.expires_at AS grant_expires_at
         FROM device_tokens t JOIN device_grants g ON g.id=t.grant_id WHERE t.token_hash=?1",
        [js::digest(raw)],
        |row| {
            Ok((
                get(row, "kind")?,
                get(row, "token_expires_at")?,
                get(row, "grant_id")?,
                get(row, "user_id")?,
                get(row, "client_name")?,
                get(row, "grant_expires_at")?,
            ))
        },
    )?;
    let Some((kind, token_expires_at, grant_id, user_id, client_name, grant_expires_at)) = row
    else {
        return Ok(None);
    };
    if js::text(&kind) != Some("access")
        || !gt(js::number(&token_expires_at), at)
        || !gt(js::number(&grant_expires_at), at)
    {
        return Ok(None);
    }
    let sql = format!("SELECT {USER_COLS} FROM users u WHERE u.id=?1");
    let Some(u) = r.row(&sql, [&user_id], user_row)? else {
        return Ok(None);
    };
    if js::truthy(&u.disabled_at) {
        return Ok(None);
    }
    let (Some(account), Some(grant_id), Some(client_name), Value::Integer(expires_at)) = (
        public_user(r, &u)?,
        js::text(&grant_id),
        js::text(&client_name),
        grant_expires_at,
    ) else {
        return Ok(None);
    };
    // Node touches device_grants.last_used_at here (at most once a minute); read-only, it does not.
    // A service grant never has the Diary: whatever the account's own setting, to every Rust route
    // and tool offer its identity says the add-on is off.
    let service = client_name.starts_with(SERVICE_CLIENT_PREFIX);
    Ok(Some(Identity {
        account_role: account.role,
        user: PublicUser {
            role: Role::Member,
            diary_enabled: account.diary_enabled && !service,
            ..account
        },
        credential: Credential::Device {
            grant_id: grant_id.to_string(),
            client_name: client_name.to_string(),
            expires_at,
        },
    }))
}

/// device-auth.cjs `BROWSER_ONLY`: prefixes on a segment boundary, any method.
pub const BROWSER_ONLY: &[&str] = &[
    "/api/admin",
    "/api/auth/passkeys",
    "/api/auth/sessions",
    "/api/auth/devices",
    "/api/auth/device/lookup",
    "/api/auth/device/approve",
    "/api/profile/app-passwords",
    "/api/profile/diary-connectors",
    "/api/profile/sharing",
    "/api/integrations/storage/nextcloud",
    "/api/mcp-keys",
    "/api/mcp-oauth",
    "/api/providers/chatgpt",
];
const BROWSER_ONLY_EXACT: &[&str] = &["/api/profile"];
const BROWSER_ONLY_WRITES: &[&str] = &[
    "/api/integrations/storage",
    "/api/integrations/storage/test",
    // sbstndalton/noevia#2768: the front's own route, which sends a login like /test does.
    "/api/integrations/storage/space",
    // noevia#4540: whether a former Diary folder stays private is said in the browser only.
    "/api/integrations/storage/former-folder",
];
const BROWSER_ONLY_WRITE_PREFIXES: &[&str] = &["/api/connectors/"];

/// device-auth.cjs `browserOnly(pathname, method)`. `pathname` is the WHATWG-parsed path Node
/// routes on.
pub fn browser_only_path(pathname: &str, method: &str) -> bool {
    if BROWSER_ONLY_EXACT.contains(&pathname) {
        return true;
    }
    let m = method.to_uppercase();
    let write = m != "GET" && m != "HEAD";
    if write
        && (BROWSER_ONLY_WRITES.contains(&pathname)
            || BROWSER_ONLY_WRITE_PREFIXES
                .iter()
                .any(|p| pathname.starts_with(p)))
    {
        return true;
    }
    BROWSER_ONLY.iter().any(|p| {
        pathname == *p
            || pathname
                .strip_prefix(p)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// A service identity asking for anything its scopes do not allow ([`crate::service::allows`]).
pub fn service_denied(authn: &Identity, pathname: &str, method: &str) -> bool {
    authn.is_service()
        && !authn
            .service_scopes()
            .is_some_and(|scopes| crate::service::allows(&scopes, method, pathname))
}

/// `requestAuth.browserOnly(authn, pathname, method)`.
pub fn browser_only(authn: &Identity, pathname: &str, method: &str) -> bool {
    authn.is_device() && browser_only_path(pathname, method)
}

/// noevia-rs#679: where a cookie-session write came from. A browser sends `Origin` on every write
/// ([`Authenticator::origin_valid`] checks it) and `Sec-Fetch-Site` beside it. A session write must
/// carry one of them: with no Origin it passes only on `Sec-Fetch-Site: same-origin`, and a write
/// with neither header is refused (a stripped Origin, or a cross-site request that lost it). This
/// drops core auth.cjs `originValid`'s acceptance of a write without an Origin for cookie sessions
/// only: the archived macOS app (NoeviaKit), whose password session sends the cookies and the CSRF
/// token but no Origin, can no longer write that way (it can with a device token). Device, legacy
/// and bearer tokens are not cookies, so they are not affected.
pub fn fetch_site_valid(creds: &Creds, authn: &Identity) -> bool {
    if !matches!(authn.credential, Credential::Session { .. }) {
        return true;
    }
    says_where_from(creds)
}

/// The browser headers #679 asks a cookie-session write for: an `Origin` ([`Authenticator::origin_valid`]
/// judges its value), or else `Sec-Fetch-Site: same-origin`.
fn says_where_from(creds: &Creds) -> bool {
    !creds.origin.as_deref().unwrap_or("").is_empty()
        || creds.sec_fetch_site.as_deref() == Some("same-origin")
}

/// The same question for a route that answers before anybody is signed in (set-up, sign-in, passkeys,
/// invitations, recovery, device codes), where there is no session to judge by. A browser says where a
/// request came from, so with no Origin a `Sec-Fetch-Site` that is there must be `same-origin`. With
/// neither header the caller is not a browser (the native clients) and passes, as before.
pub fn open_fetch_site_valid(creds: &Creds) -> bool {
    says_where_from(creds) || creds.sec_fetch_site.is_none()
}

/// noevia-rs#679 for a write the front forwards to Node, whose `originValid` still accepts a cookie
/// write without an Origin: the same rule, judged from the headers alone before forwarding. A write
/// (not GET/HEAD/OPTIONS) that carries a `cowork_session` cookie and no bearer token, but neither an
/// Origin nor `Sec-Fetch-Site: same-origin`, is refused (the caller answers the CSRF 403). A request
/// with a bearer token (device, legacy) is Node's to judge: a cross-site page cannot add one.
pub fn forwarded_write_refused_with(creds: &Creds, allow_old: bool) -> bool {
    let session = matches!(
        creds.session_cookie(allow_old),
        request::AuthCookie::Duplicate
    ) || matches!(
        creds.session_cookie(allow_old),
        request::AuthCookie::Value { ref value, .. } if !value.is_empty()
    );
    !matches!(creds.method.as_str(), "GET" | "HEAD" | "OPTIONS")
        && request::bearer_token(creds).is_empty()
        && session
        && !says_where_from(creds)
}

pub fn forwarded_write_refused(creds: &Creds) -> bool {
    forwarded_write_refused_with(creds, true)
}

/// Why core index.cjs refuses a signed-in /api/ request before any route runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// 401 `{"error":"unauthorized"}` (http.cjs `unauthorized`).
    Unauthorized,
    /// 403 `{"error":"invalid CSRF token"}`.
    Csrf,
    /// 403 `{"error":"This needs a signed-in browser session.","code":"browser_session_required"}`.
    BrowserOnly,
    /// 403 `{"error":"forbidden"}`: a service token outside its scopes ([`crate::service::allows`]).
    /// One body for every denied route, with no detail.
    ServiceScope,
}

impl Authenticator {
    /// core index.cjs handleRequestScoped's gate for an /api/ path outside `publicAuthRoutes`:
    /// no identity is 401; a write (not GET/HEAD/OPTIONS) needs a valid origin and CSRF (and, for a
    /// cookie session without an Origin, `Sec-Fetch-Site: same-origin`, #679); a device token is
    /// refused on browser-only paths.
    pub fn gate(
        &self,
        store: &Store,
        creds: &Creds,
        pathname: &str,
        now_ms: i64,
    ) -> Result<Result<Identity, Refusal>, StoreError> {
        store.read(|r| self.gate_in(r, creds, pathname, now_ms))
    }

    pub fn gate_in(
        &self,
        r: &Reader<'_>,
        creds: &Creds,
        pathname: &str,
        now_ms: i64,
    ) -> Result<Result<Identity, Refusal>, StoreError> {
        let Some(authn) = self.authenticate_in(r, creds, now_ms)? else {
            return Ok(Err(Refusal::Unauthorized));
        };
        let method = creds.method.as_str();
        // First, so a denied route answers the same whatever the request carries.
        if service_denied(&authn, pathname, method) {
            return Ok(Err(Refusal::ServiceScope));
        }
        if !matches!(method, "GET" | "HEAD" | "OPTIONS")
            && (!self.origin_valid(r, creds)?
                || !self.csrf_valid(creds, &authn)
                || !fetch_site_valid(creds, &authn))
        {
            return Ok(Err(Refusal::Csrf));
        }
        if browser_only(&authn, pathname, method) {
            return Ok(Err(Refusal::BrowserOnly));
        }
        Ok(Ok(authn))
    }

    /// The gate of an embedded same-origin workspace (`/app/n8n/`, noevia-rs `workspace_proxy.rs`): a
    /// signed-in cookie session only (a device or bearer credential is `BrowserOnly`). The embedded app
    /// cannot send Noevia's CSRF token, so that check is replaced by two: a request that says it is
    /// cross-site (`Sec-Fetch-Site` anything but `same-origin` or `none`) is refused whatever its method,
    /// and a write (not GET/HEAD/OPTIONS) needs a valid `Origin`, or else `Sec-Fetch-Site: same-origin`.
    pub fn gate_embedded_in(
        &self,
        r: &Reader<'_>,
        creds: &Creds,
        now_ms: i64,
    ) -> Result<Result<Identity, Refusal>, StoreError> {
        let Some(authn) = self.authenticate_in(r, creds, now_ms)? else {
            return Ok(Err(Refusal::Unauthorized));
        };
        if !matches!(authn.credential, Credential::Session { .. }) {
            return Ok(Err(Refusal::BrowserOnly));
        }
        if !embedded_site_ok(creds) {
            return Ok(Err(Refusal::Csrf));
        }
        if !matches!(creds.method.as_str(), "GET" | "HEAD" | "OPTIONS")
            && (!self.origin_valid(r, creds)? || !says_where_from(creds))
        {
            return Ok(Err(Refusal::Csrf));
        }
        Ok(Ok(authn))
    }

    /// [`gate_embedded_in`](Self::gate_embedded_in) for a WebSocket that only our own pages may open. Neither CORS nor
    /// the CSRF token covers a WebSocket, so its `Origin` has to be there and be one of the app's configured
    /// addresses, compared with those and not with `Host`. An app that knows no address of its own lets nobody in.
    pub fn gate_own_page_in(
        &self,
        r: &Reader<'_>,
        creds: &Creds,
        now_ms: i64,
    ) -> Result<Result<Identity, Refusal>, StoreError> {
        let named = creds.origin.as_deref().is_some_and(|o| !o.is_empty())
            && self.current_origin(r)? != CurrentOrigin::Unset
            && self.origin_valid(r, creds)?;
        if !named {
            return Ok(Err(Refusal::Csrf));
        }
        self.gate_embedded_in(r, creds, now_ms)
    }
}

/// `Sec-Fetch-Site` of an embedded-workspace request: absent (not a browser), `same-origin`, or `none`
/// (an address typed or bookmarked). `same-site` and `cross-site` are refused.
fn embedded_site_ok(creds: &Creds) -> bool {
    matches!(
        creds.sec_fetch_site.as_deref(),
        None | Some("same-origin") | Some("none")
    )
}

#[cfg(test)]
mod embedded_tests {
    use super::*;

    fn creds(site: Option<&str>) -> Creds {
        let mut h: Vec<(&str, &[u8])> = Vec::new();
        if let Some(s) = site {
            h.push(("sec-fetch-site", s.as_bytes()));
        }
        Creds::from_headers("GET", h)
    }

    #[test]
    fn only_a_same_origin_or_typed_request_enters_an_embedded_workspace() {
        assert!(embedded_site_ok(&creds(None)));
        assert!(embedded_site_ok(&creds(Some("same-origin"))));
        assert!(embedded_site_ok(&creds(Some("none"))));
        assert!(!embedded_site_ok(&creds(Some("same-site"))));
        assert!(!embedded_site_ok(&creds(Some("cross-site"))));
        assert!(!embedded_site_ok(&creds(Some(""))));
    }
}

#[cfg(test)]
mod fetch_site_tests {
    use super::*;

    fn identity(credential: Credential) -> Identity {
        Identity {
            user: PublicUser {
                id: "qa-user".into(),
                username: "qa".into(),
                display_name: "QA".into(),
                role: Role::Member,
                disabled: false,
                diary_enabled: false,
                onboarded: true,
            },
            account_role: Role::Member,
            credential,
        }
    }

    fn creds(origin: Option<&str>, site: Option<&str>) -> Creds {
        Creds {
            origin: origin.map(str::to_owned),
            sec_fetch_site: site.map(str::to_owned),
            method: "POST".into(),
            ..Creds::default()
        }
    }

    /// noevia-rs#679: a cookie-session write with no Origin passes only on `Sec-Fetch-Site:
    /// same-origin`; with an Origin, origin_valid decides; with neither header it is refused.
    #[test]
    fn a_session_write_without_an_origin_needs_a_same_origin_fetch_site() {
        let session = identity(Credential::Session {
            id_hash: "h".into(),
            csrf_hash: "c".into(),
            credential_epoch: None,
        });
        for site in ["cross-site", "same-site", "none", "same-origin, cross-site"] {
            assert!(
                !fetch_site_valid(&creds(None, Some(site)), &session),
                "{site}"
            );
            assert!(
                !fetch_site_valid(&creds(Some(""), Some(site)), &session),
                "{site}"
            );
        }
        assert!(fetch_site_valid(
            &creds(None, Some("same-origin")),
            &session
        ));
        assert!(fetch_site_valid(
            &creds(Some("https://qa.example.test"), Some("cross-site")),
            &session
        ));
        assert!(fetch_site_valid(
            &creds(Some("https://qa.example.test"), None),
            &session
        ));
        assert!(
            !fetch_site_valid(&creds(None, None), &session),
            "neither header"
        );
        assert!(!fetch_site_valid(&creds(None, Some("")), &session));
        assert!(!fetch_site_valid(&creds(Some(""), None), &session));
    }

    /// noevia-rs#679: what the front refuses before forwarding a write to Node.
    #[test]
    fn a_forwarded_cookie_write_needs_an_origin_or_a_same_origin_fetch_site() {
        let c = |method: &str, headers: &[(&str, &str)]| {
            Creds::from_headers(method, headers.iter().map(|(k, v)| (*k, v.as_bytes())))
        };
        let session = ("cookie", "cowork_session=s1; cowork_csrf=t1");
        assert!(forwarded_write_refused(&c("POST", &[session])));
        assert!(forwarded_write_refused(&c(
            "PUT",
            &[session, ("sec-fetch-site", "cross-site")]
        )));
        assert!(forwarded_write_refused(&c(
            "DELETE",
            &[session, ("sec-fetch-site", "")]
        )));
        assert!(forwarded_write_refused(&c(
            "POST",
            &[session, ("origin", "")]
        )));
        assert!(!forwarded_write_refused(&c(
            "POST",
            &[session, ("origin", "https://qa.example.test")]
        )));
        assert!(!forwarded_write_refused(&c(
            "POST",
            &[session, ("sec-fetch-site", "same-origin")]
        )));
        for safe in ["GET", "HEAD", "OPTIONS"] {
            assert!(!forwarded_write_refused(&c(safe, &[session])), "{safe}");
        }
        // No session cookie, or a bearer token: not a cookie-session write.
        assert!(!forwarded_write_refused(&c("POST", &[])));
        assert!(!forwarded_write_refused(&c(
            "POST",
            &[("cookie", "cowork_session=")]
        )));
        assert!(!forwarded_write_refused(&c(
            "POST",
            &[("authorization", "Bearer nva_qa")]
        )));
        assert!(!forwarded_write_refused(&c(
            "POST",
            &[session, ("authorization", "Bearer nva_qa")]
        )));
    }

    #[test]
    fn device_and_legacy_tokens_are_not_affected() {
        let device = identity(Credential::Device {
            grant_id: "g".into(),
            client_name: "qa".into(),
            expires_at: 0,
        });
        for id in [device, identity(Credential::Legacy)] {
            for site in [None, Some("cross-site"), Some("none")] {
                assert!(fetch_site_valid(&creds(None, site), &id));
            }
        }
    }

    #[test]
    fn a_former_diary_folder_is_released_in_the_browser_only() {
        let path = "/api/integrations/storage/former-folder";
        assert!(browser_only_path(path, "POST"));
        assert!(!browser_only_path(path, "GET"));
    }

    #[test]
    fn the_header_is_read_case_insensitively_and_joined() {
        let c = Creds::from_headers(
            "POST",
            [
                ("Sec-Fetch-Site", b"cross-site".as_slice()),
                ("sec-fetch-site", b"same-origin".as_slice()),
            ],
        );
        assert_eq!(c.sec_fetch_site.as_deref(), Some("cross-site, same-origin"));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod cookie_transition_tests {
    use super::*;
    use crate::config::parse_old_cookie_names;
    use crate::request::{CSRF_COOKIE, LEGACY_CSRF_COOKIE, LEGACY_SESSION_COOKIE, SESSION_COOKIE};
    use server_store::rusqlite::Connection;

    const SCHEMA: &str = include_str!("../../server-store/tests/fixtures/node-schema.sql");
    const NOW: i64 = 1_800_000_000_000;

    fn make_store(public_origin: &str) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(server_store::db_path(dir.path())).unwrap();
        db.execute_batch(SCHEMA).unwrap();
        if !public_origin.is_empty() {
            db.execute(
                "INSERT INTO settings(key,value) VALUES('public_origin',?1)",
                [public_origin],
            )
            .unwrap();
        }
        db.execute_batch(&format!(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at)
               VALUES('u1','A','a','A','member','x','w1',1,1);
             INSERT INTO sessions VALUES('{s_new}','u1','{c_new}',1,{n},{far},'ua','ip');
             INSERT INTO sessions VALUES('{s_old}','u1','{c_old}',1,{n},{far},'ua','ip');",
            s_new = js::digest("new-sess"),
            c_new = js::digest("new-csrf"),
            s_old = js::digest("old-sess"),
            c_old = js::digest("old-csrf"),
            n = NOW - 1000,
            far = NOW + 86_400_000,
        ))
        .unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    fn auth_cfg(public_origin: &str, old_cookie_names: bool) -> Authenticator {
        Authenticator::new(AuthConfig {
            public_origin: public_origin.into(),
            additional_origins: vec![],
            legacy_token: String::new(),
            legacy_compat: false,
            trust_proxy: true,
            native_client_auth_env: Some(false),
            origin_from_settings: true,
            old_cookie_names,
        })
    }

    fn req(method: &str, cookie: &str, csrf: Option<&str>, origin: Option<&str>) -> Creds {
        let mut h: Vec<(&str, &[u8])> = vec![("cookie", cookie.as_bytes())];
        if let Some(c) = csrf {
            h.push(("x-csrf-token", c.as_bytes()));
        }
        if let Some(o) = origin {
            h.push(("origin", o.as_bytes()));
        }
        Creds::from_headers(method, h)
    }

    #[test]
    fn new_cookie_wins_and_never_falls_back_to_old() {
        let (_d, store) = make_store("https://noevia.example.test");
        let auth = auth_cfg("https://noevia.example.test", true);

        // When both names are sent, the new name takes precedence over the legacy name.
        let both = req(
            "POST",
            &format!("{SESSION_COOKIE}=new-sess; {LEGACY_SESSION_COOKIE}=old-sess; {CSRF_COOKIE}=new-csrf; {LEGACY_CSRF_COOKIE}=old-csrf"),
            Some("new-csrf"),
            Some("https://noevia.example.test"),
        );
        let id = auth.authenticate(&store, &both, NOW).unwrap().unwrap();
        match &id.credential {
            Credential::Session { id_hash, .. } => assert_eq!(*id_hash, js::digest("new-sess")),
            _ => panic!("expected session"),
        }
        assert!(auth.csrf_valid(&both, &id));

        // Extra legacy cookies (even duplicated) are ignored when the new cookie is present once.
        let extra_legacy = req(
            "GET",
            &format!("{SESSION_COOKIE}=new-sess; {LEGACY_SESSION_COOKIE}=bad1; {LEGACY_SESSION_COOKIE}=bad2"),
            None,
            None,
        );
        assert!(auth.authenticate(&store, &extra_legacy, NOW).unwrap().is_some());

        // New session invalid or empty while old session is valid: refused, old never consulted.
        for bad_new in ["invalid", ""] {
            let c = req(
                "GET",
                &format!("{SESSION_COOKIE}={bad_new}; {LEGACY_SESSION_COOKIE}=old-sess"),
                None,
                None,
            );
            assert!(
                auth.authenticate(&store, &c, NOW).unwrap().is_none(),
                "new={bad_new:?} must not fall back to old session"
            );
        }

        // New CSRF invalid or empty while old CSRF is valid: refused, old never consulted.
        for bad_csrf in ["wrong-csrf", ""] {
            let c = req(
                "POST",
                &format!("{SESSION_COOKIE}=old-sess; {CSRF_COOKIE}={bad_csrf}; {LEGACY_CSRF_COOKIE}=old-csrf"),
                Some("old-csrf"),
                Some("https://noevia.example.test"),
            );
            let old_id = auth.authenticate(&store, &c, NOW).unwrap().unwrap();
            assert!(
                !auth.csrf_valid(&c, &old_id),
                "new csrf={bad_csrf:?} must not fall back to old csrf"
            );
        }
    }

    #[test]
    fn duplicate_new_cookie_names_are_refused_and_old_names_keep_last_wins_in_release_a() {
        let (_d, store) = make_store("https://noevia.example.test");
        let auth = auth_cfg("https://noevia.example.test", true);

        let dup_new_sess = req(
            "GET",
            &format!("{SESSION_COOKIE}=new-sess; {SESSION_COOKIE}=old-sess"),
            None,
            None,
        );
        assert!(auth.authenticate(&store, &dup_new_sess, NOW).unwrap().is_none());

        // Release A keeps last-wins for doubled legacy names (matches existing behavior).
        let dup_old_sess = req(
            "GET",
            &format!("{LEGACY_SESSION_COOKIE}=other; {LEGACY_SESSION_COOKIE}=old-sess"),
            None,
            None,
        );
        assert!(auth.authenticate(&store, &dup_old_sess, NOW).unwrap().is_some());

        let dup_new_csrf = req(
            "POST",
            &format!("{SESSION_COOKIE}=new-sess; {CSRF_COOKIE}=new-csrf; {CSRF_COOKIE}=other"),
            Some("new-csrf"),
            Some("https://noevia.example.test"),
        );
        let id = auth.authenticate(&store, &dup_new_csrf, NOW).unwrap().unwrap();
        assert!(!auth.csrf_valid(&dup_new_csrf, &id));

        let dup_old_csrf = req(
            "POST",
            &format!("{SESSION_COOKIE}=old-sess; {LEGACY_CSRF_COOKIE}=other; {LEGACY_CSRF_COOKIE}=old-csrf"),
            Some("old-csrf"),
            Some("https://noevia.example.test"),
        );
        let old_id = auth.authenticate(&store, &dup_old_csrf, NOW).unwrap().unwrap();
        assert!(auth.csrf_valid(&dup_old_csrf, &old_id));
    }

    #[test]
    fn old_session_upgrades_with_remaining_max_age_and_server_determined_secure() {
        let (_d, store) = make_store("https://noevia.example.test");
        let auth = auth_cfg("https://noevia.example.test", true);

        // Matching old session + old CSRF gets new cookies with remaining Max-Age (86_400s, not 30d).
        let c = req(
            "GET",
            &format!("{LEGACY_SESSION_COOKIE}=old-sess; {LEGACY_CSRF_COOKIE}=old-csrf"),
            None,
            None,
        );
        let id = auth.authenticate(&store, &c, NOW).unwrap().unwrap();
        let set = store
            .read(|r| auth.transition_cookies(r, &c, Some(&id), NOW))
            .unwrap();
        assert_eq!(set.len(), 2, "{set:?}");
        assert!(set[0].starts_with(&format!(
            "{SESSION_COOKIE}=old-sess; Path=/; HttpOnly; SameSite=Lax; Max-Age=86400; Secure"
        )));
        assert!(!set[0].contains("Domain="));
        assert!(set[1].starts_with(&format!(
            "{CSRF_COOKIE}=old-csrf; Path=/; SameSite=Lax; Max-Age=86400; Secure"
        )));
        assert!(!set[1].contains("Domain="));

        // Legacy CSRF value whose hash does not match csrf_hash is not copied into __Host-noevia_csrf.
        let mismatched = req(
            "GET",
            &format!("{LEGACY_SESSION_COOKIE}=old-sess; {LEGACY_CSRF_COOKIE}=wrong-hash"),
            None,
            None,
        );
        let set_mismatched = store
            .read(|r| auth.transition_cookies(r, &mismatched, Some(&id), NOW))
            .unwrap();
        assert_eq!(set_mismatched.len(), 1, "{set_mismatched:?}");
        assert!(set_mismatched[0].starts_with(&format!("{SESSION_COOKIE}=old-sess;")));

        // Plain HTTP never emits __Host- cookies, even if client sends an https Origin header.
        let (_d2, http_store) = make_store("http://127.0.0.1:8021");
        let http_auth = auth_cfg("http://127.0.0.1:8021", true);
        let hc = req(
            "GET",
            &format!("{LEGACY_SESSION_COOKIE}=old-sess; {LEGACY_CSRF_COOKIE}=old-csrf"),
            None,
            Some("https://other.example.test"),
        );
        let h_set = http_store
            .read(|r| http_auth.transition_cookies(r, &hc, Some(&id), NOW))
            .unwrap();
        assert!(h_set.is_empty(), "{h_set:?}");

        // Trusted proxy sending X-Forwarded-Proto: https enables Secure even if configured origin is unset.
        let (_d3, proxy_store) = make_store("");
        let proxy_auth = auth_cfg("", true);
        let pc_hdrs = format!("{LEGACY_SESSION_COOKIE}=old-sess; {LEGACY_CSRF_COOKIE}=old-csrf");
        let pc = Creds::from_headers(
            "GET",
            [
                ("cookie", pc_hdrs.as_bytes()),
                ("x-forwarded-proto", b"https".as_slice()),
            ],
        );
        let p_set = proxy_store
            .read(|r| proxy_auth.transition_cookies(r, &pc, Some(&id), NOW))
            .unwrap();
        assert_eq!(p_set.len(), 2, "{p_set:?}");

        // Main address https:// with a second http:// address in ADDITIONAL_TRUSTED_ORIGINS and
        // a third http:// address in stored previous_origins: trusted http Origin -> not Secure;
        // foreign http Origin -> ignored (main https scheme wins).
        let (_d4, multi_store) = make_store("https://noevia.example.test");
        let mdb = Connection::open(server_store::db_path(_d4.path())).unwrap();
        mdb.execute(
            "INSERT INTO settings(key,value) VALUES('previous_origins','[\"http://192.0.2.11:8021\"]')",
            [],
        )
        .unwrap();
        let multi_auth = Authenticator::new(AuthConfig {
            public_origin: "https://noevia.example.test".into(),
            additional_origins: vec!["http://192.0.2.10:8021".into()],
            legacy_token: String::new(),
            legacy_compat: false,
            trust_proxy: true,
            native_client_auth_env: None,
            origin_from_settings: true,
            old_cookie_names: true,
        });
        let legacy_pair = format!("{LEGACY_SESSION_COOKIE}=old-sess; {LEGACY_CSRF_COOKIE}=old-csrf");
        for http_own in ["http://192.0.2.10:8021", "http://192.0.2.11:8021"] {
            let c = req("GET", &legacy_pair, None, Some(http_own));
            assert!(!multi_store.read(|r| multi_auth.is_https(r, &c)).unwrap(), "{http_own}");
            assert!(multi_store.read(|r| multi_auth.transition_cookies(r, &c, Some(&id), NOW)).unwrap().is_empty());
        }
        let foreign_http = req("GET", &legacy_pair, None, Some("http://other.example.test"));
        assert!(multi_store.read(|r| multi_auth.is_https(r, &foreign_http)).unwrap());
        assert_eq!(multi_store.read(|r| multi_auth.transition_cookies(r, &foreign_http, Some(&id), NOW)).unwrap().len(), 2);
        assert_eq!(multi_store.read(|r| multi_auth.has_http_own_address(r)).unwrap(), Some("previous_origins"));
    }

    #[test]
    fn release_b_refuses_and_clears_old_cookie_names_and_rejects_http_origins() {
        assert_eq!(parse_old_cookie_names(None), Ok(true));
        assert_eq!(parse_old_cookie_names(Some("")), Ok(true));
        assert_eq!(parse_old_cookie_names(Some("1")), Ok(true));
        assert_eq!(parse_old_cookie_names(Some("0")), Ok(false));
        assert!(parse_old_cookie_names(Some("false")).is_err());
        assert!(parse_old_cookie_names(Some("2")).is_err());

        // NOEVIA_OLD_COOKIE_NAMES=0 refuses http:// in PUBLIC_ORIGIN or ADDITIONAL_TRUSTED_ORIGINS.
        assert!(AuthConfig::from_lookup(|k| match k {
            "NOEVIA_OLD_COOKIE_NAMES" => Some("0".into()),
            "PUBLIC_ORIGIN" => Some("http://127.0.0.1:8021".into()),
            _ => None,
        })
        .is_err());
        assert!(AuthConfig::from_lookup(|k| match k {
            "NOEVIA_OLD_COOKIE_NAMES" => Some("0".into()),
            "PUBLIC_ORIGIN" => Some("https://app.example.test".into()),
            "ADDITIONAL_TRUSTED_ORIGINS" => Some("http://192.0.2.2:8021".into()),
            _ => None,
        })
        .is_err());
        assert!(AuthConfig::from_lookup(|k| match k {
            "NOEVIA_OLD_COOKIE_NAMES" => Some("0".into()),
            "PUBLIC_ORIGIN" => Some("https://app.example.test".into()),
            _ => None,
        })
        .is_ok());

        let (_d, store) = make_store("https://noevia.example.test");
        let auth = auth_cfg("https://noevia.example.test", false);

        let old_only = req(
            "GET",
            &format!("{LEGACY_SESSION_COOKIE}=old-sess; {LEGACY_CSRF_COOKIE}=old-csrf"),
            None,
            None,
        );
        assert!(auth.authenticate(&store, &old_only, NOW).unwrap().is_none());
        assert!(!request::could_authenticate_with(&old_only, false));
        assert!(!request::has_session_cookie_with(&old_only, false));
        assert!(!forwarded_write_refused_with(
            &req(
                "POST",
                &format!("{LEGACY_SESSION_COOKIE}=old-sess"),
                None,
                None
            ),
            false
        ));
        let cleared = store
            .read(|r| auth.transition_cookies(r, &old_only, None, NOW))
            .unwrap();
        assert_eq!(cleared.len(), 2, "{cleared:?}");
        assert!(cleared[0].starts_with(&format!("{LEGACY_SESSION_COOKIE}=;")) && cleared[0].contains("Max-Age=0"));
        assert!(cleared[1].starts_with(&format!("{LEGACY_CSRF_COOKIE}=;")) && cleared[1].contains("Max-Age=0"));

        let new_sess_old_csrf = req(
            "POST",
            &format!("{SESSION_COOKIE}=new-sess; {LEGACY_CSRF_COOKIE}=new-csrf"),
            Some("new-csrf"),
            Some("https://noevia.example.test"),
        );
        let id = auth.authenticate(&store, &new_sess_old_csrf, NOW).unwrap().unwrap();
        assert!(!auth.csrf_valid(&new_sess_old_csrf, &id));

        // Service token beside a legacy cookie is accepted when NOEVIA_OLD_COOKIE_NAMES=0.
        let svc_db = Connection::open(server_store::db_path(_d.path())).unwrap();
        svc_db.execute_batch(&format!(
            "INSERT INTO device_grants(id,user_id,client_name,created_at,last_used_at,expires_at,ip,user_agent)
             VALUES('sg1','u1','service:qa',{n},{n},{far},'127.0.0.1','qa');
             INSERT INTO device_tokens(token_hash,grant_id,kind,created_at,expires_at,used_at,replaced_by)
             VALUES('{th}','sg1','access',{n},{far},NULL,NULL);",
            n = NOW - 1000,
            far = NOW + 60_000,
            th = js::digest("nvs_qa_token"),
        )).unwrap();
        let svc_with_old = Creds {
            authorization: Some("Bearer nvs_qa_token".into()),
            cookie: Some(format!("{LEGACY_SESSION_COOKIE}=old-sess")),
            method: "GET".into(),
            ..Creds::default()
        };
        assert!(auth.authenticate(&store, &svc_with_old, NOW).unwrap().is_some());
        let auth_a = auth_cfg("https://noevia.example.test", true);
        assert!(auth_a.authenticate(&store, &svc_with_old, NOW).unwrap().is_none());
    }
}
