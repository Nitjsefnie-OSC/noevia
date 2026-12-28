//! Service tokens: the dedicated, revocable credentials of the n8n node and of the inbound gateway.
//!
//! A service token (`nvs_…`) is a device grant (`device_grants`, `device_tokens`; no schema of its
//! own) whose `client_name` is `service:<label>:<scope>+<scope>…`, scopes sorted and without repeats.
//! What it may do is the set of scopes it holds, and nothing else:
//!
//! | scope        | allows                                   |
//! |--------------|------------------------------------------|
//! | `chat`       | `POST /api/chat`                         |
//! | `agent`      | `POST /api/agents/runs`, `GET /api/inference/queue` (counts only) |
//! | `brain_read` | `GET /api/brain/pages/<name>`            |
//! | `inference`  | reserved: nothing generic (see below)    |
//! | `web_search` | `POST /api/web/search`, `POST /api/web/fetch`; held alone, read-only |
//! | `workspace:hermes` | `/app/hermes/` (a phone app); held alone, by an administrator |
//! | `workspace:novie` | Novie's own list of reads on a listener of its own (noevia-server `novie_door.rs`); held alone, by an administrator, and no route here |
//!
//! `inference` is for the inbound `/v1/*` gateway, which authorises itself with
//! [`verify_service_bearer`]; no generic route accepts it, so a service token gets 403 on every `/v1/*`
//! request until a gateway mounts itself (`GATEWAY_PREFIXES` in noevia-server's identity.rs). A
//! `client_name` with a missing, unknown or malformed scope part has NO scopes (deny all).
//!
//! The token itself is shown once, when an administrator issues it (server-account `service_tokens`);
//! only its digest is stored, exactly as for a device token.

use crate::identity::{Role, SERVICE_CLIENT_PREFIX};
use crate::js;
use crate::request::SERVICE_PREFIX;
use crate::upkeep::GRANT_TOUCH_MS;
use server_store::rusqlite::types::Value;
use server_store::{Store, Writer};

/// One thing a service token may be allowed to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    // Declared in name order: sorting scopes (the derived `Ord`) sorts them by name.
    Agent,
    BrainRead,
    Chat,
    /// Reserved for the inbound `/v1/*` gateway; grants nothing on the generic routes.
    Inference,
    /// The gateway's local-only form of `inference`: the same endpoints, but a cloud provider's models are neither
    /// listed nor reachable. Satisfies a check for `Inference`; holders are told apart by `ServiceTokenInfo::scopes`.
    InferenceLocal,
    /// The gateway's owner-class grant (default off): requests carrying this token are classified as
    /// `user` priority at the inference gate (activating and riding the sticky owner-session hold),
    /// rather than `agent`. Held beside `inference` or `inference:local`; only an administrator can
    /// mint one, and only an active administrator account may exercise it.
    InferenceOwner,
    /// The gateway's allow-swap grant (default off): a `local:` pin may name a model that is not loaded, which makes
    /// the engine swap (and flush its cache). Held beside `inference` or `inference:local`.
    InferenceSwap,
    /// Read-only web search and page fetch (`/api/web/search`, `/api/web/fetch`), held alone so an
    /// isolated assistant (e.g. Hermes) can look up public pages under its account's web policy and
    /// Noevia's Diary egress gate without reaching chat, brain, diary or admin routes.
    WebSearch,
    /// A native app's sign-in to the embedded Hermes workspace (`/app/hermes/`, noevia-server
    /// `workspace_token.rs`). No generic route or gateway accepts it, it is never held beside another
    /// scope, and only an active administrator account may exercise it.
    WorkspaceHermes,
    /// Novie's reads of one account's projects (noevia-server `novie_door.rs`), on a listener of its own.
    /// No generic route, gateway or workspace accepts it, it is never held beside another scope, and only
    /// an active administrator account may exercise it.
    WorkspaceNovie,
}

