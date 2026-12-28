//! `/api/admin/service-tokens`: the administrator's dedicated, revocable credential for the n8n node.
//!
//! A service token is a device grant (`device_grants`, `device_tokens`, same hashing as a device
//! access token) whose `client_name` is `service:<label>:<scopes>` (`server_auth::service`), with ONE
//! access token (`nvs_…`, no refresh token). server-auth restricts such a grant to the operations its
//! scopes name (`chat`: `POST /api/chat`, `agent`: `POST /api/agents/runs`, `brain_read`:
//! `GET /api/brain/pages/<name>`; `inference` is reserved and grants nothing here; `workspace:hermes`,
//! always alone, opens only `/app/hermes/`; `workspace:novie`, always alone, opens nothing on this listener and is made
//! only by a command on the server, `novie_key.rs`, never here), whether or not the
//! nativeClientAuth switch is on. Issuing, listing and revoking need an administrator's signed-in
//! browser session: not a device, service or legacy credential.
//!
//! Administrators may pass `"days": "never"` on `POST /api/admin/service-tokens` to mint a
//! non-expiring token (stored as `server_auth::service::NEVER_EXPIRES_AT` and reported as
//! `expiresAt: null, never: true`). Revocation via `DELETE` still takes effect immediately.
//!
//! `PATCH /api/admin/service-tokens/<id>` with the same `days` changes only when one of the caller's own
//! LIVE tokens ends: its digest, label and scopes stay, so whatever uses it keeps working. An ended
//! token stays ended (409), and the reply never holds the token.
//!
//! The token is returned once and never stored, logged or audited; only its digest is kept.

use crate::users::{audit, rows_js};
use crate::util;
use crate::{read_object, Account, Fault, Outcome, Reply, Request};
use js_json::JValue;
use server_auth::identity::SERVICE_CLIENT_PREFIX;
use server_auth::request::SERVICE_PREFIX;
use server_auth::service::{self, Scope};
use server_auth::{Credential, Identity, Role};
use server_store::{Reader, StoreError, WriteTx};

pub const PATH: &str = "/api/admin/service-tokens";
/// Most service grants one account holds.
pub const MAX_PER_ACCOUNT: i64 = 6;
/// Longest a service token lives, and the default.
pub const MAX_DAYS: i64 = 90;
/// The same for a `workspace:hermes` token: shorter, because it reaches whatever Hermes may run.
pub const MAX_HERMES_DAYS: i64 = 30;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn reply(r: Reply) -> Result<Option<Outcome>, Fault> {
    Ok(Some(Outcome::Reply(r)))
}

/// Whether `p` is one of this module's paths.
pub fn owns(p: &str) -> bool {
    p == PATH || p.strip_prefix(PATH).is_some_and(|r| r.starts_with('/'))
}

pub(crate) fn handle(
    acct: &Account,
    req: &Request,
    authn: &Identity,
    now: i64,
) -> Result<Option<Outcome>, Fault> {
    let (p, m) = (req.path.as_str(), req.method.as_str());
    if !owns(p) {
        return Ok(None);
    }
    // An administrator's cookie session only: a device, service or legacy credential is refused here too,
    // though server-auth already keeps device and service credentials off /api/admin.
    if !matches!(authn.credential, Credential::Session { .. }) {
        return reply(Reply::json(
            403,
            &JValue::obj([
                (
                    "error",
                    JValue::from("This needs a signed-in browser session."),
                ),
                ("code", JValue::from("browser_session_required")),
            ]),
        ));
    }
    if authn.account_role != Role::Admin {
        return reply(Reply::error(403, "administrator required"));
    }
    let uid = authn.user.id.as_str();
    if p == PATH {
        return match m {
            "POST" => create(acct, req, authn, now),
            "GET" => list(acct, uid, now),
            _ => reply(Reply::error(405, "method not allowed")),
        };
    }
    let id = p
        .strip_prefix(PATH)
        .and_then(|r| r.strip_prefix('/'))
        .unwrap_or("");
    if !matches!(m, "DELETE" | "PATCH") {
        return reply(Reply::error(405, "method not allowed"));
    }
    let hex32 = id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !hex32 {
        return reply(Reply::error(404, "not found"));
    }
    if m == "PATCH" {
        return set_expiry(acct, req, uid, id, now);
    }
    let done = acct.writer.write(|tx| {
        let row = tx.reader().row(
            &format!(
                "SELECT client_name FROM device_grants WHERE id=?1 AND user_id=?2 AND {}",
                server_auth::service::REAL_GRANT_SQL
            ),
            (id, uid),
            |x| x.get::<_, String>(0),
        )?;
        let Some(client_name) = row else {
            return Ok(false);
        };
        let revoked_scopes = service::parse_client_name(&client_name)
            .map(|n| n.scopes)
            .unwrap_or_default();
        let owner_class = revoked_scopes.contains(&Scope::InferenceOwner);
        tx.execute("DELETE FROM device_tokens WHERE grant_id=?1", [id])?;
        tx.execute("DELETE FROM device_grants WHERE id=?1", [id])?;
        audit(
            tx,
            "service_token.revoke",
            Some(uid),
            Some(uid),
            &JValue::obj([
                ("grantId", JValue::from(id)),
                ("label", JValue::from(label_of(&client_name).as_str())),
                ("scopes", scope_names(&revoked_scopes)),
                ("ownerClass", JValue::Bool(owner_class)),
            ]),
            now,
        )?;
        Ok(true)
    })?;
    reply(if done {
        Reply::json(200, &JValue::obj([("ok", JValue::from(true))]))
    } else {
        Reply::error(404, "not found")
    })
}

