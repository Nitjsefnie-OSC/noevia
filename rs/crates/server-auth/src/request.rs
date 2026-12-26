//! What the gate reads from a request, as Node's `req.headers` presents it, and core auth.cjs
//! `parseCookies` / device-auth.cjs `bearerToken` / `hasSessionCookie`.

use crate::js;
use std::collections::BTreeMap;

/// The credential-bearing parts of one request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Creds {
    /// `req.headers.cookie`: every Cookie header, joined with `"; "`.
    pub cookie: Option<String>,
    /// `req.headers.authorization`: the first Authorization header (Node drops duplicates).
    pub authorization: Option<String>,
    /// `req.headers.origin`: every Origin header, joined with `", "`.
    pub origin: Option<String>,
    /// `req.headers['x-csrf-token']`: joined with `", "`.
    pub csrf: Option<String>,
    /// `Sec-Fetch-Site`, joined with `", "`: where a browser says a request came from
    /// (noevia-rs#679, [`crate::identity::fetch_site_valid`]).
    pub sec_fetch_site: Option<String>,
    /// `Sec-Fetch-Mode`, joined with `", "` (`navigate`, `cors`, `no-cors`, ...).
    pub sec_fetch_mode: Option<String>,
    /// `Sec-Fetch-Dest`, joined with `", "` (`document`, `iframe`, `image`, `empty`, ...).
    pub sec_fetch_dest: Option<String>,
    /// `X-Forwarded-Proto`, joined with `", "` (consulted only when `TRUST_PROXY=true`).
    pub x_forwarded_proto: Option<String>,
    /// The method, upper case as it arrived (Node compares it case-sensitively).
    pub method: String,
}

/// Header bytes as Node decodes them: latin1, one character per byte.
pub fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from(*b)).collect()
}

/// Host-locked cookie names (HTTPS only: Secure, Path=/, SameSite=Lax, no Domain).
pub const SESSION_COOKIE: &str = "__Host-noevia_session";
pub const CSRF_COOKIE: &str = "__Host-noevia_csrf";
/// Legacy cookie names kept for plain-HTTP installs and Release A dual-write / rollback.
pub const LEGACY_SESSION_COOKIE: &str = "cowork_session";
pub const LEGACY_CSRF_COOKIE: &str = "cowork_csrf";

/// Result of looking up one cookie name across all Cookie headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CookieState {
    Absent,
    Value(String),
    Duplicate,
}

/// Result of looking up a session or CSRF cookie, preferring the new name over the legacy one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthCookie {
    Absent,
    Value { value: String, from_legacy: bool },
    Duplicate,
}