impl Scope {
    pub const ALL: [Scope; 10] = [
        Scope::Agent,
        Scope::BrainRead,
        Scope::Chat,
        Scope::Inference,
        Scope::InferenceLocal,
        Scope::InferenceOwner,
        Scope::InferenceSwap,
        Scope::WebSearch,
        Scope::WorkspaceHermes,
        Scope::WorkspaceNovie,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Chat => "chat",
            Scope::Agent => "agent",
            Scope::BrainRead => "brain_read",
            Scope::Inference => "inference",
            Scope::InferenceLocal => "inference:local",
            Scope::InferenceOwner => "inference:owner",
            Scope::InferenceSwap => "inference:swap",
            Scope::WebSearch => "web_search",
            Scope::WorkspaceHermes => "workspace:hermes",
            Scope::WorkspaceNovie => "workspace:novie",
        }
    }

    pub fn parse(s: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// `[a-z0-9-]{1,32}`.
pub fn label_ok(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// The `client_name` of a service grant: `service:<label>:<scopes>`, scopes sorted by name and deduped.
pub fn client_name(label: &str, scopes: &[Scope]) -> String {
    let mut names: Vec<&str> = scopes.iter().map(|s| s.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    format!("{SERVICE_CLIENT_PREFIX}{label}:{}", names.join("+"))
}

/// What a service grant's `client_name` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceName {
    pub label: String,
    /// Sorted, no repeats. Empty for a name whose scope part is missing, unknown or malformed.
    pub scopes: Vec<Scope>,
}

/// `None` unless `name` starts with `service:`.
pub fn parse_client_name(name: &str) -> Option<ServiceName> {
    let rest = name.strip_prefix(SERVICE_CLIENT_PREFIX)?;
    let (label, scopes) = match rest.split_once(':') {
        Some((label, part)) if label_ok(label) => {
            let parsed: Option<Vec<Scope>> = part.split('+').map(Scope::parse).collect();
            (label, parsed.unwrap_or_default())
        }
        Some((label, _)) => (label, Vec::new()),
        None => (rest, Vec::new()),
    };
    let mut scopes = scopes;
    scopes.sort_unstable();
    scopes.dedup();
    // Standalone scopes are a whole token of their own: a name that holds one beside anything else
    // holds nothing.
    let alone = [
        Scope::WorkspaceHermes,
        Scope::WorkspaceNovie,
        Scope::WebSearch,
    ];
    if alone.iter().any(|s| scopes.contains(s)) && scopes.len() != 1 {
        scopes.clear();
    }
    Some(ServiceName {
        label: label.to_string(),
        scopes,
    })
}

/// The scope a generic route needs: `POST /api/chat`, `POST /api/agents/runs`, `GET /api/inference/queue`,
/// `GET /api/brain/pages/<name>`. `pathname` is the WHATWG-parsed path Node routes on; the match is
/// exact (no prefix, no trailing slash, no other method: HEAD is not GET here), and a page name must not
/// carry a `.`/`..`/empty segment, a backslash, or a percent-encoded slash, backslash or dot-segment.
/// `None` for every other request, `/v1/*` included.
pub fn route_scope(method: &str, pathname: &str) -> Option<Scope> {
    match method {
        "POST" => match pathname {
            "/api/chat" => Some(Scope::Chat),
            "/api/agents/runs" => Some(Scope::Agent),
            "/api/web/search" | "/api/web/fetch" => Some(Scope::WebSearch),
            _ => None,
        },
        "GET" => match pathname {
            // The gate queue as global counts: agents poll it to yield to people.
            "/api/inference/queue" => Some(Scope::Agent),
            _ => pathname
                .strip_prefix("/api/brain/pages/")
                .filter(|name| brain_page_ok(name))
                .map(|_| Scope::BrainRead),
        },
        _ => None,
    }
}

/// Whether a token holding `scopes` may make this request.
pub fn allows(scopes: &[Scope], method: &str, pathname: &str) -> bool {
    route_scope(method, pathname).is_some_and(|needed| scopes.contains(&needed))
}

fn brain_page_ok(name: &str) -> bool {
    !name.is_empty()
        && name.split('/').all(|seg| {
            !seg.is_empty()
                && js::decode_uri_component(seg).is_some_and(|d| {
                    d != "."
                        && d != ".."
                        && !d.contains(['/', '\\'])
                        && !d.chars().any(char::is_control)
                })
        })
}

/// What [`verify_service_bearer`] found: the grant a good token belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceTokenInfo {
    /// The grant's id (what `DELETE /api/admin/service-tokens/<id>` takes).
    pub token_id: String,
    /// The label the administrator gave it.
    pub name: String,
    /// The account it acts as (its usage and limits are that account's).
    pub user_id: String,
    /// The account's current role from `users.role`.
    pub account_role: Role,
    pub scopes: Vec<Scope>,
}

impl ServiceTokenInfo {
    /// Whether this token carries the owner-priority gateway grant for an active administrator.
    /// Derived solely from the stored token record and account role, never from client headers.
    pub fn is_owner_inference(&self) -> bool {
        self.account_role == Role::Admin
            && self.scopes.contains(&Scope::InferenceOwner)
            && (self.scopes.contains(&Scope::Inference)
                || self.scopes.contains(&Scope::InferenceLocal))
    }
}

/// Why [`verify_service_bearer`] refused. Answer [`status`](Self::status): every 403 shares one body
/// (`{"error":"forbidden"}`) and says nothing of which it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceTokenDenied {
    /// No token was presented.
    Missing,
    /// Not a service token, or no such token (unknown, malformed, or its grant was revoked and deleted).
    Invalid,
    /// A good token that lacks the scope asked for.
    WrongScope,
    /// A good token whose account has been disabled.
    Revoked,
    /// A good token past its expiry.
    Expired,
    /// The store could not be read or written: 503, never accepted.
    Unavailable,
}

impl ServiceTokenDenied {
    pub fn status(self) -> u16 {
        match self {
            ServiceTokenDenied::Missing | ServiceTokenDenied::Invalid => 401,
            ServiceTokenDenied::WrongScope
            | ServiceTokenDenied::Revoked
            | ServiceTokenDenied::Expired => 403,
            ServiceTokenDenied::Unavailable => 503,
        }
    }
}

fn gt(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| a > b)
}

/// Far-future sentinel stored in `device_grants.expires_at` and `device_tokens.expires_at` for
/// non-expiring administrator service tokens (ECMAScript's maximum representable timestamp,
/// 275760-09-13T00:00:00Z). It satisfies the `INTEGER NOT NULL` schema without migration, stays
/// exact in IEEE 754 `f64` / JavaScript `Number` (`<= Number.MAX_SAFE_INTEGER`), remains a valid
/// JS `Date`, and is treated as non-expired by every SQL `expires_at>?` / `expires_at<=?` query
/// and every Rust or JS auth check.
pub const NEVER_EXPIRES_AT: i64 = 8_640_000_000_000_000;

/// Whether a stored `expires_at` millisecond timestamp represents a non-expiring token.
pub fn is_never_expiring(expires_at: i64) -> bool {
    expires_at >= NEVER_EXPIRES_AT
}

/// SQL (over the unaliased `device_grants` table) true for a REAL service grant: its name starts `service:` AND it
/// holds no refresh token. A grant made by the admin routes never has a refresh token; a device-flow grant always
/// does, so a native client that names itself `service:…` is no service grant to the 6-token limit, the listing,
/// the switch's revoke-all and the idle purge (it is purged and revoked like any other native sign-in).
pub const REAL_GRANT_SQL: &str = "(substr(device_grants.client_name,1,8)='service:' AND NOT EXISTS (SELECT 1 FROM device_tokens rt WHERE rt.grant_id=device_grants.id AND rt.kind='refresh'))";

