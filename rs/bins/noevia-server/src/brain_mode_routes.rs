//! `GET /api/engine/brain-mode`, "Work mode" on screen: whether the two sessions of the chat model share
//! one memory (`single`) or have one each (`split`), and what each model could do.
//!
//! Signed-in accounts only, and 404 while the `engineView` switch is off. Members do not get the list of
//! models. Read-only: the mode cannot be changed yet, so `setting` is always `single` and `canChange` is
//! false. Everything comes from the router's `/models` listing, which loads and wakes nothing.
//!
//! No model is offered a split yet: that needs a measured load of the exact setup, so `split.can` is true
//! only for a model that runs that way now.

use crate::chat_prepare_native::{
    parse_kv_unified_from_args, parse_parallel_from_args, per_slot_ctx_from_row, preset_kv_unified,
};
use crate::model_header_kind::{cached_row_kind, SidecarSources};
use crate::model_sizing::Sizing;
use crate::model_state_routes::{args_of, data_rows, hash_id, id_of, resident, RowKinds};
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
    split: bool,
    context: Option<u32>,
}

/// The chat models of a listing, by the rule of the installed list (file header, flags, presets, roles
/// and service assignments; never the name). Blocking: reads the presets and the files' headers.
fn models(sizing: &Sizing, sources: &SidecarSources, listing: &Read) -> Option<Vec<Model>> {
    let rows = data_rows(listing)?;
    let rows = rows.get(..MAX_MODELS).unwrap_or(rows);
    let kinds = RowKinds::read(sizing, sources, rows);
    let presets = kinds.presets.as_ref().map(|p| p.text.as_str());
    let chat = |row: &Row, id: &str| {
        kinds.kind(row, None).is_chat_capable()
            && cached_row_kind(id).is_none_or(|k| k.is_chat_capable())
    };
    Some(
        rows.iter()
            .filter_map(|row| {
                let id = id_of(row).filter(|id| {
                    !id.is_empty() && id.len() <= MAX_ID && !hash_id(id) && chat(row, id)
                })?;
                let args = args_of(row);
                let shared = parse_kv_unified_from_args(&args)
                    .or_else(|| presets.and_then(|text| preset_kv_unified(text, &id)))
                    .unwrap_or(false);
                Some(Model {
                    active: resident(row),
                    split: parse_parallel_from_args(&args) >= 2 && !shared,
                    context: per_slot_ctx_from_row(row, &args, presets, &id),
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
            "can": m.split,
            "reason": if m.split { "measured" } else { "notMeasured" },
            "contextPerSession": m.context,
            "shortMiB": null,
            "slowerReadingPct": null,
            "slowerWritingPct": null,
        },
    })
}

fn view(models: Option<&[Model]>, admin: bool) -> Value {
    let active = models.and_then(|m| m.iter().find(|m| m.active));
    let mut out = json!({
        "setting": "single",
        "running": active.map(|m| if m.split { "split" } else { "single" }),
        "state": if models.is_some() { "ready" } else { "unavailable" },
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
    if app.identity.authenticator().is_some() && !server_auth::request::could_authenticate(&creds) {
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