fn label_of(client_name: &str) -> String {
    service::parse_client_name(client_name)
        .map(|n| n.label)
        .unwrap_or_else(|| client_name.to_string())
}

pub(crate) fn scope_names(scopes: &[Scope]) -> JValue {
    JValue::Arr(scopes.iter().map(|s| JValue::from(s.as_str())).collect())
}

fn list(acct: &Account, uid: &str, now: i64) -> Result<Option<Outcome>, Fault> {
    let rows = acct.writer.write(|tx| {
        // An expired token is gone from the list; it has not worked since it expired.
        tx.execute(
            &format!("DELETE FROM device_grants WHERE user_id=?1 AND {} AND expires_at<=?2", server_auth::service::REAL_GRANT_SQL),
            (uid, now),
        )?;
        rows_js(
            &tx.reader(),
            &format!("SELECT id, client_name AS label, created_at AS createdAt, last_used_at AS lastUsedAt, expires_at AS expiresAt FROM device_grants WHERE user_id=?1 AND {} ORDER BY created_at", server_auth::service::REAL_GRANT_SQL),
            [uid],
        )
    })?;
    let tokens = rows
        .into_iter()
        .map(|row| match row {
            JValue::Obj(items) => JValue::Obj(
                items
                    .into_iter()
                    .flat_map(|(k, v)| match (k.as_str(), &v) {
                        ("label", JValue::Str(name)) => {
                            let scopes = service::parse_client_name(name)
                                .map(|n| n.scopes)
                                .unwrap_or_default();
                            vec![
                                ("label".to_string(), JValue::from(label_of(name).as_str())),
                                ("scopes".to_string(), scope_names(&scopes)),
                                (
                                    "ownerClass".to_string(),
                                    JValue::Bool(scopes.contains(&Scope::InferenceOwner)),
                                ),
                            ]
                        }
                        ("expiresAt", _) => {
                            let never = v
                                .as_num()
                                .filter(|n| n.is_finite())
                                .is_some_and(|n| service::is_never_expiring(n as i64));
                            if never {
                                vec![
                                    ("expiresAt".to_string(), JValue::Null),
                                    ("never".to_string(), JValue::Bool(true)),
                                ]
                            } else {
                                vec![
                                    ("expiresAt".to_string(), v),
                                    ("never".to_string(), JValue::Bool(false)),
                                ]
                            }
                        }
                        _ => vec![(k, v)],
                    })
                    .collect(),
            ),
            other => other,
        })
        .collect();
    reply(Reply::json(
        200,
        &JValue::obj([("tokens", JValue::Arr(tokens))]),
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expiry {
    Days(i64),
    Never,
}

const BAD_DAYS: &str = "days must be a number of at least 1, or \"never\"";

impl Expiry {
    /// `days` as sent: `"never"` or a number of at least 1 (whole days). `None`: neither.
    fn parse(days: &JValue) -> Option<Expiry> {
        if days.as_str() == Some("never") {
            return Some(Expiry::Never);
        }
        days.as_num()
            .filter(|n| n.is_finite() && *n >= 1.0)
            .map(|n| Expiry::Days(n.floor() as i64))
    }

    /// No more days than a token with these scopes may have.
    fn capped(self, scopes: &[Scope]) -> Expiry {
        match self {
            Expiry::Days(days) => Expiry::Days(days.min(longest_days(scopes))),
            Expiry::Never => Expiry::Never,
        }
    }

    fn never(self) -> bool {
        self == Expiry::Never
    }

    /// The stored `expires_at`.
    fn ends_at(self, now: i64) -> i64 {
        match self {
            Expiry::Days(days) => now + days * DAY_MS,
            Expiry::Never => service::NEVER_EXPIRES_AT,
        }
    }

    /// `expiresAt` in a reply: null for a token without an end.
    fn ends_at_json(self, now: i64) -> JValue {
        match self {
            Expiry::Days(_) => JValue::Num(self.ends_at(now) as f64),
            Expiry::Never => JValue::Null,
        }
    }

    /// `days` in the audit log.
    fn days_json(self) -> JValue {
        match self {
            Expiry::Days(days) => JValue::Num(days as f64),
            Expiry::Never => JValue::from("never"),
        }
    }
}

fn longest_days(scopes: &[Scope]) -> i64 {
    if scopes.contains(&Scope::WorkspaceHermes) {
        MAX_HERMES_DAYS
    } else {
        MAX_DAYS
    }
}

enum Changed {
    Done(Expiry),
    NotFound,
    Ended,
}

/// Moves the end of the caller's own live token. The grant and its one access token always move
/// together, in one transaction with the audit row; nothing else of either row is written.
fn set_expiry(
    acct: &Account,
    req: &Request,
    uid: &str,
    id: &str,
    now: i64,
) -> Result<Option<Outcome>, Fault> {
    let body = read_object(req)?;
    let Some(wanted) = Expiry::parse(body.get("days")) else {
        return reply(Reply::error(400, BAD_DAYS));
    };
    let changed = acct.writer.write(|tx| {
        let row = tx.reader().row(
            &format!(
                "SELECT client_name, expires_at, EXISTS(SELECT 1 FROM device_tokens t WHERE t.grant_id=device_grants.id AND t.kind='access' AND t.expires_at>?3) FROM device_grants WHERE id=?1 AND user_id=?2 AND {}",
                service::REAL_GRANT_SQL
            ),
            (id, uid, now),
            |x| Ok((x.get::<_, String>(0)?, x.get::<_, i64>(1)?, x.get::<_, bool>(2)?)),
        )?;
        let Some((client_name, ends, token_live)) = row else {
            return Ok(Changed::NotFound);
        };
        // An ended token that no list has swept yet is over all the same.
        if ends <= now || !token_live {
            return Ok(Changed::Ended);
        }
        let scopes = service::parse_client_name(&client_name)
            .map(|n| n.scopes)
            .unwrap_or_default();
        let expiry = wanted.capped(&scopes);
        let was_never = service::is_never_expiring(ends);
        if was_never && expiry.never() {
            return Ok(Changed::Done(expiry));
        }
        let ends_at = expiry.ends_at(now);
        tx.execute(
            "UPDATE device_grants SET expires_at=?1 WHERE id=?2 AND user_id=?3",
            (ends_at, id, uid),
        )?;
        tx.execute(
            "UPDATE device_tokens SET expires_at=?1 WHERE grant_id=?2 AND kind='access'",
            (ends_at, id),
        )?;
        audit(
            tx,
            "service_token.expiry",
            Some(uid),
            Some(uid),
            &JValue::obj([
                ("grantId", JValue::from(id)),
                ("label", JValue::from(label_of(&client_name).as_str())),
                ("scopes", scope_names(&scopes)),
                (
                    "ownerClass",
                    JValue::Bool(scopes.contains(&Scope::InferenceOwner)),
                ),
                ("days", expiry.days_json()),
                ("never", JValue::Bool(expiry.never())),
                ("wasNever", JValue::Bool(was_never)),
            ]),
            now,
        )?;
        Ok(Changed::Done(expiry))
    })?;
    reply(match changed {
        Changed::Done(expiry) => Reply::json(
            200,
            &JValue::obj([
                ("id", JValue::from(id)),
                ("expiresAt", expiry.ends_at_json(now)),
                ("never", JValue::Bool(expiry.never())),
            ]),
        ),
        Changed::NotFound => Reply::error(404, "not found"),
        Changed::Ended => Reply::error(409, "this token has ended: create a new one"),
    })
}

/// Who makes a token.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MadeBy {
    /// The account itself, in its signed-in browser.
    Page,
    /// Somebody with a shell on the server, by the command named here.
    Command(&'static str),
}

/// A token about to be stored. The one way there is, for the page and for the command (novie_key.rs).
pub(crate) struct NewToken<'a> {
    pub user: &'a str,
    pub label: &'a str,
    pub scopes: &'a [Scope],
    pub expiry: Expiry,
    pub grant: &'a str,
    pub token: &'a str,
    pub ip: &'a str,
    pub agent: &'a str,
    pub made_by: MadeBy,
}

/// Why the account has no room for this token, if it hasn't. `ending`: keys that end with it, which don't count.
pub(crate) fn no_room(
    r: &Reader<'_>,
    new: &NewToken<'_>,
    ending: &[String],
    now: i64,
) -> Result<Option<(u16, &'static str)>, StoreError> {
    let live: Vec<(String, String)> = r.rows(
        &format!(
            "SELECT id, client_name FROM device_grants WHERE user_id=?1 AND {} AND expires_at>?2",
            service::REAL_GRANT_SQL
        ),
        (new.user, now),
        |x| Ok((x.get(0)?, x.get(1)?)),
    )?;
    let staying = || live.iter().filter(|(id, _)| !ending.contains(id));
    if staying().count() as i64 >= MAX_PER_ACCOUNT {
        return Ok(Some((409, "at most 6 service tokens: revoke one first")));
    }
    let same_label = format!("{SERVICE_CLIENT_PREFIX}{}:", new.label);
    let taken = staying().any(|(_, name)| name.starts_with(&same_label));
    Ok(taken.then_some((409, "a service token with that label exists")))
}

/// Stores the token's digest and writes the audit row. The token itself goes nowhere from here.
pub(crate) fn insert(tx: &WriteTx<'_>, new: &NewToken<'_>, now: i64) -> Result<(), StoreError> {
    let expires = new.expiry.ends_at(now);
    let name = service::client_name(new.label, new.scopes);
    tx.execute(
        "INSERT INTO device_grants(id,user_id,client_name,created_at,last_used_at,expires_at,ip,user_agent) VALUES(?1,?2,?3,?4,?4,?5,?6,?7)",
        (new.grant, new.user, &name, now, expires, new.ip, new.agent),
    )?;
    tx.execute(
        "INSERT INTO device_tokens(token_hash,grant_id,kind,created_at,expires_at) VALUES(?1,?2,'access',?3,?4)",
        (util::digest(new.token), new.grant, now, expires),
    )?;
    let mut detail = vec![
        ("grantId", JValue::from(new.grant)),
        ("label", JValue::from(new.label)),
        ("scopes", scope_names(new.scopes)),
        (
            "ownerClass",
            JValue::Bool(new.scopes.contains(&Scope::InferenceOwner)),
        ),
        ("days", new.expiry.days_json()),
        ("never", JValue::Bool(new.expiry.never())),
    ];
    let actor = match new.made_by {
        MadeBy::Page => Some(new.user),
        MadeBy::Command(name) => {
            detail.push(("via", JValue::from(name)));
            None
        }
    };
    audit(
        tx,
        "service_token.create",
        actor,
        Some(new.user),
        &JValue::obj(detail),
        now,
    )
}

fn create(
    acct: &Account,
    req: &Request,
    authn: &Identity,
    now: i64,
) -> Result<Option<Outcome>, Fault> {
    let uid = authn.user.id.as_str();
    let body = read_object(req)?;
    let Some(label) = body.get("label").as_str().filter(|l| service::label_ok(l)) else {
        return reply(Reply::error(
            400,
            "label must be 1 to 32 characters: a-z, 0-9 and -",
        ));
    };
    let scopes: Option<Vec<Scope>> = match body.get("scopes") {
        JValue::Arr(items) if !items.is_empty() => items
            .iter()
            .map(|v| v.as_str().and_then(Scope::parse))
            .collect(),
        _ => None,
    };
    // Novie's key is made on the server (novie_key.rs). Here its scope is no scope at all.
    let scopes = scopes.filter(|s| !s.contains(&Scope::WorkspaceNovie));
    let Some(mut scopes) = scopes else {
        return reply(Reply::error(
            400,
            "scopes must be a non-empty list of: chat, agent, brain_read, inference, inference:local, inference:owner, inference:swap, web_search, workspace:hermes",
        ));
    };
    scopes.sort_unstable();
    scopes.dedup();
    if scopes.contains(&Scope::WorkspaceHermes) && scopes.len() != 1 {
        return reply(Reply::error(
            400,
            "workspace:hermes cannot be combined with other scopes",
        ));
    }
    if scopes.contains(&Scope::WebSearch) && scopes.len() != 1 {
        return reply(Reply::error(
            400,
            "web_search cannot be combined with other scopes",
        ));
    }
    if scopes.contains(&Scope::InferenceOwner)
        && !scopes.contains(&Scope::Inference)
        && !scopes.contains(&Scope::InferenceLocal)
    {
        return reply(Reply::error(
            400,
            "inference:owner requires inference or inference:local",
        ));
    }
    let expiry = match body.get("days") {
        JValue::Undefined | JValue::Null => Expiry::Days(longest_days(&scopes)),
        sent => match Expiry::parse(sent) {
            Some(expiry) => expiry.capped(&scopes),
            None => return reply(Reply::error(400, BAD_DAYS)),
        },
    };
    let never = expiry.never();
    let token = format!("{SERVICE_PREFIX}{}", util::random_token(32));
    let grant = util::random_hex(16);
    let new = NewToken {
        user: uid,
        label,
        scopes: &scopes,
        expiry,
        grant: &grant,
        token: &token,
        ip: req.client_ip.as_str(),
        agent: &util::slice16(&req.user_agent, 300),
        made_by: MadeBy::Page,
    };
    let made = acct.writer.write(|tx| {
        if let Some(full) = no_room(&tx.reader(), &new, &[], now)? {
            return Ok(Err(full));
        }
        insert(tx, &new, now)?;
        Ok(Ok(()))
    })?;
    if let Err((status, message)) = made {
        return reply(Reply::error(status, message));
    }
    if never {
        let scope_list: Vec<&str> = scopes.iter().map(|s| s.as_str()).collect();
        eprintln!(
            "service_token: minted non-expiring token label={label} scopes={}",
            scope_list.join("+")
        );
    }
    reply(Reply::json(
        201,
        &JValue::obj([
            ("id", JValue::from(grant.as_str())),
            ("label", JValue::from(label)),
            ("token", JValue::from(token)),
            ("expiresAt", expiry.ends_at_json(now)),
            ("never", JValue::Bool(never)),
            ("scopes", scope_names(&scopes)),
            (
                "ownerClass",
                JValue::Bool(scopes.contains(&Scope::InferenceOwner)),
            ),
        ]),
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;
    use crate::{Body, DavEnv, Settings};
    use server_auth::{AuthConfig, Authenticator, Creds, PublicUser};
    use server_store::rusqlite::Connection;
    use server_store::{db_path, RustAuth, Writer};
    use std::sync::Arc;

    const SCHEMA: &str = include_str!("../../server-store/tests/fixtures/node-schema.sql");
    const T0: i64 = 1_800_000_000_000;
    const ADMIN_ID: &str = "admin-1";
    const MEMBER_ID: &str = "member-1";
    const ORIGIN: &str = "http://127.0.0.1";

    struct Fx {
        _dir: tempfile::TempDir,
        db: Connection,
        acct: Account,
    }

    fn fx() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(db_path(dir.path())).unwrap();
        db.execute_batch(SCHEMA).unwrap();
        for (id, role) in [(ADMIN_ID, "admin"), (MEMBER_ID, "member")] {
            db.execute(
                "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'QA',?2,'x',?1,1,1)",
                (id, role),
            )
            .unwrap();
        }
        let writer = Arc::new(Writer::open(dir.path(), RustAuth::owned()).unwrap());
        let auth = Arc::new(Authenticator::new(AuthConfig {
            public_origin: ORIGIN.into(),
            additional_origins: vec![],
            legacy_token: String::new(),
            legacy_compat: false,
            trust_proxy: true,
            native_client_auth_env: None,
            origin_from_settings: false,
            old_cookie_names: true,
        }));
        let settings = Settings {
            public_origin: ORIGIN.into(),
            webauthn_rp_id: String::new(),
            trust_proxy: true,
            data_dir: dir.path().to_owned(),
            dav_available: false,
            dav: DavEnv::default(),
        };
        let acct = Account::new(writer, auth, settings, RustAuth::owned(), T0);
        Fx {
            _dir: dir,
            db,
            acct,
        }
    }

    fn session_id(uid: &str, role: Role) -> Identity {
        Identity {
            user: PublicUser {
                id: uid.to_string(),
                username: uid.to_string(),
                display_name: "QA".to_string(),
                role,
                disabled: false,
                diary_enabled: false,
                onboarded: true,
            },
            account_role: role,
            credential: Credential::Session {
                id_hash: "sess".to_string(),
                csrf_hash: "csrf".to_string(),
                credential_epoch: Some(0),
            },
        }
    }

    fn req(method: &str, path: &str, body: &str) -> Request {
        Request {
            method: method.to_string(),
            path: path.to_string(),
            creds: Creds {
                method: method.to_string(),
                origin: Some(ORIGIN.into()),
                cookie: None,
                csrf: Some("csrf".into()),
                sec_fetch_site: Some("same-origin".into()),
                authorization: None,
                sec_fetch_mode: None,
                sec_fetch_dest: None,
                x_forwarded_proto: None,
            },
            user_agent: "Synthetic".to_string(),
            client_ip: "127.0.0.1".to_string(),
            content_type: "application/json".to_string(),
            body: Body {
                bytes: body.as_bytes().to_vec(),
                over: false,
            },
        }
    }

    fn reply_of(out: Result<Option<Outcome>, Fault>) -> (u16, serde_json::Value) {
        let Some(Outcome::Reply(r)) = out.unwrap() else {
            panic!("expected reply");
        };
        let v: serde_json::Value = serde_json::from_str(&r.body).unwrap_or(serde_json::Value::Null);
        (r.status, v)
    }

    #[test]
    fn never_expire_survives_sweep_and_counts_toward_limit() {
        let f = fx();
        let admin = session_id(ADMIN_ID, Role::Admin);
        let member = session_id(MEMBER_ID, Role::Member);

        // Member is refused with 403.
        let (st, _) = reply_of(handle(
            &f.acct,
            &req(
                "POST",
                PATH,
                r#"{"label":"nope","scopes":["chat"],"days":"never"}"#,
            ),
            &member,
            T0,
        ));
        assert_eq!(st, 403);

        // Mint one never-expire token and one 1-day token as admin.
        let (st, never_tok) = reply_of(handle(
            &f.acct,
            &req(
                "POST",
                PATH,
                r#"{"label":"novie-main","scopes":["inference:local","inference:owner"],"days":"never"}"#,
            ),
            &admin,
            T0,
        ));
        assert_eq!(st, 201, "{never_tok}");
        assert_eq!(never_tok["expiresAt"], serde_json::Value::Null);
        assert_eq!(never_tok["never"], serde_json::json!(true));
        let never_id = never_tok["id"].as_str().unwrap().to_string();
        let never_secret = never_tok["token"].as_str().unwrap().to_string();

        let (st, short_tok) = reply_of(handle(
            &f.acct,
            &req(
                "POST",
                PATH,
                r#"{"label":"short","scopes":["chat"],"days":1}"#,
            ),
            &admin,
            T0,
        ));
        assert_eq!(st, 201, "{short_tok}");
        assert_eq!(short_tok["never"], serde_json::json!(false));
        assert_eq!(short_tok["expiresAt"].as_i64(), Some(T0 + DAY_MS));

        // 100 years later: list() sweeps the expired short token and keeps the never-expire token.
        let far_future = T0 + 100 * 365 * DAY_MS;
        let (st, listed) = reply_of(handle(&f.acct, &req("GET", PATH, ""), &admin, far_future));
        assert_eq!(st, 200);
        let tokens = listed["tokens"].as_array().unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0]["id"], never_id);
        assert_eq!(tokens[0]["expiresAt"], serde_json::Value::Null);
        assert_eq!(tokens[0]["never"], serde_json::json!(true));

        // Audit log records never=true, days="never", label, scopes, and never the secret.
        let audit_detail: String = f
            .db
            .query_row(
                "SELECT detail FROM audit_events WHERE action='service_token.create' AND detail LIKE '%novie-main%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(audit_detail.contains(r#""days":"never""#), "{audit_detail}");
        assert!(audit_detail.contains(r#""never":true"#), "{audit_detail}");
        assert!(!audit_detail.contains(&never_secret));
        assert!(!audit_detail.contains("nvs_"));

        // Never-expire tokens still count toward MAX_PER_ACCOUNT (including workspace:hermes).
        for i in 1..6 {
            let body = if i == 5 {
                format!(r#"{{"label":"hermes-{i}","scopes":["workspace:hermes"],"days":"never"}}"#)
            } else {
                format!(r#"{{"label":"tok-{i}","scopes":["chat"],"days":"never"}}"#)
            };
            let (st, v) = reply_of(handle(
                &f.acct,
                &req("POST", PATH, &body),
                &admin,
                far_future,
            ));
            assert_eq!(st, 201, "{v}");
            assert_eq!(v["expiresAt"], serde_json::Value::Null);
            assert_eq!(v["never"], serde_json::json!(true));
        }
        let (st, err) = reply_of(handle(
            &f.acct,
            &req(
                "POST",
                PATH,
                r#"{"label":"seventh","scopes":["chat"],"days":"never"}"#,
            ),
            &admin,
            far_future,
        ));
        assert_eq!(st, 409);
        assert_eq!(err["error"], "at most 6 service tokens: revoke one first");

        // Revoking removes the never-expire grant and its token immediately and frees a slot.
        let (st, _) = reply_of(handle(
            &f.acct,
            &req("DELETE", &format!("{PATH}/{never_id}"), ""),
            &admin,
            far_future,
        ));
        assert_eq!(st, 200);
        let remaining_tokens: i64 =
            f.db.query_row(
                "SELECT count(*) FROM device_tokens WHERE grant_id=?1",
                [&never_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining_tokens, 0);
        let (st, _) = reply_of(handle(
            &f.acct,
            &req(
                "POST",
                PATH,
                r#"{"label":"seventh","scopes":["chat"],"days":"never"}"#,
            ),
            &admin,
            far_future,
        ));
        assert_eq!(st, 201);
    }

    fn mint(f: &Fx, who: &Identity, body: &str, now: i64) -> (String, String) {
        let (st, v) = reply_of(handle(&f.acct, &req("POST", PATH, body), who, now));
        assert_eq!(st, 201, "{v}");
        (
            v["id"].as_str().unwrap().to_string(),
            v["token"].as_str().unwrap().to_string(),
        )
    }

    fn patch(f: &Fx, who: &Identity, id: &str, body: &str, now: i64) -> (u16, serde_json::Value) {
        let r = req("PATCH", &format!("{PATH}/{id}"), body);
        reply_of(handle(&f.acct, &r, who, now))
    }

    /// Every column of the grant and of its tokens, as text.
    fn rows_of(f: &Fx, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        for (sql, n) in [
            ("SELECT * FROM device_grants WHERE id=?1", 8),
            ("SELECT * FROM device_tokens WHERE grant_id=?1", 7),
        ] {
            let mut q = f.db.prepare(sql).unwrap();
            assert_eq!(q.column_count(), n);
            let found = q
                .query_map([id], |r| {
                    (0..n)
                        .map(|i| {
                            r.get::<_, server_store::rusqlite::types::Value>(i)
                                .map(|v| format!("{v:?}"))
                        })
                        .collect::<Result<Vec<_>, _>>()
                })
                .unwrap()
                .map(|r| r.unwrap().join("|"));
            out.extend(found);
        }
        out
    }

    fn ends(f: &Fx, id: &str) -> (i64, i64) {
        f.db.query_row(
            "SELECT g.expires_at, t.expires_at FROM device_grants g JOIN device_tokens t ON t.grant_id=g.id WHERE g.id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    }

    fn expiry_audits(f: &Fx) -> Vec<serde_json::Value> {
        f.db.prepare(
            "SELECT detail FROM audit_events WHERE action='service_token.expiry' ORDER BY id",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|d| serde_json::from_str(&d.unwrap()).unwrap())
        .collect()
    }

    #[test]
    fn a_live_token_stops_ending_and_ends_again_with_nothing_else_changed() {
        let f = fx();
        let admin = session_id(ADMIN_ID, Role::Admin);
        let (id, secret) = mint(
            &f,
            &admin,
            r#"{"label":"n8n","scopes":["chat"],"days":5}"#,
            T0,
        );
        let before = rows_of(&f, &id);

        // A label or scope sent along changes nothing.
        let (st, v) = patch(
            &f,
            &admin,
            &id,
            r#"{"days":"never","label":"other","scopes":["agent"]}"#,
            T0 + DAY_MS,
        );
        assert_eq!(st, 200, "{v}");
        assert_eq!(
            v,
            serde_json::json!({"id": id, "expiresAt": null, "never": true})
        );
        let never = service::NEVER_EXPIRES_AT;
        assert_eq!(ends(&f, &id), (never, never));
        let old_end = (T0 + 5 * DAY_MS).to_string();
        let expected: Vec<String> = before
            .iter()
            .map(|r| r.replace(&old_end, &never.to_string()))
            .collect();
        assert_eq!(rows_of(&f, &id), expected, "only the two ends moved");

        // Asking again changes and records nothing.
        assert_eq!(
            patch(&f, &admin, &id, r#"{"days":"never"}"#, T0 + DAY_MS).0,
            200
        );
        assert_eq!(expiry_audits(&f).len(), 1);

        // Back to a number of days, counted from now and never more than the limit.
        let later = T0 + 400 * DAY_MS;
        let (st, v) = patch(&f, &admin, &id, r#"{"days":7}"#, later);
        assert_eq!((st, v["never"].as_bool()), (200, Some(false)));
        assert_eq!(v["expiresAt"].as_i64(), Some(later + 7 * DAY_MS));
        assert_eq!(ends(&f, &id), (later + 7 * DAY_MS, later + 7 * DAY_MS));
        patch(&f, &admin, &id, r#"{"days":1000}"#, later);
        assert_eq!(ends(&f, &id).0, later + MAX_DAYS * DAY_MS);
        let (hermes, _) = mint(
            &f,
            &admin,
            r#"{"label":"hermes-app","scopes":["workspace:hermes"],"days":"never"}"#,
            later,
        );
        patch(&f, &admin, &hermes, r#"{"days":90}"#, later);
        assert_eq!(ends(&f, &hermes).0, later + MAX_HERMES_DAYS * DAY_MS);

        let audits = expiry_audits(&f);
        assert_eq!(audits.len(), 4);
        assert_eq!(
            audits[0],
            serde_json::json!({"grantId": id, "label": "n8n", "scopes": ["chat"], "ownerClass": false,
                "days": "never", "never": true, "wasNever": false})
        );
        assert_eq!(audits[1]["days"], 7);
        assert_eq!(audits[1]["wasNever"], true);
        let all = format!("{audits:?}");
        assert!(!all.contains("nvs_") && !all.contains(&util::digest(&secret)));
    }

    #[test]
    fn an_ended_a_revoked_and_another_accounts_token_stay_as_they_are() {
        let f = fx();
        f.db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES('admin-2','admin-2','admin-2','QA2','admin','x','admin-2',1,1)",
            [],
        )
        .unwrap();
        let admin = session_id(ADMIN_ID, Role::Admin);
        let other = session_id("admin-2", Role::Admin);
        let member = session_id(MEMBER_ID, Role::Member);
        let never = r#"{"days":"never"}"#;
        let (id, _) = mint(
            &f,
            &admin,
            r#"{"label":"a","scopes":["chat"],"days":1}"#,
            T0,
        );
        let before = rows_of(&f, &id);

        // Another administrator and a member.
        assert_eq!(patch(&f, &other, &id, never, T0).0, 404);
        assert_eq!(patch(&f, &member, &id, never, T0).0, 403);
        // Any credential that is not a browser session, the token's own included.
        let mut own = session_id(ADMIN_ID, Role::Admin);
        own.credential = Credential::Device {
            grant_id: id.clone(),
            client_name: "service:a:chat".into(),
            expires_at: T0 + DAY_MS,
        };
        assert_eq!(patch(&f, &own, &id, never, T0).0, 403);
        // Values that are no end.
        for bad in [
            "{}",
            r#"{"days":null}"#,
            r#"{"days":0}"#,
            r#"{"days":-1}"#,
            r#"{"days":"5"}"#,
            r#"{"days":"Never"}"#,
            r#"{"days":true}"#,
            r#"{"never":true}"#,
        ] {
            assert_eq!(patch(&f, &admin, &id, bad, T0).0, 400, "{bad}");
        }
        for bad_id in ["nope", "0123456789abcdef0123456789abcdef"] {
            assert_eq!(patch(&f, &admin, bad_id, never, T0).0, 404);
        }
        assert_eq!(rows_of(&f, &id), before);

        // Ended, from the exact millisecond on, though no list has swept it yet.
        for at in [T0 + DAY_MS, T0 + 9 * DAY_MS] {
            assert_eq!(patch(&f, &admin, &id, never, at).0, 409);
            assert_eq!(patch(&f, &admin, &id, r#"{"days":30}"#, at).0, 409);
        }
        assert_eq!(rows_of(&f, &id), before);
        // A grant whose access token alone has ended is over too.
        let (half, _) = mint(
            &f,
            &admin,
            r#"{"label":"half","scopes":["chat"],"days":9}"#,
            T0,
        );
        f.db.execute(
            "UPDATE device_tokens SET expires_at=?1 WHERE grant_id=?2",
            (T0 + 1, &half),
        )
        .unwrap();
        let half_rows = rows_of(&f, &half);
        assert_eq!(patch(&f, &admin, &half, never, T0 + 2).0, 409);
        assert_eq!(rows_of(&f, &half), half_rows);
        // And the other way round: the grant's own end counts, from its exact millisecond on.
        f.db.execute(
            "UPDATE device_tokens SET expires_at=?1 WHERE grant_id=?2",
            (T0 + 90 * DAY_MS, &half),
        )
        .unwrap();
        let half_rows = rows_of(&f, &half);
        for at in [T0 + 9 * DAY_MS, T0 + 20 * DAY_MS] {
            assert_eq!(patch(&f, &admin, &half, never, at).0, 409);
        }
        assert_eq!(rows_of(&f, &half), half_rows);

        // Revoked: gone, and the switch does not bring it back.
        let (gone, _) = mint(
            &f,
            &admin,
            r#"{"label":"gone","scopes":["chat"],"days":"never"}"#,
            T0,
        );
        let del = req("DELETE", &format!("{PATH}/{gone}"), "");
        assert_eq!(reply_of(handle(&f.acct, &del, &admin, T0)).0, 200);
        assert!(rows_of(&f, &gone).is_empty());
        assert_eq!(patch(&f, &admin, &gone, never, T0).0, 404);
        assert!(rows_of(&f, &gone).is_empty());

        // A native sign-in that calls itself a service token has a refresh token: not one of these.
        f.db.execute("INSERT INTO device_grants(id,user_id,client_name,created_at,last_used_at,expires_at,ip,user_agent) VALUES('abababababababababababababababab',?1,'service:x:chat',?2,?2,?3,'127.0.0.1','Synthetic')", (ADMIN_ID, T0, T0 + DAY_MS)).unwrap();
        for kind in ["access", "refresh"] {
            f.db.execute("INSERT INTO device_tokens(token_hash,grant_id,kind,created_at,expires_at) VALUES(?1,'abababababababababababababababab',?1,?2,?3)", (kind, T0, T0 + DAY_MS)).unwrap();
        }
        let native = "ab".repeat(16);
        let native_rows = rows_of(&f, &native);
        assert_eq!(patch(&f, &admin, &native, never, T0).0, 404);
        assert_eq!(rows_of(&f, &native), native_rows);
        assert!(expiry_audits(&f).is_empty(), "a refusal records no change");
    }

    /// Going back to the version before this one: what a changed token leaves in the database is exactly what
    /// that version writes itself for a token made without an end, and its own statements (copied from it, so a
    /// later edit here cannot soften them) list it, count it, accept it and never sweep it.
    #[test]
    fn the_version_before_reads_a_changed_token_as_one_of_its_own() {
        let f = fx();
        let admin = session_id(ADMIN_ID, Role::Admin);
        let (made, _) = mint(
            &f,
            &admin,
            r#"{"label":"made","scopes":["chat"],"days":"never"}"#,
            T0,
        );
        let (changed, _) = mint(
            &f,
            &admin,
            r#"{"label":"changed","scopes":["chat"],"days":3}"#,
            T0,
        );
        assert_eq!(
            patch(&f, &admin, &changed, r#"{"days":"never"}"#, T0).0,
            200
        );
        assert_eq!(
            ends(&f, &made),
            (8_640_000_000_000_000, 8_640_000_000_000_000)
        );
        assert_eq!(ends(&f, &changed), ends(&f, &made));

        const REAL: &str = "(substr(device_grants.client_name,1,8)='service:' AND NOT EXISTS (SELECT 1 FROM device_tokens rt WHERE rt.grant_id=device_grants.id AND rt.kind='refresh'))";
        let far = T0 + 200 * 365 * DAY_MS;
        let swept =
            f.db.execute(
                &format!(
                    "DELETE FROM device_grants WHERE user_id=?1 AND {REAL} AND expires_at<=?2"
                ),
                (ADMIN_ID, far),
            )
            .unwrap();
        assert_eq!(swept, 0);
        let held: i64 = f
            .db
            .query_row(
                &format!("SELECT count(*) FROM device_grants WHERE user_id=?1 AND {REAL} AND expires_at>?2"),
                (ADMIN_ID, far),
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(held, 2);
        let accepted: i64 = f
            .db
            .query_row(
                "SELECT count(*) FROM device_tokens t JOIN device_grants g ON g.id=t.grant_id WHERE t.kind='access' AND t.expires_at>?1 AND g.expires_at>?1",
                [far],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(accepted, 2);
    }

    #[test]
    fn cap_is_per_account() {
        let f = fx();
        let other_id = "admin-2";
        f.db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'QA2','admin','x',?1,1,1)",
            [other_id],
        )
        .unwrap();
        let admin1 = session_id(ADMIN_ID, Role::Admin);
        let admin2 = session_id(other_id, Role::Admin);

        for i in 1..=6 {
            let body = format!(r#"{{"label":"a1-{i}","scopes":["chat"]}}"#);
            let (st, v) = reply_of(handle(&f.acct, &req("POST", PATH, &body), &admin1, T0));
            assert_eq!(st, 201, "admin1 token {i}: {v}");
        }
        let (st, err) = reply_of(handle(
            &f.acct,
            &req("POST", PATH, r#"{"label":"a1-7","scopes":["chat"]}"#),
            &admin1,
            T0,
        ));
        assert_eq!(st, 409);
        assert_eq!(err["error"], "at most 6 service tokens: revoke one first");

        for i in 1..=6 {
            let body = format!(r#"{{"label":"a2-{i}","scopes":["chat"]}}"#);
            let (st, v) = reply_of(handle(&f.acct, &req("POST", PATH, &body), &admin2, T0));
            assert_eq!(st, 201, "admin2 token {i}: {v}");
        }
        let (st, err) = reply_of(handle(
            &f.acct,
            &req("POST", PATH, r#"{"label":"a2-7","scopes":["chat"]}"#),
            &admin2,
            T0,
        ));
        assert_eq!(st, 409);
        assert_eq!(err["error"], "at most 6 service tokens: revoke one first");
    }

    #[test]
    fn concurrent_creates_at_boundary_cannot_exceed_cap() {
        let f = fx();
        let admin = session_id(ADMIN_ID, Role::Admin);
        for i in 1..=5 {
            let body = format!(r#"{{"label":"pre-{i}","scopes":["chat"]}}"#);
            let (st, v) = reply_of(handle(&f.acct, &req("POST", PATH, &body), &admin, T0));
            assert_eq!(st, 201, "pre token {i}: {v}");
        }

        let waiters = 4usize;
        let barrier = Arc::new(std::sync::Barrier::new(waiters));
        let results: Vec<(u16, serde_json::Value)> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..waiters)
                .map(|i| {
                    let acct = &f.acct;
                    let admin = &admin;
                    let barrier = Arc::clone(&barrier);
                    s.spawn(move || {
                        let body = format!(r#"{{"label":"race-{i}","scopes":["chat"]}}"#);
                        let r = req("POST", PATH, &body);
                        barrier.wait();
                        reply_of(handle(acct, &r, admin, T0))
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });

        let created = results.iter().filter(|(st, _)| *st == 201).count();
        let refused: Vec<_> = results.iter().filter(|(st, _)| *st != 201).collect();
        assert_eq!(created, 1, "expected exactly 1 create: {results:?}");
        assert_eq!(refused.len(), waiters - 1, "{results:?}");
        for (st, body) in refused {
            assert_eq!(*st, 409, "{body}");
            assert_eq!(body["error"], "at most 6 service tokens: revoke one first");
        }
        let held: i64 =
            f.db.query_row(
                &format!(
                    "SELECT count(*) FROM device_grants WHERE user_id=?1 AND {}",
                    server_auth::service::REAL_GRANT_SQL
                ),
                [ADMIN_ID],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(held, MAX_PER_ACCOUNT);
    }
}
