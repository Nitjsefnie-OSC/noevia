//! `PUT /api/providers/{id}/models/{modelId}` (plan 2026-12-02 §7.5, behind `aiProviders`): one
//! model's per-row choices, `{hidden?: boolean, favourite?: boolean}`, answered with the model's
//! state after the change, `{id, hidden, favourite}`.
//!
//! - The session gate first (401, CSRF), as Node answered this path shape; then `aiProviders` off
//!   is `404 not found`.
//! - Then the row as the caller's merged view shows it: 404 without one; a sign-in-managed row is
//!   400; a row in `shared-providers.json` needs an administrator (403); a private row is its
//!   owner's (another account's private rows are not in the view: 404). The `lemonade` alias is
//!   400, as for the other provider edits.
//! - The default (engine) row (noevia-rs#960) is kept like a shared row: administrators only (a
//!   member gets 403), its choices in the shared store under the default row's id. Its other edits
//!   keep their refusals (provider_routes.rs).
//! - The model id is the last path segment, `decodeURIComponent`-decoded, so an id holding `/`
//!   travels as `%2F` (a raw `/` makes another path, which is not this route); `:` may be raw or
//!   `%3A`. It must be 1-200 UTF-16 units without control characters, as the status listing keeps,
//!   and never `__proto__`, `constructor` or `prototype` (a reader may hold the map as a plain JS
//!   object).
//! - The choices live in their own files, never on the rows (which hold the sealed keys, so a click
//!   must not rewrite a key file): `shared-provider-model-prefs.json` beside
//!   `shared-providers.json` for shared rows and the default row, and the account's
//!   `users/<id>/provider-model-prefs.json` for its private rows (server-projects
//!   `provider_model_prefs`). One locked read-modify-write with an atomic write; the row is checked
//!   again inside that lock. A model with neither choice left is dropped from the map, and a
//!   provider's map when it is empty. A provider keeps choices for at most 1000 models.
//! - `GET /api/providers/status` puts both flags on each model of the row (provider_status.rs).
//! - A `modelPrefs` field left on a row by an earlier build of this branch (never released) is
//!   ignored and never written.

use crate::provider_routes::{self, edit_refusal, has_string_id, view};
use crate::provider_test_routes::{read_body, BodyError};
use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use js_json::{wtf16, JValue};
use server_projects::provider_model_prefs::{self, Prefs};
use server_projects::provider_rows;
use server_projects::store::{self, StoreError};
use std::path::PathBuf;
use std::sync::Arc;

pub const ROUTE: &str = "/api/providers/{id}/models/{modelId}";
const PREFIX: &str = "/api/providers/";
/// A provider keeps choices for at most this many models.
const MAX_MODELS: usize = 1000;
const MODEL_ID_MAX: usize = 200;

fn answer(status: u16, body: &JValue) -> Response<Body> {
    reply::json_text(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        wtf16::stringify(body).unwrap_or_default(),
        true,
    )
}

fn error(status: u16, message: &str) -> Response<Body> {
    answer(
        status,
        &JValue::obj([("error", JValue::Str(message.into()))]),
    )
}

/// `(provider segment, model segment)` of `/api/providers/<one>/models/<one>`, still encoded.
fn segments(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix(PREFIX)?;
    let (provider, rest) = rest.split_once('/')?;
    let model = rest.strip_prefix("models/")?;
    (!provider.is_empty() && !model.is_empty() && !model.contains('/')).then_some((provider, model))
}

/// Whether `path` is this route's (checked before the provider registry's own routes).
pub fn owns(path: &str) -> bool {
    segments(path).is_some()
}

/// Keys a reader holding the map as a plain JS object would mistake for its own machinery.
const RESERVED_IDS: [&str; 3] = ["__proto__", "constructor", "prototype"];

/// A model id as the status listing keeps one, and never a [`RESERVED_IDS`] name.
fn valid_model_id(id: &str) -> bool {
    !id.is_empty()
        && wtf16::len(id) <= MODEL_ID_MAX
        && !id.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
        && !RESERVED_IDS.contains(&id)
}

/// The two choices a body asks for: `None` keeps the stored one.
#[derive(Clone, Copy)]
struct Change {
    hidden: Option<bool>,
    favourite: Option<bool>,
}

