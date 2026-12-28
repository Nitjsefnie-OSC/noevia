//! `GET /api/engine/brain-mode`, "Work mode" on screen: whether the two sessions of the chat model share
//! one memory (`single`) or have one each (`split`), and what each model could do.
//!
//! Signed-in accounts only, and 404 while the `engineView` switch is off. Members do not get the list of
//! models. Read-only: the mode cannot be changed yet, so `setting` is always `single` and `canChange` is
//! false. Everything comes from the router's `/models` listing, which loads and wakes nothing.
//!
//! No model can be split yet: that needs a measured load of the exact setup. In a split each session must
//! have the context it has in single, so a model that runs split now with the context shared out says so
//! (`smallerContext`), next to the context each session should have.

use crate::chat_prepare_native::{
    parse_kv_unified_from_args, parse_parallel_from_args, per_slot_ctx_from_row, preset_kv_unified,
};
use crate::model_header_kind::{cached_row_kind, SidecarSources};
use crate::model_sizing::Sizing;
use crate::model_state_routes::{
    args_of, data_rows, hash_id, id_of, long_pairs, model_path, resident, RowKinds,
};
use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use prompt_framing::json::Value as Row;
use serde_json::{json, Value};
use server_stats::compose::Read;
use server_stats::SharedRead;
use std::sync::Arc;
use std::time::Duration;

pub const PATH: &str = "/api/engine/brain-mode";
const TTL: Duration = Duration::from_secs(1);
const MAX_MODELS: usize = 200;
const MAX_ID: usize = 256;

pub struct Live(SharedRead<Arc<Option<Vec<Model>>>>);

impl Default for Live {
    fn default() -> Self {
        Live(SharedRead::new(TTL))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Model {
    id: String,
    /// Loaded, being loaded or asleep: the one that answers next.
    active: bool,
    /// Its file is there to say what it is. Without it, any model looks like a chat model; the installed list
    /// then says "chat" too, so its answer is no proof.
    known: bool,
    split: bool,
    /// What each session has now, and what the setting gives when it is not shared out.
    context: Option<u32>,
    whole: Option<u32>,
}

/// The chat model that runs, `None` inside when none does. `None`: more than one row could be it.
fn running(models: &[Model]) -> Option<Option<&Model>> {
    let known = models.iter().any(|m| m.active && m.known);
    let mut active = models.iter().filter(|m| m.active && m.known == known);
    match (active.next(), active.next()) {
        (first, None) => Some(first),
        _ => None,
    }
}

/// The chat models of a listing, by the rule of the installed list (file header, flags, presets, roles
/// and service assignments; never the name). Blocking: reads the presets and the files' headers.
fn models(sizing: &Sizing, sources: &SidecarSources, listing: &Read) -> Option<Vec<Model>> {
    let rows = data_rows(listing)?;
    let rows = rows.get(..MAX_MODELS).unwrap_or(rows);
    let kinds = RowKinds::read(sizing, sources, rows);
    let presets = kinds.presets.as_ref().map(|p| p.text.as_str());
    let up = |id: &str| {
        rows.iter()
            .any(|r| resident(r) && id_of(r).as_deref() == Some(id))
    };
    // A model and its long profile are one model: the profile that runs is listed, else the model itself.
    let skip: Vec<String> = long_pairs(rows, kinds.presets.as_ref())
        .into_iter()
        .map(|(long, base)| if up(&long) && !up(&base) { base } else { long })
        .collect();
    let chat = |row: &Row, id: &str| {
        kinds.kind(row, None).is_chat_capable()
            && cached_row_kind(id).is_none_or(|k| k.is_chat_capable())
    };
    Some(
        rows.iter()
            .filter_map(|row| {
                let id = id_of(row).filter(|id| {
                    !id.is_empty()
                        && id.len() <= MAX_ID
                        && !hash_id(id)
                        && !skip.contains(id)
                        && chat(row, id)
                })?;
                let args = args_of(row);
                let shared = parse_kv_unified_from_args(&args)
                    .or_else(|| presets.and_then(|text| preset_kv_unified(text, &id)))
                    .unwrap_or(false);
                let file = model_path(&args)
                    .map(str::to_owned)
                    .or_else(|| kinds.presets.as_ref().and_then(|p| p.files(&id).0));
                let sessions = parse_parallel_from_args(&args);
                let split = sessions >= 2 && !shared;
                let context = per_slot_ctx_from_row(row, &args, presets, &id);
                let share = if split { sessions } else { 1 };
                Some(Model {
                    active: resident(row),
                    known: file.is_some_and(|f| sizing.local_file_path(&f).is_some()),
                    split,
                    context,
                    whole: context.and_then(|c| u32::try_from(u64::from(c) * share).ok()),
                    id,
                })
            })
            .collect(),
    )
}

fn model_view(m: &Model) -> Value {
    json!({
        "id": m.id,
        "contextPerSession": m.context,
        "split": {
            "can": false,
            "reason": if m.active && m.split { "smallerContext" } else { "notMeasured" },
            "contextPerSession": m.whole,
            "shortMiB": null,
            "slowerReadingPct": null,
            "slowerWritingPct": null,
        },
    })
}

fn view(models: Option<&[Model]>, admin: bool) -> Value {
    let found = models.and_then(running);
    let active = found.flatten();
    let mut out = json!({
        "setting": "single",
        "running": active.map(|m| if m.split { "split" } else { "single" }),
        "state": if found.is_some() { "ready" } else { "unavailable" },
        "pending": null,
        "canChange": false,
        "revision": 0,
        "model": active.map(model_view),
        // A mode never gets a smaller context, so no chat has to be shortened for a switch.
        "switchCost": { "reloadSeconds": null, "rereadSeconds": null, "chatsToShorten": 0 },
    });
    if let (true, Some(fields)) = (admin, out.as_object_mut()) {
        fields.insert("error".into(), Value::Null);
        let list = models.unwrap_or_default().iter().map(model_view).collect();
        fields.insert("models".into(), Value::Array(list));
    }
    out
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let allow_old = app
        .identity
        .authenticator()
        .is_none_or(|a| a.config().old_cookie_names);
    if app.identity.authenticator().is_some()
        && !server_auth::request::could_authenticate_with(&creds, allow_old)
    {
        return identity::Rejection::Refused(server_auth::Refusal::Unauthorized).into_response();
    }
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gated = tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &path, now)).await;
    let account = match gated {
        Ok(Ok(account)) => account,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if !crate::code_routes::feature(app, server_features::Feature::EngineView) {
        return reply::error(StatusCode::NOT_FOUND, "Not found", true);
    }
    if parts.method != Method::GET {
        return reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true);
    }
    let sizing = Arc::clone(&app.config.sizing);
    let sources = SidecarSources::from_app(app);
    let read = move || async move {
        let listing = sizing.listing().await;
        let found = tokio::task::spawn_blocking(move || models(&sizing, &sources, &listing)).await;
        Arc::new(found.ok().flatten())
    };
    let Some(shared) = app.brain_mode.0.get(read).await else {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true);
    };
    let admin = account.user.role == server_auth::Role::Admin;
    reply::json(StatusCode::OK, &view(shared.as_deref(), admin), true)
}