/// The one function the inbound `/v1` gateway calls per request: whether `bearer` is a live service
/// token holding `required`. `bearer` is the token (`nvs_…`) or the whole `Authorization` value
/// (`Bearer nvs_…`).
///
/// The token is looked up on a reader connection (`store`) by its digest exactly as the auth layer looks up a
/// device token (the stored digest is compared again in constant time), so an unknown or invalid token never
/// reaches the writer's queue; only a token that passed takes `writer`, to move the grant's `last_used_at` moves to `now_ms` when the last
/// use is at least a minute old, and the token is never logged or returned. A grant that was revoked is
/// deleted, so it is `Invalid` (401), like any unknown token; `Revoked` is a live token whose account
/// has been disabled.
pub fn verify_service_bearer(
    store: &Store,
    writer: &Writer,
    bearer: &str,
    required: Scope,
    now_ms: i64,
) -> Result<ServiceTokenInfo, ServiceTokenDenied> {
    let presented = bearer.trim();
    if presented.eq_ignore_ascii_case("bearer") {
        return Err(ServiceTokenDenied::Missing);
    }
    let token = match presented.get(..7) {
        Some(head) if head.eq_ignore_ascii_case("bearer ") => presented[7..].trim(),
        _ => presented,
    };
    if token.is_empty() {
        return Err(ServiceTokenDenied::Missing);
    }
    if !token.starts_with(SERVICE_PREFIX)
        || token.len() > 200
        || token.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ServiceTokenDenied::Invalid);
    }
    let at = now_ms as f64;
    let digest = js::digest(token);
    // Everything is decided on a reader connection: an unknown or invalid token never reaches the writer's
    // queue. The writer is taken only to move `last_used_at` of a token that passed (at most once a minute).
    let verdict = store
        .read(|r| {
            let row = r.row(
                "SELECT t.token_hash, t.kind, t.expires_at, g.id, g.user_id, g.client_name, g.expires_at, g.last_used_at, u.disabled_at, u.id, u.role
                 FROM device_tokens t JOIN device_grants g ON g.id=t.grant_id LEFT JOIN users u ON u.id=g.user_id
                 WHERE t.token_hash=?1
                   AND NOT EXISTS (SELECT 1 FROM device_tokens rt WHERE rt.grant_id=g.id AND rt.kind='refresh')",
                [&digest],
                |row| {
                    Ok((
                        row.get::<_, Value>(0)?,
                        row.get::<_, Value>(1)?,
                        row.get::<_, Value>(2)?,
                        row.get::<_, Value>(3)?,
                        row.get::<_, Value>(4)?,
                        row.get::<_, Value>(5)?,
                        row.get::<_, Value>(6)?,
                        row.get::<_, Value>(7)?,
                        row.get::<_, Value>(8)?,
                        row.get::<_, Value>(9)?,
                        row.get::<_, Value>(10)?,
                    ))
                },
            )?;
            let Some((hash, kind, token_exp, grant, user, name, grant_exp, last_used, disabled, account, role)) =
                row
            else {
                return Ok(Err(ServiceTokenDenied::Invalid));
            };
            let same = {
                use subtle::ConstantTimeEq;
                js::text(&hash).is_some_and(|h| bool::from(h.as_bytes().ct_eq(digest.as_bytes())))
            };
            let (Some(grant), Some(user), Some(name)) =
                (js::text(&grant), js::text(&user), js::text(&name))
            else {
                return Ok(Err(ServiceTokenDenied::Invalid));
            };
            let Some(parsed) = parse_client_name(name) else {
                return Ok(Err(ServiceTokenDenied::Invalid));
            };
            if !same || js::text(&kind) != Some("access") {
                return Ok(Err(ServiceTokenDenied::Invalid));
            }
            if matches!(account, Value::Null) || js::truthy(&disabled) {
                return Ok(Err(ServiceTokenDenied::Revoked));
            }
            let Some(account_role) = Role::parse(&role) else {
                return Ok(Err(ServiceTokenDenied::Revoked));
            };
            if !gt(js::number(&token_exp), at) || !gt(js::number(&grant_exp), at) {
                return Ok(Err(ServiceTokenDenied::Expired));
            }
            let holds = parsed.scopes.contains(&required)
                || (required == Scope::Inference && parsed.scopes.contains(&Scope::InferenceLocal));
            if !holds {
                return Ok(Err(ServiceTokenDenied::WrongScope));
            }
            // Owner-class gateway and workspace tokens are valid only while their account is an admin.
            if (parsed.scopes.contains(&Scope::InferenceOwner)
                || parsed.scopes.contains(&Scope::WorkspaceHermes)
                || parsed.scopes.contains(&Scope::WorkspaceNovie))
                && account_role != Role::Admin
            {
                return Ok(Err(ServiceTokenDenied::WrongScope));
            }
            let touch = js::number(&last_used).is_some_and(|l| at - l >= GRANT_TOUCH_MS as f64);
            Ok(Ok((
                ServiceTokenInfo {
                    token_id: grant.to_string(),
                    name: parsed.label,
                    user_id: user.to_string(),
                    account_role,
                    scopes: parsed.scopes,
                },
                touch,
            )))
        })
        .map_err(|_| ServiceTokenDenied::Unavailable)??;
    let (info, touch) = verdict;
    if touch {
        // A failed touch never refuses a valid token.
        let _ = writer.write(|tx| {
            tx.execute(
                "UPDATE device_grants SET last_used_at=?1 WHERE id=?2",
                (now_ms, info.token_id.as_str()),
            )?;
            Ok(())
        });
    }
    Ok(info)
}