impl Creds {
    /// From the raw header list (`name` compared ASCII case-insensitively), with Node's
    /// `IncomingMessage` duplicate rules.
    pub fn from_headers<'a>(
        method: &str,
        headers: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    ) -> Self {
        let mut c = Creds {
            method: method.to_string(),
            ..Creds::default()
        };
        let join = |slot: &mut Option<String>, value: String, sep: &str| match slot {
            Some(prev) => {
                prev.push_str(sep);
                prev.push_str(&value);
            }
            None => *slot = Some(value),
        };
        for (name, value) in headers {
            let value = latin1(value);
            if name.eq_ignore_ascii_case("cookie") {
                join(&mut c.cookie, value, "; ");
            } else if name.eq_ignore_ascii_case("authorization") {
                if c.authorization.is_none() {
                    c.authorization = Some(value);
                }
            } else if name.eq_ignore_ascii_case("origin") {
                join(&mut c.origin, value, ", ");
            } else if name.eq_ignore_ascii_case("x-csrf-token") {
                join(&mut c.csrf, value, ", ");
            } else if name.eq_ignore_ascii_case("sec-fetch-site") {
                join(&mut c.sec_fetch_site, value, ", ");
            } else if name.eq_ignore_ascii_case("sec-fetch-mode") {
                join(&mut c.sec_fetch_mode, value, ", ");
            } else if name.eq_ignore_ascii_case("sec-fetch-dest") {
                join(&mut c.sec_fetch_dest, value, ", ");
            } else if name.eq_ignore_ascii_case("x-forwarded-proto") {
                join(&mut c.x_forwarded_proto, value, ", ");
            }
        }
        c
    }

    /// `parseCookies(req)[name]`.
    pub fn cookie(&self, name: &str) -> Option<String> {
        cookie_value(self.cookie.as_deref().unwrap_or(""), name)
    }

    /// Looks up `name`, distinguishing absent, single value, and duplicate occurrences.
    pub fn cookie_state(&self, name: &str) -> CookieState {
        cookie_state(self.cookie.as_deref().unwrap_or(""), name)
    }

    /// Reads `new_name` first; if it is present at all (even empty or invalid), `old_name` is
    /// never consulted. Duplicates of `new_name` return [`AuthCookie::Duplicate`]. While
    /// `allow_old` is true (Release A), `old_name` keeps last-wins parsing for compatibility;
    /// when `allow_old` is false (Release B), `old_name` is never read.
    pub fn auth_cookie(&self, new_name: &str, old_name: &str, allow_old: bool) -> AuthCookie {
        match self.cookie_state(new_name) {
            CookieState::Duplicate => AuthCookie::Duplicate,
            CookieState::Value(value) => AuthCookie::Value {
                value,
                from_legacy: false,
            },
            CookieState::Absent if allow_old => match self.cookie(old_name) {
                Some(value) => AuthCookie::Value {
                    value,
                    from_legacy: true,
                },
                None => AuthCookie::Absent,
            },
            CookieState::Absent => AuthCookie::Absent,
        }
    }

    pub fn session_cookie(&self, allow_old: bool) -> AuthCookie {
        self.auth_cookie(SESSION_COOKIE, LEGACY_SESSION_COOKIE, allow_old)
    }

    pub fn csrf_cookie(&self, allow_old: bool) -> AuthCookie {
        self.auth_cookie(CSRF_COOKIE, LEGACY_CSRF_COOKIE, allow_old)
    }
}

/// Looks up `wanted` across all `;`-separated pairs in `header`.
/// Exact name match after JS-space trim; refuses duplicates (count >= 2).
pub fn cookie_state(header: &str, wanted: &str) -> CookieState {
    let mut found: Option<&str> = None;
    let mut count = 0usize;
    for part in header.split(';') {
        let Some(i) = part.find('=') else { continue };
        if i == 0 {
            continue;
        }
        let (Some(name), Some(raw)) = (part.get(..i), part.get(i + 1..)) else {
            continue;
        };
        if name.trim_matches(js::is_space) == wanted {
            count += 1;
            if count > 1 {
                return CookieState::Duplicate;
            }
            found = Some(raw);
        }
    }
    match found {
        None => CookieState::Absent,
        Some(raw) => {
            CookieState::Value(js::decode_uri_component(raw).unwrap_or_else(|| raw.to_string()))
        }
    }
}

/// core auth.cjs `parseCookies`: split on `;`, the first `=` separates; the name is trimmed, the
/// value is not; `decodeURIComponent`, keeping the raw value where it throws; later names win.
/// `__proto__` is never an own key of the JS object (assigning a string to it is a no-op).
pub fn parse_cookies(header: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for part in header.split(';') {
        let Some(i) = part.find('=') else { continue };
        if i == 0 {
            continue;
        }
        let (Some(name), Some(raw)) = (part.get(..i), part.get(i + 1..)) else {
            continue;
        };
        let name = name.trim_matches(js::is_space);
        if name == "__proto__" {
            continue;
        }
        let value = js::decode_uri_component(raw).unwrap_or_else(|| raw.to_string());
        out.insert(name.to_string(), value);
    }
    out
}