fn parse_change(body: &JValue) -> Result<Change, &'static str> {
    let flag = |key: &str| match body.get(key) {
        JValue::Undefined => Ok(None),
        JValue::Bool(b) => Ok(Some(*b)),
        _ => Err(()),
    };
    let hidden = flag("hidden").map_err(|()| "hidden must be a boolean")?;
    let favourite = flag("favourite").map_err(|()| "favourite must be a boolean")?;
    Ok(Change { hidden, favourite })
}

enum Outcome {
    Done { hidden: bool, favourite: bool },
    Refused(u16, &'static str),
}

/// The change to one provider's map, inside the prefs file's lock: `(outcome, whether the file
/// changes)`.
fn apply(prefs: &mut Prefs, provider: &str, model: &str, change: Change) -> (Outcome, bool) {
    let mut models = match provider_model_prefs::for_provider(prefs, provider) {
        JValue::Obj(m) => m.clone(),
        _ => Vec::new(),
    };
    let current = models
        .iter()
        .find(|(k, _)| k == model)
        .map(|(_, v)| v.clone())
        .unwrap_or(JValue::Undefined);
    let was = |key: &str| matches!(current.get(key), JValue::Bool(true));
    let hidden = change.hidden.unwrap_or_else(|| was("hidden"));
    let favourite = change.favourite.unwrap_or_else(|| was("favourite"));
    if (was("hidden"), was("favourite")) == (hidden, favourite) {
        return (Outcome::Done { hidden, favourite }, false);
    }
    let known = models.iter().any(|(k, _)| k == model);
    if !known && models.len() >= MAX_MODELS {
        return (
            Outcome::Refused(400, "too many models with choices on this provider"),
            false,
        );
    }
    let mut entry: Vec<(String, JValue)> = Vec::new();
    if hidden {
        entry.push(("hidden".into(), JValue::Bool(true)));
    }
    if favourite {
        entry.push(("favourite".into(), JValue::Bool(true)));
    }
    if entry.is_empty() {
        models.retain(|(k, _)| k != model);
    } else if known {
        for (k, v) in &mut models {
            if k == model {
                *v = JValue::Obj(entry.clone());
            }
        }
    } else {
        models.push((model.to_owned(), JValue::Obj(entry)));
    }
    if models.is_empty() {
        prefs.retain(|(k, _)| k != provider);
    } else {
        wtf16::set(prefs, provider, JValue::Obj(models));
    }
    (Outcome::Done { hidden, favourite }, true)
}

/// Where a row's choices are kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Store {
    /// `shared-provider-model-prefs.json`: rows in `shared-providers.json`, and the default row.
    Shared,
    /// The account's `provider-model-prefs.json`: its private rows.
    User,
}

/// The row check again, inside the prefs file's lock: the row is still where it was and the caller
/// may still edit it. The default row is always there (it lives in the deployment).
fn still_editable(
    data_dir: &std::path::Path,
    user: &str,
    provider: &str,
    is_default: bool,
    where_: Store,
    admin: bool,
) -> Option<(u16, &'static str)> {
    if is_default {
        return (!admin).then_some((403, DEFAULT_ADMIN_ONLY));
    }
    let row = match where_ {
        Store::Shared => provider_rows::read_shared(data_dir)
            .unwrap_or_default()
            .into_iter()
            .find(|r| has_string_id(r, provider)),
        Store::User => store::user_dir(data_dir, user)
            .ok()
            .and_then(|dir| provider_rows::read_user(&dir).ok())
            .unwrap_or_default()
            .into_iter()
            .find(|r| has_string_id(r, provider) && !r.get("shared").truthy()),
    };
    match row {
        None => Some((404, "no such provider")),
        Some(r) => edit_refusal(&r, admin, where_ == Store::Shared),
    }
}

const DEFAULT_ADMIN_ONLY: &str = "Only an administrator can change the default provider's models.";