/// Whether some active administrator holds a live grant of `scope`.
pub fn any_live_admin_grant(
    store: &Store,
    scope: Scope,
    now_ms: i64,
) -> Result<bool, server_store::StoreError> {
    let sql = format!(
        "SELECT device_grants.client_name, device_grants.expires_at, u.role FROM device_grants JOIN users u ON u.id=device_grants.user_id WHERE u.disabled_at IS NULL AND {REAL_GRANT_SQL}"
    );
    store.read(|r| {
        let rows = r.rows(&sql, [], |row| {
            Ok((
                row.get::<_, Value>(0)?,
                row.get::<_, Value>(1)?,
                row.get::<_, Value>(2)?,
            ))
        })?;
        Ok(rows.iter().any(|(name, expires, role)| {
            gt(js::number(expires), now_ms as f64)
                && Role::parse(role) == Some(Role::Admin)
                && js::text(name)
                    .and_then(parse_client_name)
                    .is_some_and(|n| n.scopes.contains(&scope))
        }))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::identity::{Authenticator, Refusal};
    use crate::{AuthConfig, Creds};
    use server_store::rusqlite::Connection;
    use server_store::Store;

    const SCHEMA: &str = include_str!("../../server-store/tests/fixtures/node-schema.sql");
    const NOW: i64 = 1_800_000_000_000;
    const FAR: i64 = NOW + 86_400_000;

    struct Fx {
        _dir: tempfile::TempDir,
        node: Connection,
        writer: Writer,
        store: Store,
    }

    fn grant(node: &Connection, id: &str, user: &str, name: &str, token: &str, exp: i64) {
        node.execute(
            "INSERT INTO device_grants VALUES(?1,?2,?3,1,?4,?5,'ip','ua')",
            (id, user, name, NOW - 3 * 60_000, exp),
        )
        .unwrap();
        node.execute(
            "INSERT INTO device_tokens VALUES(?1,?2,'access',1,?3,NULL,NULL)",
            (js::digest(token), id, exp),
        )
        .unwrap();
    }

    fn fixture() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let node = Connection::open(server_store::db_path(dir.path())).unwrap();
        node.execute_batch(SCHEMA).unwrap();
        node.execute_batch(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES('u1','A','a','A','admin','x','w1',1,1);
             INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,disabled_at,created_at,updated_at) VALUES('u2','B','b','B','member','x','w2',5,1,1);
             INSERT INTO user_features(user_id,diary_enabled,updated_at) VALUES('u1',1,1);",
        )
        .unwrap();
        grant(&node, "g-chat", "u1", "service:n8n:chat", "nvs_chat", FAR);
        grant(
            &node,
            "g-all",
            "u1",
            "service:n8n-all:agent+brain_read+chat",
            "nvs_all",
            FAR,
        );
        grant(&node, "g-inf", "u1", "service:gw:inference", "nvs_inf", FAR);
        grant(&node, "g-old", "u1", "service:old:chat", "nvs_old", NOW - 1);
        grant(&node, "g-off", "u2", "service:off:chat", "nvs_off", FAR);
        grant(&node, "g-bare", "u1", "service:bare", "nvs_bare", FAR);
        grant(
            &node,
            "g-bad",
            "u1",
            "service:bad:chat+bogus",
            "nvs_bad",
            FAR,
        );
        grant(&node, "g-dev", "u1", "Mac", "nvs_notservice", FAR);
        grant(&node, "g-nva", "u1", "Mac", "nva_dev", FAR);
        grant(&node, "g-nvasvc", "u1", "service:dev:chat", "nva_svc", FAR);
        let writer = Writer::open(dir.path(), server_store::RustAuth::owned()).unwrap();
        let store = Store::open(dir.path()).unwrap();
        Fx {
            _dir: dir,
            node,
            writer,
            store,
        }
    }

    fn auth(native: bool) -> Authenticator {
        Authenticator::new(AuthConfig {
            public_origin: String::new(),
            additional_origins: vec![],
            legacy_token: String::new(),
            legacy_compat: false,
            trust_proxy: true,
            native_client_auth_env: Some(native),
            origin_from_settings: false,
            old_cookie_names: true,
        })
    }

    fn creds(method: &str, bearer: Option<&str>, cookie: Option<&str>) -> Creds {
        Creds {
            authorization: bearer.map(|b| format!("Bearer {b}")),
            cookie: cookie.map(str::to_string),
            method: method.into(),
            ..Creds::default()
        }
    }

    fn verify(f: &Fx, bearer: &str, scope: Scope) -> Result<ServiceTokenInfo, ServiceTokenDenied> {
        verify_service_bearer(&f.store, &f.writer, bearer, scope, NOW)
    }

    #[test]
    fn a_client_name_is_sorted_scopes_and_anything_malformed_holds_none() {
        assert_eq!(
            client_name(
                "n8n",
                &[Scope::Chat, Scope::BrainRead, Scope::Chat, Scope::Agent]
            ),
            "service:n8n:agent+brain_read+chat"
        );
        let all = parse_client_name("service:n8n:chat+agent+brain_read").unwrap();
        assert_eq!(all.label, "n8n");
        assert_eq!(all.scopes, [Scope::Agent, Scope::BrainRead, Scope::Chat]);
        assert_eq!(
            parse_client_name("service:x:inference").unwrap().scopes,
            [Scope::Inference]
        );
        assert_eq!(parse_client_name("Mac"), None);
        for bad in [
            "service:n8n",
            "service:n8n:",
            "service:n8n:chat+",
            "service:n8n:chat++agent",
            "service:n8n:chat+bogus",
            "service:n8n:CHAT",
            "service:N8N:chat",
            "service::chat",
            "service:a:b:chat",
            "service:",
        ] {
            let parsed = parse_client_name(bad).unwrap();
            assert!(parsed.scopes.is_empty(), "{bad}");
        }
        assert!(label_ok("a-1") && !label_ok("") && !label_ok("A") && !label_ok(&"a".repeat(33)));
    }

    #[test]
    fn the_workspace_scope_is_held_alone_by_an_admin_and_opens_no_route() {
        let f = fixture();
        grant(
            &f.node,
            "g-ws",
            "u1",
            "service:phone:workspace:hermes",
            "nvs_ws",
            FAR,
        );
        grant(
            &f.node,
            "g-mix",
            "u1",
            "service:mix:chat+workspace:hermes",
            "nvs_mix",
            FAR,
        );
        assert!(verify(&f, "nvs_ws", Scope::WorkspaceHermes).is_ok());
        for bad in ["nvs_mix", "nvs_all", "nvs_inf"] {
            assert_eq!(
                verify(&f, bad, Scope::WorkspaceHermes),
                Err(ServiceTokenDenied::WrongScope),
                "{bad}"
            );
        }
        assert_eq!(
            verify(&f, "nvs_mix", Scope::Chat),
            Err(ServiceTokenDenied::WrongScope)
        );
        assert_eq!(
            verify(&f, "nvs_ws", Scope::Inference),
            Err(ServiceTokenDenied::WrongScope)
        );
        for (m, p) in [("POST", "/api/chat"), ("GET", "/app/hermes/api/status")] {
            assert!(!allows(&[Scope::WorkspaceHermes], m, p), "{m} {p}");
        }
        assert!(any_live_admin_grant(&f.store, Scope::WorkspaceHermes, NOW).unwrap());
        assert!(!any_live_admin_grant(&f.store, Scope::WorkspaceHermes, FAR).unwrap());
        f.node
            .execute("UPDATE users SET role='member' WHERE id='u1'", [])
            .unwrap();
        assert_eq!(
            verify(&f, "nvs_ws", Scope::WorkspaceHermes),
            Err(ServiceTokenDenied::WrongScope)
        );
        assert!(!any_live_admin_grant(&f.store, Scope::WorkspaceHermes, NOW).unwrap());
    }

    #[test]
    fn novies_scope_is_held_alone_by_an_admin_and_opens_no_route() {
        let f = fixture();
        for (id, name, token) in [
            ("g-nd", "service:door:workspace:novie", "nvs_nd"),
            ("g-n2", "service:two:chat+workspace:novie", "nvs_n2"),
            (
                "g-n3",
                "service:ws:workspace:hermes+workspace:novie",
                "nvs_n3",
            ),
        ] {
            grant(&f.node, id, "u1", name, token, FAR);
        }
        let it = verify(&f, "nvs_nd", Scope::WorkspaceNovie).unwrap();
        assert_eq!(it.scopes, [Scope::WorkspaceNovie]);
        for scope in Scope::ALL {
            assert_eq!(
                verify(&f, "nvs_nd", scope).is_ok(),
                scope == Scope::WorkspaceNovie,
                "{scope:?}"
            );
            for mixed in ["nvs_n2", "nvs_n3"] {
                assert_eq!(
                    verify(&f, mixed, scope),
                    Err(ServiceTokenDenied::WrongScope),
                    "{mixed} {scope:?}"
                );
            }
        }
        for other in ["nvs_all", "nvs_inf", "nvs_chat"] {
            assert_eq!(
                verify(&f, other, Scope::WorkspaceNovie),
                Err(ServiceTokenDenied::WrongScope)
            );
        }
        for m in ["GET", "POST", "HEAD"] {
            for p in [
                "/api/novie/v1/projects",
                "/api/novie-door",
                "/api/workspace",
                "/app/hermes/api/status",
                "/v1/models",
            ] {
                assert!(!allows(&[Scope::WorkspaceNovie], m, p), "{m} {p}");
            }
        }
        f.node
            .execute("UPDATE users SET role='member' WHERE id='u1'", [])
            .unwrap();
        assert_eq!(
            verify(&f, "nvs_nd", Scope::WorkspaceNovie),
            Err(ServiceTokenDenied::WrongScope)
        );
    }

    #[test]
    fn the_queue_read_is_get_only_exact_and_agent_scoped() {
        assert_eq!(
            route_scope("GET", "/api/inference/queue"),
            Some(Scope::Agent)
        );
        for (m, p) in [
            ("POST", "/api/inference/queue"),
            ("HEAD", "/api/inference/queue"),
            ("GET", "/api/inference/queue/"),
            ("GET", "/api/inference/queue/x"),
            ("GET", "/api/inference/Queue"),
            ("GET", "/api/inference"),
        ] {
            assert_eq!(route_scope(m, p), None, "{m} {p}");
        }
        assert!(allows(&[Scope::Agent], "GET", "/api/inference/queue"));
        for held in [Scope::Chat, Scope::BrainRead, Scope::Inference] {
            assert!(!allows(&[held], "GET", "/api/inference/queue"), "{held:?}");
        }
    }

    #[test]
    fn each_route_needs_exactly_its_own_scope() {
        use Scope::*;
        let routes = [
            ("POST", "/api/chat", Chat),
            ("POST", "/api/agents/runs", Agent),
            ("GET", "/api/inference/queue", Agent),
            ("GET", "/api/brain/pages/Garden", BrainRead),
            ("GET", "/api/brain/pages/Plants/Tomato%20beds", BrainRead),
        ];
        for (m, p, needed) in routes {
            assert_eq!(route_scope(m, p), Some(needed), "{m} {p}");
            for held in Scope::ALL {
                assert_eq!(allows(&[held], m, p), held == needed, "{m} {p} {held:?}");
            }
            assert!(allows(&[Chat, Agent, BrainRead], m, p));
            assert!(!allows(&[], m, p));
        }
        for p in ["/api/web/search", "/api/web/fetch"] {
            assert_eq!(route_scope("POST", p), Some(WebSearch), "POST {p}");
            for held in Scope::ALL {
                assert_eq!(
                    allows(&[held], "POST", p),
                    held == WebSearch,
                    "POST {p} {held:?}"
                );
            }
            for m in ["GET", "HEAD", "PUT", "DELETE"] {
                assert_eq!(route_scope(m, p), None, "{m} {p}");
                assert!(!allows(&[WebSearch], m, p), "{m} {p}");
            }
        }
        // WebSearch is standalone: combined with another scope it yields no scopes.
        assert_eq!(
            parse_client_name("service:hermes-web:web_search")
                .unwrap()
                .scopes,
            vec![WebSearch]
        );
        assert!(parse_client_name("service:mix:chat+web_search")
            .unwrap()
            .scopes
            .is_empty());
        // Inference alone allows nothing generic.
        for p in ["/v1/chat/completions", "/v1/models", "/v1/embeddings"] {
            for m in ["GET", "POST"] {
                assert!(!allows(&Scope::ALL, m, p), "{m} {p}");
            }
        }
    }

    #[test]
    fn nothing_else_matches_not_a_prefix_a_trailing_slash_a_method_or_a_trick() {
        for (m, p) in [
            ("GET", "/api/chat"),
            ("HEAD", "/api/brain/pages/x"),
            ("POST", "/api/brain/pages/x"),
            ("PUT", "/api/chat"),
            ("DELETE", "/api/agents/runs"),
            ("OPTIONS", "/api/chat"),
            ("post", "/api/chat"),
            ("POST", "/api/chat/"),
            ("POST", "/api/chat/x"),
            ("POST", "/api/chatx"),
            ("POST", "/api/agents/runs/"),
            ("POST", "/api/agents/runs/abc/cancel"),
            ("GET", "/api/agents/runs"),
            ("GET", "/api/brain/pages"),
            ("GET", "/api/brain/pages/"),
            ("GET", "/api/brain/pages//x"),
            ("GET", "/api/brain/pages/x/"),
            ("GET", "/api/brain/pages/../admin"),
            ("GET", "/api/brain/pages/%2e%2e/admin"),
            ("GET", "/api/brain/pages/%2E%2e"),
            ("GET", "/api/brain/pages/a/./b"),
            ("GET", "/api/brain/pages/a%2fb"),
            ("GET", "/api/brain/pages/a%5Cb"),
            ("GET", "/api/brain/pages/a\\b"),
            ("GET", "/api/brain/pages/%zz"),
            ("GET", "/api/brain/pages/a%00b"),
            ("GET", "/api/brain/pagesx/a"),
            ("GET", "/api/brain/status"),
            ("POST", "/api/chat%2f..%2fadmin"),
            ("POST", "/api/chat/../admin"),
            ("POST", "//api/chat"),
            ("POST", "/api/admin/service-tokens"),
            ("GET", "/api/admin/service-tokens"),
            ("GET", "/api/admin/users"),
            ("GET", "/api/diary"),
            ("POST", "/api/diary/local-exchange"),
            ("GET", "/api/auth/devices"),
            ("GET", "/api/profile"),
            ("GET", "/api/projects"),
            ("GET", "/api/settings"),
            ("GET", "/api/x"),
            ("POST", "/"),
            ("GET", "/app/n8n/"),
        ] {
            assert_eq!(route_scope(m, p), None, "{m} {p}");
            assert!(!allows(&Scope::ALL, m, p), "{m} {p}");
        }
    }

    #[test]
    fn a_good_token_names_its_grant_label_account_and_scopes() {
        let f = fixture();
        let info = verify(&f, "nvs_all", Scope::BrainRead).unwrap();
        assert_eq!(
            info,
            ServiceTokenInfo {
                token_id: "g-all".into(),
                name: "n8n-all".into(),
                user_id: "u1".into(),
                account_role: Role::Admin,
                scopes: vec![Scope::Agent, Scope::BrainRead, Scope::Chat],
            }
        );
        // The whole Authorization value is accepted too, in any case.
        assert!(verify(&f, "Bearer nvs_all", Scope::Chat).is_ok());
        assert!(verify(&f, "  bearer   nvs_all ", Scope::Chat).is_ok());
        assert!(verify(&f, "nvs_inf", Scope::Inference).is_ok());
    }

    #[test]
    fn every_failure_is_its_own_typed_denial_with_the_right_status() {
        let f = fixture();
        assert_eq!(
            verify(&f, "", Scope::Chat),
            Err(ServiceTokenDenied::Missing)
        );
        assert_eq!(
            verify(&f, "  ", Scope::Chat),
            Err(ServiceTokenDenied::Missing)
        );
        assert_eq!(
            verify(&f, "Bearer ", Scope::Chat),
            Err(ServiceTokenDenied::Missing)
        );
        // Malformed: not a service token, an ordinary device token, spaces, control characters, too long.
        for bad in [
            "nva_dev",
            "nvr_x",
            "abc",
            "Bearer nva_dev",
            "nvs_a b",
            "nvs_a\u{0}b",
            &format!("nvs_{}", "a".repeat(300)),
        ] {
            assert_eq!(
                verify(&f, bad, Scope::Chat),
                Err(ServiceTokenDenied::Invalid),
                "{bad:?}"
            );
        }
        // Unknown; and a token with the right prefix on a grant that is no service grant.
        assert_eq!(
            verify(&f, "nvs_nobody", Scope::Chat),
            Err(ServiceTokenDenied::Invalid)
        );
        assert_eq!(
            verify(&f, "nvs_notservice", Scope::Chat),
            Err(ServiceTokenDenied::Invalid)
        );
        // Revoked: the grant is deleted, so the token is unknown now.
        assert!(verify(&f, "nvs_chat", Scope::Chat).is_ok());
        f.node
            .execute("DELETE FROM device_grants WHERE id='g-chat'", [])
            .unwrap();
        assert_eq!(
            verify(&f, "nvs_chat", Scope::Chat),
            Err(ServiceTokenDenied::Invalid)
        );
        // Revoked with the account: a live token whose account was disabled.
        assert_eq!(
            verify(&f, "nvs_off", Scope::Chat),
            Err(ServiceTokenDenied::Revoked)
        );
        // Expired.
        assert_eq!(
            verify(&f, "nvs_old", Scope::Chat),
            Err(ServiceTokenDenied::Expired)
        );
        // Wrong scope, whatever the scope held.
        assert_eq!(
            verify(&f, "nvs_all", Scope::Inference),
            Err(ServiceTokenDenied::WrongScope)
        );
        assert_eq!(
            verify(&f, "nvs_inf", Scope::Chat),
            Err(ServiceTokenDenied::WrongScope)
        );
        // A name with no or malformed scopes holds none.
        assert_eq!(
            verify(&f, "nvs_bare", Scope::Chat),
            Err(ServiceTokenDenied::WrongScope)
        );
        assert_eq!(
            verify(&f, "nvs_bad", Scope::Chat),
            Err(ServiceTokenDenied::WrongScope)
        );
        for (denied, status) in [
            (ServiceTokenDenied::Missing, 401),
            (ServiceTokenDenied::Invalid, 401),
            (ServiceTokenDenied::WrongScope, 403),
            (ServiceTokenDenied::Revoked, 403),
            (ServiceTokenDenied::Expired, 403),
            (ServiceTokenDenied::Unavailable, 503),
        ] {
            assert_eq!(denied.status(), status);
        }
    }

    #[test]
    fn a_token_with_only_chat_is_the_wrong_scope_for_inference() {
        let f = fixture();
        f.node
            .execute(
                "UPDATE device_grants SET client_name='service:chat-only:chat' WHERE id='g-inf'",
                [],
            )
            .unwrap();
        assert_eq!(
            verify(&f, "nvs_inf", Scope::Inference),
            Err(ServiceTokenDenied::WrongScope)
        );
        assert!(verify(&f, "nvs_inf", Scope::Chat).is_ok());
    }

    #[test]
    fn a_use_moves_last_used_at_once_a_minute() {
        let f = fixture();
        let used = |id: &str| -> i64 {
            f.node
                .query_row(
                    "SELECT last_used_at FROM device_grants WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(used("g-chat"), NOW - 3 * 60_000);
        verify(&f, "nvs_chat", Scope::Chat).unwrap();
        assert_eq!(used("g-chat"), NOW);
        verify_service_bearer(&f.store, &f.writer, "nvs_chat", Scope::Chat, NOW + 30_000).unwrap();
        assert_eq!(used("g-chat"), NOW, "not again within a minute");
        verify_service_bearer(&f.store, &f.writer, "nvs_chat", Scope::Chat, NOW + 60_000).unwrap();
        assert_eq!(used("g-chat"), NOW + 60_000);
        // A refusal touches nothing.
        let before = used("g-all");
        let _ = verify(&f, "nvs_all", Scope::Inference);
        assert_eq!(used("g-all"), before);
    }

    #[test]
    fn a_service_token_is_honoured_with_the_switch_off_and_a_device_token_still_is_not() {
        let f = fixture();
        let a = auth(false);
        let gate = |c: &Creds, p: &str| a.gate(&f.store, c, p, NOW).unwrap();
        let id = gate(&creds("POST", Some("nvs_chat"), None), "/api/chat").unwrap();
        assert!(id.is_service() && id.is_device());
        assert_eq!(id.user.id, "u1");
        assert_eq!(id.service_scopes(), Some(vec![Scope::Chat]));
        // The Diary is off for a service identity whatever the account's own setting.
        assert!(!id.user.diary_enabled);
        // The same account's ordinary device token: unchanged, refused while the switch is off.
        assert_eq!(
            gate(&creds("POST", Some("nva_dev"), None), "/api/chat").unwrap_err(),
            Refusal::Unauthorized
        );
        // Switch on: the ordinary token works as before, and is no service identity.
        let on = auth(true);
        let id = on
            .gate(
                &f.store,
                &creds("POST", Some("nva_dev"), None),
                "/api/chat",
                NOW,
            )
            .unwrap()
            .unwrap();
        assert!(id.is_device() && !id.is_service() && id.service_scopes().is_none());
        assert!(id.user.diary_enabled);
        assert!(on
            .gate(
                &f.store,
                &creds("GET", Some("nva_dev"), None),
                "/api/profile/app-passwords",
                NOW
            )
            .unwrap()
            .is_err());
        // A device-flow grant that is merely NAMED `service:…` is restricted too (the safe direction).
        let id = on
            .gate(
                &f.store,
                &creds("POST", Some("nva_svc"), None),
                "/api/chat",
                NOW,
            )
            .unwrap()
            .unwrap();
        assert!(id.is_service());
        assert_eq!(
            on.gate(
                &f.store,
                &creds("GET", Some("nva_svc"), None),
                "/api/profile",
                NOW
            )
            .unwrap()
            .unwrap_err(),
            Refusal::ServiceScope
        );
    }

    #[test]
    fn the_gate_lets_a_service_token_through_only_where_its_scopes_say() {
        let f = fixture();
        for native in [false, true] {
            let a = auth(native);
            let gate = |token: &str, m: &str, p: &str| {
                a.gate(&f.store, &creds(m, Some(token), None), p, NOW)
                    .unwrap()
                    .map(|_| ())
            };
            let calls = [
                ("POST", "/api/chat", Scope::Chat),
                ("POST", "/api/agents/runs", Scope::Agent),
                ("GET", "/api/inference/queue", Scope::Agent),
                ("GET", "/api/brain/pages/Garden", Scope::BrainRead),
            ];
            for (token, held) in [
                ("nvs_chat", vec![Scope::Chat]),
                ("nvs_all", vec![Scope::Agent, Scope::BrainRead, Scope::Chat]),
                ("nvs_inf", vec![Scope::Inference]),
                ("nvs_bare", vec![]),
                ("nvs_bad", vec![]),
            ] {
                for (m, p, needed) in calls {
                    let got = gate(token, m, p);
                    if held.contains(&needed) {
                        assert_eq!(got, Ok(()), "{token} {m} {p}");
                    } else {
                        assert_eq!(got, Err(Refusal::ServiceScope), "{token} {m} {p}");
                    }
                }
            }
            for (m, p) in [
                ("GET", "/api/admin/service-tokens"),
                ("POST", "/api/admin/service-tokens"),
                (
                    "DELETE",
                    "/api/admin/service-tokens/0123456789abcdef0123456789abcdef",
                ),
                ("GET", "/api/admin/users"),
                ("GET", "/api/diary/today"),
                ("GET", "/api/auth/devices"),
                ("GET", "/api/profile"),
                ("GET", "/api/projects"),
                ("GET", "/api/settings"),
                ("GET", "/api/x"),
                ("GET", "/v1/models"),
                ("POST", "/v1/chat/completions"),
                ("POST", "/v1/embeddings"),
                ("GET", "/api/chat"),
                ("HEAD", "/api/brain/pages/x"),
                ("POST", "/api/brain/pages/x"),
            ] {
                assert_eq!(gate("nvs_all", m, p), Err(Refusal::ServiceScope), "{m} {p}");
                assert_eq!(gate("nvs_inf", m, p), Err(Refusal::ServiceScope), "{m} {p}");
            }
        }
    }

    #[test]
    fn a_bad_service_token_is_never_anyone_and_never_falls_through() {
        let f = fixture();
        let a = auth(true);
        let who = |c: &Creds| a.authenticate(&f.store, c, NOW).unwrap();
        assert!(who(&creds("POST", Some("nvs_chat"), None)).is_some());
        for bad in ["nvs_old", "nvs_off", "nvs_nobody", "nvs_notservice"] {
            assert!(who(&creds("POST", Some(bad), None)).is_none(), "{bad}");
        }
        // A session cookie beside a service token is ambiguous: nobody.
        assert!(who(&creds("POST", Some("nvs_chat"), Some("cowork_session=x"))).is_none());
        // After the grant is deleted, the next call is unauthorized.
        f.node
            .execute("DELETE FROM device_grants WHERE id='g-chat'", [])
            .unwrap();
        assert_eq!(
            a.gate(
                &f.store,
                &creds("POST", Some("nvs_chat"), None),
                "/api/chat",
                NOW
            )
            .unwrap()
            .unwrap_err(),
            Refusal::Unauthorized
        );
    }

    #[test]
    fn owner_class_scope_requires_admin_and_inference_scope_and_is_denied_on_generic_routes() {
        let f = fixture();
        assert_eq!(Scope::parse("inference:owner"), Some(Scope::InferenceOwner));
        assert_eq!(Scope::InferenceOwner.as_str(), "inference:owner");
        assert_eq!(
            client_name(
                "hermes",
                &[
                    Scope::InferenceSwap,
                    Scope::InferenceOwner,
                    Scope::InferenceLocal,
                ]
            ),
            "service:hermes:inference:local+inference:owner+inference:swap"
        );
        // Active member account u3.
        f.node
            .execute(
                "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES('u3','C','c','C','member','x','w3',1,1)",
                [],
            )
            .unwrap();
        grant(
            &f.node,
            "g-owner-full",
            "u1",
            "service:owner-full:inference+inference:owner",
            "nvs_owner_full",
            FAR,
        );
        grant(
            &f.node,
            "g-owner-local",
            "u1",
            "service:owner-local:inference:local+inference:owner",
            "nvs_owner_local",
            FAR,
        );
        grant(
            &f.node,
            "g-owner-bare",
            "u1",
            "service:owner-bare:inference:owner",
            "nvs_owner_bare",
            FAR,
        );
        grant(
            &f.node,
            "g-owner-member",
            "u3",
            "service:owner-member:inference+inference:owner",
            "nvs_owner_member",
            FAR,
        );
        // A device-flow grant (carries a refresh token) cannot spoof a service token.
        grant(
            &f.node,
            "g-owner-dev",
            "u1",
            "service:owner-dev:inference+inference:owner",
            "nvs_owner_dev",
            FAR,
        );
        f.node
            .execute(
                "INSERT INTO device_tokens VALUES(?1,'g-owner-dev','refresh',1,?2,NULL,NULL)",
                (js::digest("nvr_owner_dev"), FAR),
            )
            .unwrap();

        let full = verify(&f, "nvs_owner_full", Scope::Inference).unwrap();
        assert!(full.is_owner_inference());
        assert_eq!(full.account_role, Role::Admin);
        let local = verify(&f, "nvs_owner_local", Scope::Inference).unwrap();
        assert!(local.is_owner_inference());
        let normal = verify(&f, "nvs_inf", Scope::Inference).unwrap();
        assert!(!normal.is_owner_inference());

        // Orphan inference:owner without inference / inference:local is denied.
        assert_eq!(
            verify(&f, "nvs_owner_bare", Scope::Inference),
            Err(ServiceTokenDenied::WrongScope)
        );
        // Member account holding inference:owner fails closed.
        assert_eq!(
            verify(&f, "nvs_owner_member", Scope::Inference),
            Err(ServiceTokenDenied::WrongScope)
        );
        // Device-flow grant with refresh token is refused as Invalid.
        assert_eq!(
            verify(&f, "nvs_owner_dev", Scope::Inference),
            Err(ServiceTokenDenied::Invalid)
        );

        // Generic routes deny an owner-class gateway token just like ordinary inference tokens.
        let a = auth(true);
        for (m, p) in [
            ("GET", "/api/admin/service-tokens"),
            ("POST", "/api/admin/service-tokens"),
            ("GET", "/api/diary/today"),
            ("POST", "/api/chat"),
            ("GET", "/api/brain/pages/Garden"),
            ("POST", "/v1/chat/completions"),
        ] {
            assert_eq!(
                a.gate(&f.store, &creds(m, Some("nvs_owner_full"), None), p, NOW)
                    .unwrap()
                    .unwrap_err(),
                Refusal::ServiceScope,
                "{m} {p}"
            );
        }
    }

    #[test]
    fn never_expiring_token_authenticates_far_in_future_and_dies_on_delete() {
        assert!(is_never_expiring(NEVER_EXPIRES_AT));
        assert!(!is_never_expiring(NOW + 90 * 86_400_000));
        assert_eq!((NEVER_EXPIRES_AT as f64) as i64, NEVER_EXPIRES_AT);

        let f = fixture();
        grant(
            &f.node,
            "g-never",
            "u1",
            "service:novie:brain_read+inference:local+inference:owner",
            "nvs_never_tok",
            NEVER_EXPIRES_AT,
        );

        let future = NOW + 100 * 365 * 86_400_000;
        let info = verify_service_bearer(
            &f.store,
            &f.writer,
            "Bearer nvs_never_tok",
            Scope::Inference,
            future,
        )
        .unwrap();
        assert_eq!(info.token_id, "g-never");
        assert_eq!(info.name, "novie");
        assert!(info.is_owner_inference());

        let touched: i64 = f
            .node
            .query_row(
                "SELECT last_used_at FROM device_grants WHERE id='g-never'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(touched, future);
        assert!(any_live_admin_grant(&f.store, Scope::InferenceOwner, future).unwrap());

        let a = auth(false);
        assert!(a
            .gate(
                &f.store,
                &creds("GET", Some("nvs_never_tok"), None),
                "/api/brain/pages/Home",
                future,
            )
            .unwrap()
            .is_ok());

        // Revoking removes the grant and immediately invalidates both auth paths.
        f.node
            .execute("DELETE FROM device_grants WHERE id='g-never'", [])
            .unwrap();
        assert_eq!(
            verify_service_bearer(
                &f.store,
                &f.writer,
                "Bearer nvs_never_tok",
                Scope::Inference,
                future,
            ),
            Err(ServiceTokenDenied::Invalid)
        );
        assert_eq!(
            a.gate(
                &f.store,
                &creds("GET", Some("nvs_never_tok"), None),
                "/api/brain/pages/Home",
                future,
            )
            .unwrap()
            .unwrap_err(),
            Refusal::Unauthorized
        );
    }
}