/// One cookie of [`parse_cookies`] without building the whole map.
pub fn cookie_value(header: &str, wanted: &str) -> Option<String> {
    let mut found = None;
    for part in header.split(';') {
        let Some(i) = part.find('=') else { continue };
        if i == 0 {
            continue;
        }
        let (Some(name), Some(raw)) = (part.get(..i), part.get(i + 1..)) else {
            continue;
        };
        if name.trim_matches(js::is_space) == wanted {
            found = Some(raw);
        }
    }
    found.map(|raw| js::decode_uri_component(raw).unwrap_or_else(|| raw.to_string()))
}

/// False only when no identity source can match, so the gate's answer is 401 without a store
/// read: no non-empty session cookie (new, or legacy when `allow_old` is true) and no
/// Authorization header.
pub fn could_authenticate_with(creds: &Creds, allow_old: bool) -> bool {
    let has_cookie = matches!(
        creds.session_cookie(allow_old),
        AuthCookie::Value { ref value, .. } if !value.is_empty()
    );
    has_cookie
        || creds
            .authorization
            .as_deref()
            .is_some_and(|a| !a.is_empty())
}

/// [`could_authenticate_with`] with legacy names allowed.
pub fn could_authenticate(creds: &Creds) -> bool {
    could_authenticate_with(creds, true)
}

/// Any `;` part whose name (before the first `=`, trimmed) is one of the active session or CSRF
/// cookies: `__Host-noevia_*`, plus legacy `cowork_*` when `allow_old` is true.
pub fn has_session_cookie_with(creds: &Creds, allow_old: bool) -> bool {
    creds
        .cookie
        .as_deref()
        .unwrap_or("")
        .split(';')
        .any(|part| {
            let name = part
                .split('=')
                .next()
                .unwrap_or("")
                .trim_matches(js::is_space);
            matches!(name, SESSION_COOKIE | CSRF_COOKIE)
                || (allow_old && matches!(name, LEGACY_SESSION_COOKIE | LEGACY_CSRF_COOKIE))
        })
}

/// [`has_session_cookie_with`] with legacy names allowed.
pub fn has_session_cookie(creds: &Creds) -> bool {
    has_session_cookie_with(creds, true)
}

/// True when the request carries either legacy cookie name (`cowork_session` or `cowork_csrf`).
pub fn has_legacy_auth_cookie(creds: &Creds) -> bool {
    creds
        .cookie
        .as_deref()
        .unwrap_or("")
        .split(';')
        .any(|part| {
            let name = part
                .split('=')
                .next()
                .unwrap_or("")
                .trim_matches(js::is_space);
            matches!(name, LEGACY_SESSION_COOKIE | LEGACY_CSRF_COOKIE)
        })
}

/// device-auth.cjs `ACCESS_PREFIX`.
pub const ACCESS_PREFIX: &str = "nva_";

/// `/^Bearer\s+(\S+)\s*$/i`'s token, whatever it starts with; `""` when the header is not that shape.
fn bearer_value(creds: &Creds) -> &str {
    let header = creds.authorization.as_deref().unwrap_or("");
    let Some(rest) = js::strip_prefix_ci(header, "Bearer") else {
        return "";
    };
    let after = js::trim_start(rest);
    if after.len() == rest.len() {
        return ""; // \s+ needs at least one
    }
    let end = after.find(js::is_space).unwrap_or(after.len());
    let (token, tail) = after.split_at(end);
    if token.is_empty() || !tail.chars().all(js::is_space) {
        return "";
    }
    token
}

/// device-auth.cjs `bearerToken`: `/^Bearer\s+(\S+)\s*$/i`, and only when the token starts with
/// `nva_`; else `""`.
pub fn bearer_token(creds: &Creds) -> &str {
    let token = bearer_value(creds);
    if token.starts_with(ACCESS_PREFIX) {
        token
    } else {
        ""
    }
}