fn store_failed(e: &StoreError) -> Response<Body> {
    match e {
        StoreError::Busy => error(503, "The project store is busy. Try again shortly."),
        StoreError::Gone => error(
            503,
            "Your account is still being set up; try again in a moment.",
        ),
        StoreError::Corrupt | StoreError::Unsupported => error(
            500,
            "The model choices file is damaged; nothing was changed.",
        ),
        _ => error(500, "Internal error"),
    }
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let Some((provider_seg, model_seg)) = segments(&path) else {
        return error(404, "not found");
    };
    let (provider_seg, model_seg) = (provider_seg.to_owned(), model_seg.to_owned());
    let Some(data_dir) = app.config.data_dir.clone() else {
        return identity::Rejection::Unavailable.into_response();
    };
    let method = req.method().clone();
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gate_path = path.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gate_path, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    // After the session gate, as Node answered this path shape (residual grid): 401 and the CSRF
    // refusal first, then 404 while the flag is off.
    if !app.config.ai_providers {
        return error(404, "not found");
    }
    if method != Method::PUT {
        let mut res = error(405, "Method not allowed");
        res.headers_mut().insert(
            axum::http::header::ALLOW,
            axum::http::HeaderValue::from_static("PUT"),
        );
        return res;
    }
    let user = id.user.id.clone();
    let admin = id.user.role == server_auth::Role::Admin;
    let Some(provider) = crate::provider_models_routes::decode_component(&provider_seg) else {
        return error(400, "no such provider");
    };
    let Some(model) = crate::provider_models_routes::decode_component(&model_seg) else {
        return error(400, "invalid model id");
    };
    if !valid_model_id(&model) {
        return error(400, "invalid model id");
    }
    if provider == "lemonade" {
        return error(400, "the default provider cannot be edited");
    }
    // noevia-rs#960: the default (engine) row keeps its choices in the shared store, like a shared
    // row (administrators only); its other edits keep their refusals.
    let is_default = provider == provider_routes::deployment().id;
    let where_ = if is_default {
        if !admin {
            return error(403, DEFAULT_ADMIN_ONLY);
        }
        Store::Shared
    } else {
        // The refusals that come before the body is read, from the caller's view.
        let (d, u, p) = (data_dir.clone(), user.clone(), provider.clone());
        let found = tokio::task::spawn_blocking(move || {
            let keys = crate::provider_deployment::load_keys(&d);
            view(&d, &u, keys.as_ref(), &provider_routes::deployment())
                .into_iter()
                .find(|r| has_string_id(&r.raw, &p))
        })
        .await;
        let Ok(found) = found else {
            return error(500, "Internal error");
        };
        let Some(row) = found else {
            return error(404, "no such provider");
        };
        // The file the row lives in decides the store (and the auth), not the row's own flag.
        if let Some((status, message)) = edit_refusal(&row.raw, admin, row.from_shared_file) {
            return error(status, message);
        }
        if row.from_shared_file {
            Store::Shared
        } else {
            Store::User
        }
    };
    let bytes = match read_body(body).await {
        Ok(b) => b,
        Err(BodyError::TooLarge) => return error(413, "Request exceeds size limit"),
        Err(BodyError::Failed) => return error(400, "invalid JSON"),
    };
    let parsed = match wtf16::parse(&String::from_utf8_lossy(&bytes)) {
        Ok(v @ JValue::Obj(_)) => v,
        Ok(_) => return error(400, "request body must be a JSON object"),
        Err(_) => return error(400, "invalid JSON"),
    };
    let change = match parse_change(&parsed) {
        Ok(c) => c,
        Err(e) => return error(400, e),
    };
    let model_for_write = model.clone();
    let work = tokio::task::spawn_blocking(move || {
        let data_dir: PathBuf = data_dir;
        let step = |prefs: &mut Prefs| {
            if let Some((status, message)) =
                still_editable(&data_dir, &user, &provider, is_default, where_, admin)
            {
                return (Outcome::Refused(status, message), false);
            }
            apply(prefs, &provider, &model_for_write, change)
        };
        let switch = server_store::RustProjects::owned();
        match where_ {
            Store::Shared => provider_model_prefs::update_shared(&data_dir, switch, step),
            Store::User => match store::user_dir(&data_dir, &user) {
                Ok(dir) => provider_model_prefs::update_user(&dir, switch, step),
                Err(e) => Err(e),
            },
        }
    });
    // Awaited as a spawned task: a client that leaves mid-request cannot strand the write.
    match crate::egress::spawn_in_context(work).await {
        Ok(Ok(Ok(Outcome::Done { hidden, favourite }))) => answer(
            200,
            &JValue::obj([
                ("id", JValue::Str(model)),
                ("hidden", JValue::Bool(hidden)),
                ("favourite", JValue::Bool(favourite)),
            ]),
        ),
        Ok(Ok(Ok(Outcome::Refused(status, message)))) => error(status, message),
        Ok(Ok(Err(e))) => store_failed(&e),
        _ => error(500, "Internal error"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn the_model_segment_is_one_encoded_segment() {
        assert_eq!(
            segments("/api/providers/p1/models/org%2Fm%3Aq4"),
            Some(("p1", "org%2Fm%3Aq4"))
        );
        assert_eq!(
            segments("/api/providers/p1/models/a:b"),
            Some(("p1", "a:b"))
        );
        assert_eq!(segments("/api/providers/p1/models/a/b"), None);
        assert_eq!(segments("/api/providers/p1/models/"), None);
        assert_eq!(segments("/api/providers/p1/models"), None);
        assert_eq!(segments("/api/providers/slots/status"), None);
        assert!(!owns("/api/providers/p1"));
    }

    #[test]
    fn choices_merge_and_an_empty_map_is_dropped() {
        let mut prefs: Prefs = Vec::new();
        let set = |hidden, favourite| Change { hidden, favourite };
        let (out, changed) = apply(&mut prefs, "p", "a/b", set(Some(true), None));
        assert!(changed);
        assert!(matches!(
            out,
            Outcome::Done {
                hidden: true,
                favourite: false
            }
        ));
        let (out, _) = apply(&mut prefs, "p", "a/b", set(None, Some(true)));
        assert!(matches!(
            out,
            Outcome::Done {
                hidden: true,
                favourite: true
            }
        ));
        assert_eq!(
            provider_model_prefs::for_provider(&prefs, "p")
                .get("a/b")
                .get("favourite"),
            &JValue::Bool(true)
        );
        let (_, changed) = apply(&mut prefs, "p", "a/b", set(None, Some(true)));
        assert!(!changed, "no change writes nothing");
        apply(&mut prefs, "p", "a/b", set(Some(false), Some(false)));
        assert!(prefs.is_empty(), "the empty provider map is dropped");
    }

    #[test]
    fn a_provider_keeps_at_most_a_thousand_models() {
        let mut prefs: Prefs = Vec::new();
        let on = Change {
            hidden: Some(true),
            favourite: None,
        };
        for i in 0..MAX_MODELS {
            apply(&mut prefs, "p", &format!("m{i}"), on);
        }
        let (out, changed) = apply(&mut prefs, "p", "one-more", on);
        assert!(matches!(out, Outcome::Refused(400, _)));
        assert!(!changed);
        // Another provider has its own allowance.
        let (out, _) = apply(&mut prefs, "q", "one-more", on);
        assert!(matches!(out, Outcome::Done { hidden: true, .. }));
    }

    #[test]
    fn reserved_object_names_are_not_model_ids() {
        for id in ["__proto__", "constructor", "prototype", "", "a\u{7f}"] {
            assert!(!valid_model_id(id), "{id}");
        }
        assert!(valid_model_id("org/model:Q4"));
        assert!(valid_model_id("constructor-7b"));
        assert!(valid_model_id(&"x".repeat(MODEL_ID_MAX)));
        assert!(!valid_model_id(&"x".repeat(MODEL_ID_MAX + 1)));
    }

    #[test]
    fn the_row_is_checked_again_inside_the_lock() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("shared-providers.json"),
            r#"{"providers":[{"id":"s","label":"L","shared":true}]}"#,
        )
        .unwrap();
        let d = root.path();
        assert_eq!(
            still_editable(d, "u", "s", false, Store::Shared, false).map(|r| r.0),
            Some(403)
        );
        assert_eq!(
            still_editable(d, "u", "s", false, Store::Shared, true),
            None
        );
        assert_eq!(
            still_editable(d, "u", "gone", false, Store::Shared, true).map(|r| r.0),
            Some(404)
        );
        assert_eq!(
            still_editable(d, "u", "default", true, Store::Shared, false).map(|r| r.0),
            Some(403)
        );
        assert_eq!(
            still_editable(d, "u", "default", true, Store::Shared, true),
            None
        );
    }
}
