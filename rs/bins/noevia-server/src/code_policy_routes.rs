//! `GET` and `PUT /api/code/policy` (sbstndalton/noevia#4089): a person's Always / Ask / Never
//! profile for the Code harness, one mode for each of seven categories.
//!
//! The profile belongs to the signed-in account alone: it is read and written under the session's
//! own user id, and no parameter can name another account's. It is stored in the existing
//! per-user `tool_policies` table as the rows `code:<category>` (`allow | ask | block`), the same
//! store and the same audit trail as the connector tool permissions. This front is the only writer.
//!
//! The rules live in `code_actions::policy` and are enforced here, not trusted from the web
//! client: a value that is not `always | ask | never` is stored as `ask`, and a write category
//! (`edit_workspace`, `shell`, `os_actions`) can never be stored as `always`. A `PUT` replaces the
//! whole profile (a category it leaves out becomes `ask`) and answers what was stored.
//! Without a saved row a category has the mode the harness already follows (reading is allowed,
//! the rest asks), so a person who never opens the panel sees no change.
//!
//! Only a signed-in app session may `PUT`: a device or service token can read the profile but not change it.
//!
//! The session reads the same rows through [`load`] each time it decides a permission request.

use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use code_actions::policy::{self, Known, Profile};
use serde_json::{json, Map, Value};
use std::sync::Arc;

pub const PATH: &str = "/api/code/policy";
/// A profile is seven short words; anything longer is not one.
const BODY_LIMIT: usize = 8 * 1024;
const UNREADABLE: &str = "Your Code permissions could not be read. Try again shortly.";
const UNSAVED: &str = "Your Code permissions could not be saved.";
const SESSION_ONLY: &str = "Change your Code permissions in Settings, signed in to the app.";