/// Prefix of a service token (the n8n node's dedicated, scoped credential). Node's `bearerToken` only
/// reads `nva_` tokens, so Node never honours one of these: a service token is the Rust front's alone.
pub const SERVICE_PREFIX: &str = "nvs_";

/// A service token in the `Authorization` header (same shape as [`bearer_token`], `nvs_` prefix).
pub fn service_bearer_token(creds: &Creds) -> Option<&str> {
    Some(bearer_value(creds)).filter(|t| t.starts_with(SERVICE_PREFIX))
}

/// auth.cjs's legacy bearer: `String(req.headers.authorization || '').replace(/^Bearer\s+/i, '')`.
pub fn legacy_supplied(creds: &Creds) -> &str {
    let header = creds.authorization.as_deref().unwrap_or("");
    match js::strip_prefix_ci(header, "Bearer") {
        Some(rest) => {
            let after = js::trim_start(rest);
            if after.len() == rest.len() {
                header
            } else {
                after
            }
        }
        None => header,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn auth(v: &str) -> Creds {
        Creds {
            authorization: Some(v.to_string()),
            ..Creds::default()
        }
    }

    #[test]
    fn could_authenticate_needs_a_session_cookie_or_authorization() {
        let cookie = |v: &str| Creds {
            cookie: Some(v.to_string()),
            ..Creds::default()
        };
        assert!(!could_authenticate(&Creds::default()));
        assert!(!could_authenticate(&auth("")));
        assert!(!could_authenticate(&cookie("cowork_csrf=x; theme=dark")));
        assert!(!could_authenticate(&cookie("cowork_session=")));
        assert!(could_authenticate(&cookie(
            "theme=dark; cowork_session=abc"
        )));
        assert!(could_authenticate(&auth("Bearer nva_x")));
        assert!(could_authenticate(&auth("legacy-token")));
    }

    #[test]
    fn bearer_shapes() {
        assert_eq!(bearer_token(&auth("Bearer nva_x")), "nva_x");
        assert_eq!(bearer_token(&auth("bearer \t nva_x \u{a0}")), "nva_x");
        assert_eq!(bearer_token(&auth("Bearer nva_x y")), "");
        assert_eq!(bearer_token(&auth("Bearernva_x")), "");
        assert_eq!(bearer_token(&auth("Bearer nvr_x")), "");
        assert_eq!(bearer_token(&auth(" Bearer nva_x")), "");
        assert_eq!(legacy_supplied(&auth("Bearer  tok")), "tok");
        assert_eq!(legacy_supplied(&auth("Bearertok")), "Bearertok");
        assert_eq!(legacy_supplied(&auth("tok")), "tok");
        assert_eq!(legacy_supplied(&auth("Bearer Bearer tok")), "Bearer tok");
    }

    #[test]
    fn node_header_joining() {
        let h: Vec<(&str, &[u8])> = vec![
            ("Cookie", b"a=1"),
            ("authorization", b"Bearer first"),
            ("cookie", b"b=2"),
            ("Authorization", b"Bearer second"),
            ("origin", b"https://a"),
            ("Origin", b"https://b"),
            ("x-csrf-token", b"t\xe9"),
        ];
        let c = Creds::from_headers("POST", h);
        assert_eq!(c.cookie.as_deref(), Some("a=1; b=2"));
        assert_eq!(c.authorization.as_deref(), Some("Bearer first"));
        assert_eq!(c.origin.as_deref(), Some("https://a, https://b"));
        assert_eq!(c.csrf.as_deref(), Some("t\u{e9}"));
    }

    #[test]
    fn cookie_value_agrees_with_parse() {
        for h in [
            "a=1; a=2",
            " a =%41",
            "a",
            "=a; a=b=c",
            "__proto__=1; a=%",
            "a=%C3%A9;a",
        ] {
            let all = parse_cookies(h);
            assert_eq!(cookie_value(h, "a"), all.get("a").cloned(), "{h}");
        }
    }
}
