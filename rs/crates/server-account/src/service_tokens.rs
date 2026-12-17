//! `/api/admin/service-tokens`: the administrator's dedicated, revocable credential for the n8n node.
//!
//! A service token is a device grant (`device_grants`, `device_tokens`, same hashing as a device
//! access token) whose `client_name` is `service:<label>:<scopes>` (`server_auth::service`), with ONE
//! access token (`nvs_…`, no refresh token). server-auth restricts such a grant to the operations its
//! scopes name (`chat`: `POST /api/chat`, `agent`: `POST /api/agents/runs`, `brain_read`:
//! `GET /api/brain/pages/<name>`; `inference` is reserved and grants nothing here; `workspace:hermes`,
//! always alone, opens only `/app/hermes/`; `loop:hold`, always alone and only for the owner account
//! `NOEVIA_OWNER_LOOP_USER`, opens only `PUT`/`DELETE /api/agents/loop/hold`), whether or not the
//! nativeClientAuth switch is on. Issuing, listing and revoking need an administrator's signed-in
//! browser session: not a device, service or legacy credential.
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

pub const PATH: &str = "/api/admin/service-tokens";
/// Most service grants one account holds.
pub const MAX_PER_ACCOUNT: i64 = 5;
/// Longest a service token lives, and the default.
pub const MAX_DAYS: i64 = 90;
/// The same for a `workspace:hermes` token: shorter, because it reaches whatever Hermes may run.
pub const MAX_HERMES_DAYS: i64 = 30;
/// The same for a `loop:hold` token: it can stop the owner's autonomous loop, so it is short-lived too.
pub const MAX_LOOP_HOLD_DAYS: i64 = 30;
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
            "POST" => create(acct, req, uid, now),
            "GET" => list(acct, uid, now),
            _ => reply(Reply::error(405, "method not allowed")),
        };
    }
    let id = p
        .strip_prefix(PATH)
        .and_then(|r| r.strip_prefix('/'))
        .unwrap_or("");
    if m != "DELETE" {
        return reply(Reply::error(405, "method not allowed"));
    }
    let hex32 = id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !hex32 {
        return reply(Reply::error(404, "not found"));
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

fn scope_names(scopes: &[Scope]) -> JValue {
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

fn create(acct: &Account, req: &Request, uid: &str, now: i64) -> Result<Option<Outcome>, Fault> {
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
    let Some(mut scopes) = scopes else {
        return reply(Reply::error(
            400,
            "scopes must be a non-empty list of: chat, agent, brain_read, inference, inference:local, inference:owner, inference:swap, workspace:hermes, loop:hold",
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
    if scopes.contains(&Scope::LoopHold) {
        if scopes.len() != 1 {
            return reply(Reply::error(
                400,
                "loop:hold cannot be combined with other scopes",
            ));
        }
        // Only the owner account, and only when one is configured: with NOEVIA_OWNER_LOOP_USER unset
        // (the default) no loop:hold token can be made. The lane name is this token's label, which the
        // hold route reads from the token, never from a request.
        if acct.settings.owner_loop_user.as_deref() != Some(uid) {
            return reply(Reply::error(
                403,
                "only the owner account can issue a loop:hold token",
            ));
        }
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
    let longest = if scopes.contains(&Scope::LoopHold) {
        MAX_LOOP_HOLD_DAYS
    } else if scopes.contains(&Scope::WorkspaceHermes) {
        MAX_HERMES_DAYS
    } else {
        MAX_DAYS
    };
    let days = match body.get("days") {
        JValue::Undefined | JValue::Null => longest,
        other => match other.as_num() {
            Some(n) if n.is_finite() && n >= 1.0 => (n.floor() as i64).min(longest),
            _ => return reply(Reply::error(400, "days must be a number of at least 1")),
        },
    };
    let token = format!("{SERVICE_PREFIX}{}", util::random_token(32));
    let grant = util::random_hex(16);
    let expires = now + days * DAY_MS;
    let name = service::client_name(label, &scopes);
    let same_label = format!("{SERVICE_CLIENT_PREFIX}{label}:");
    let ua = util::slice16(&req.user_agent, 300);
    let made = acct.writer.write(|tx| {
        let r = tx.reader();
        let held: i64 = r
            .row(
                &format!("SELECT count(*) FROM device_grants WHERE user_id=?1 AND {} AND expires_at>?2", server_auth::service::REAL_GRANT_SQL),
                (uid, now),
                |x| x.get(0),
            )?
            .unwrap_or(0);
        if held >= MAX_PER_ACCOUNT {
            return Ok(Err((
                409,
                "at most 5 service tokens: revoke one first",
            )));
        }
        let same: i64 = r
            .row(
                &format!("SELECT count(*) FROM device_grants WHERE user_id=?1 AND substr(client_name,1,length(?2))=?2 AND {} AND expires_at>?3", server_auth::service::REAL_GRANT_SQL),
                (uid, &same_label, now),
                |x| x.get(0),
            )?
            .unwrap_or(0);
        if same > 0 {
            return Ok(Err((409, "a service token with that label exists")));
        }
        tx.execute(
            "INSERT INTO device_grants(id,user_id,client_name,created_at,last_used_at,expires_at,ip,user_agent) VALUES(?1,?2,?3,?4,?4,?5,?6,?7)",
            (&grant, uid, &name, now, expires, req.client_ip.as_str(), &ua),
        )?;
        tx.execute(
            "INSERT INTO device_tokens(token_hash,grant_id,kind,created_at,expires_at) VALUES(?1,?2,'access',?3,?4)",
            (util::digest(&token), &grant, now, expires),
        )?;
        audit(
            tx,
            "service_token.create",
            Some(uid),
            Some(uid),
            &JValue::obj([
                ("grantId", JValue::from(grant.as_str())),
                ("label", JValue::from(label)),
                ("scopes", scope_names(&scopes)),
                (
                    "ownerClass",
                    JValue::Bool(scopes.contains(&Scope::InferenceOwner)),
                ),
                ("days", JValue::Num(days as f64)),
            ]),
            now,
        )?;
        Ok(Ok(()))
    })?;
    if let Err((status, message)) = made {
        return reply(Reply::error(status, message));
    }
    reply(Reply::json(
        201,
        &JValue::obj([
            ("id", JValue::from(grant.as_str())),
            ("label", JValue::from(label)),
            ("token", JValue::from(token)),
            ("expiresAt", JValue::Num(expires as f64)),
            ("scopes", scope_names(&scopes)),
            (
                "ownerClass",
                JValue::Bool(scopes.contains(&Scope::InferenceOwner)),
            ),
        ]),
    ))
}