/// The profile of `user` as the harness decides by: a store that cannot be read is
/// [`Known::Unreadable`], which makes every call ask. Blocking (SQLite).
pub(crate) fn load(app: &App, user: &str) -> Known {
    let rows = app.writes.writer().ok().and_then(|w| {
        w.read(|r| {
            r.rows(
                "SELECT tool, mode FROM tool_policies WHERE user_id=?1 AND tool LIKE 'code:%'",
                [user],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
        })
        .ok()
    });
    match rows {
        Some(rows) => Known::Profile(Profile::from_rows(
            rows.iter().map(|(t, m)| (t.as_str(), m.as_str())),
        )),
        None => Known::Unreadable,
    }
}

/// What a Code task reads the profile with: this person's rows, at the moment of each decision (a
/// change made in Settings applies to the next request, not the next task). A task holds the app
/// weakly, so a stopping server is never kept alive by one; one that cannot read its store is
/// [`Known::Unreadable`].
pub(crate) fn lookup(app: &Arc<App>, user: &str) -> code_harness::executor::PolicyLookup {
    let (app, user) = (Arc::downgrade(app), user.to_owned());
    Arc::new(move || match app.upgrade() {
        Some(app) => load(&app, &user),
        None => Known::Unreadable,
    })
}

/// Whether this credential may change the profile: only a signed-in app session.
fn may_change(credential: &server_auth::Credential) -> bool {
    matches!(credential, server_auth::Credential::Session { .. })
}

/// The profile as the route answers it: every category, `always | ask | never`.
fn view(profile: &Profile) -> Value {
    let mut out = Map::new();
    for category in policy::CATEGORIES {
        out.insert(category.into(), profile.mode(category).name().into());
    }
    json!({ "policy": Value::Object(out) })
}

/// Stores the whole profile and one audit row, in one transaction. Blocking.
fn save(app: &App, user: &str, modes: &[(&'static str, policy::Mode)]) -> Result<(), ()> {
    let writer = app.writes.writer().map_err(|_| ())?;
    let now = identity::now_ms();
    let detail = json!(modes
        .iter()
        .map(|(c, m)| ((*c).to_owned(), Value::from(m.name())))
        .collect::<Map<String, Value>>())
    .to_string();
    writer
        .write(|tx| {
            for (category, mode) in modes {
                tx.upsert_tool_policy(
                    server_store::RustToolPolicies::owned(),
                    user,
                    &policy::tool_key(category),
                    mode.stored(),
                    now,
                )?;
            }
            tx.execute(
                "INSERT INTO audit_events(actor_user_id,target_user_id,action,detail,created_at) VALUES(?1,?1,?2,?3,?4)",
                server_store::rusqlite::params![user, "code.policy", detail, now],
            )?;
            Ok(())
        })
        .map_err(|_| ())
}

/// Why a `PUT` body is refused.
#[derive(Debug, PartialEq, Eq)]
enum Refused {
    /// Not `{ "policy": { ... } }`.
    Shape,
    /// A write category asked to be `always`.
    Write,
    /// `network` or `mcp_tools` asked to be `always`: held back for now.
    Held,
}

impl Refused {
    fn message(&self) -> &'static str {
        match self {
            Refused::Shape => "Send the permissions as { \"policy\": { ... } }.",
            Refused::Write => "Writes always ask first, so they cannot be set to Always.",
            Refused::Held => "Using the network and connected tools always ask first for now, so they cannot be set to Always.",
        }
    }
}

/// What a `PUT` body asks for: `{ "policy": { "<category>": "always|ask|never", ... } }`. A
/// category it leaves out, or gives a value this server does not know, is stored as `ask`.
fn asked(bytes: &[u8]) -> Result<Vec<(&'static str, policy::Mode)>, Refused> {
    let body: Value = serde_json::from_slice(bytes).map_err(|_| Refused::Shape)?;
    let given = body
        .get("policy")
        .and_then(Value::as_object)
        .ok_or(Refused::Shape)?;
    policy::requested(|category| {
        given
            .get(category)
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
    .map_err(|category| {
        if policy::is_write(category) {
            Refused::Write
        } else {
            Refused::Held
        }
    })
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let id =
        match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &path, now)).await {
            Ok(Ok(id)) => id,
            Ok(Err(rejection)) => return rejection.into_response(),
            Err(_) => return identity::Rejection::Unavailable.into_response(),
        };
    if !crate::code_routes::feature(app, server_features::Feature::CodeHarness) {
        return reply::error(StatusCode::NOT_FOUND, "Not found", true);
    }
    let user = id.user.id.clone();
    match parts.method {
        Method::GET => {
            let (a, u) = (Arc::clone(app), user);
            match tokio::task::spawn_blocking(move || load(&a, &u)).await {
                Ok(Known::Profile(profile)) => reply::json(StatusCode::OK, &view(&profile), true),
                _ => reply::error(StatusCode::SERVICE_UNAVAILABLE, UNREADABLE, true),
            }
        }
        Method::PUT => {
            // Only the signed-in app changes what coding agents may do. A token that acts as this
            // person (a native client, a script, a connector) can read the profile but not loosen
            // it, so nothing a task is handed can widen its own permissions.
            if !may_change(&id.credential) {
                return reply::error(StatusCode::FORBIDDEN, SESSION_ONLY, true);
            }
            let Ok(read) = crate::account_routes::read_body(body, BODY_LIMIT).await else {
                return reply::error(StatusCode::BAD_REQUEST, "unreadable body", true);
            };
            if read.over {
                return reply::error(StatusCode::PAYLOAD_TOO_LARGE, "body too large", true);
            }
            let modes = match asked(&read.bytes) {
                Ok(modes) => modes,
                Err(refused) => {
                    return reply::error(StatusCode::BAD_REQUEST, refused.message(), true)
                }
            };
            let (a, u) = (Arc::clone(app), user);
            let saved = tokio::task::spawn_blocking(move || {
                save(&a, &u, &modes)?;
                match load(&a, &u) {
                    Known::Profile(profile) => Ok(profile),
                    Known::Unreadable => Err(()),
                }
            })
            .await;
            match saved {
                Ok(Ok(profile)) => reply::json(StatusCode::OK, &view(&profile), true),
                _ => reply::error(StatusCode::SERVICE_UNAVAILABLE, UNSAVED, true),
            }
        }
        _ => reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_body_that_is_not_a_policy_object_is_refused() {
        for bad in [
            "",
            "[]",
            "{}",
            "{\"policy\":[]}",
            "{\"policy\":\"ask\"}",
            "nope",
        ] {
            assert_eq!(asked(bad.as_bytes()).unwrap_err(), Refused::Shape, "{bad}");
        }
    }

    #[test]
    fn an_always_write_is_refused_and_unknown_values_are_ask() {
        for write in ["edit_workspace", "shell", "os_actions"] {
            let body = format!(r#"{{"policy":{{"{write}":"always"}}}}"#);
            assert_eq!(
                asked(body.as_bytes()).unwrap_err(),
                Refused::Write,
                "{write}"
            );
        }
        for held in ["network", "mcp_tools"] {
            let body = format!(r#"{{"policy":{{"{held}":"always"}}}}"#);
            assert_eq!(asked(body.as_bytes()).unwrap_err(), Refused::Held, "{held}");
        }
        let modes = asked(
            br#"{"policy":{"read_workspace":"always","network":"never","edit_workspace":7,"shell":"banana"}}"#,
        )
        .unwrap();
        let mode = |c: &str| modes.iter().find(|(n, _)| *n == c).unwrap().1;
        assert_eq!(modes.len(), 7);
        assert_eq!(mode("read_workspace"), policy::Mode::Always);
        assert_eq!(mode("network"), policy::Mode::Never);
        assert_eq!(mode("edit_workspace"), policy::Mode::Ask);
        assert_eq!(mode("shell"), policy::Mode::Ask);
        assert_eq!(mode("os_actions"), policy::Mode::Ask);
    }

    #[test]
    fn only_a_signed_in_session_may_change_the_profile() {
        use server_auth::Credential;
        let session = Credential::Session {
            id_hash: "h".into(),
            csrf_hash: "c".into(),
            credential_epoch: None,
        };
        let device = Credential::Device {
            grant_id: "g".into(),
            client_name: "Mac".into(),
            expires_at: 0,
        };
        assert!(may_change(&session));
        assert!(!may_change(&device));
        assert!(!may_change(&Credential::Legacy));
    }

    #[test]
    fn a_view_names_every_category() {
        let v = view(&Profile::from_rows([("code:network", "block")]));
        let p = v.get("policy").unwrap().as_object().unwrap();
        assert_eq!(p.len(), 7);
        assert_eq!(p.get("network").unwrap(), "never");
        // No row: what the harness does today.
        assert_eq!(p.get("read_workspace").unwrap(), "always");
        assert_eq!(p.get("shell").unwrap(), "ask");
    }
}
