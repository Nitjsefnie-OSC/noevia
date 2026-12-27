//! The auto-tune queue: models whose download asked for a placement, waiting for an owner's OK.
//!
//! - `GET /api/models/autotune/queue`: `{items:[{id, model, repo, file, state, reason, card}]}`,
//!   newest download first. 404 without the tuning engine or the model management service.
//! - `POST /api/models/autotune/queue/{id}/start` `{confirmPause:true}`: keeps the model's card files
//!   beside the tuner and starts that one tune, within the download's placement.
//!
//! Administrators only. Nothing here starts by itself, and no tune changes which model is in use.
//! The records are the model management service's (`/api/v1/setups`).

use crate::autoengine_tune::Layout;
use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use js_json::{wtf16, JValue};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub const PATH: &str = "/api/models/autotune/queue";
/// The route pattern of one item's start.
pub const START: &str = "/api/models/autotune/queue/{id}/start";
const UNAVAILABLE: &str = "Auto-tune is unavailable";
const NOT_ADMIN: &str = "administrator required";
const NO_RECORDS: &str = "The model management service did not answer.";
const BODY_LIMIT: usize = 1024;
const DEADLINE: Duration = Duration::from_secs(10);
const CARD_DEADLINE: Duration = Duration::from_secs(75);

/// The item id of a start path.
pub fn start_id(path: &str) -> Option<&str> {
    path.strip_prefix(PATH)?
        .strip_prefix('/')?
        .strip_suffix("/start")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

pub fn matches(path: &str) -> bool {
    path == PATH || start_id(path).is_some()
}

fn error(status: StatusCode, message: &str) -> Response<Body> {
    reply::error(status, message, true)
}

fn text(status: u16, body: &JValue) -> Response<Body> {
    reply::json_text(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        wtf16::stringify(body).unwrap_or_default(),
        true,
    )
}

/// The model management service's setup records.
async fn records(app: &App) -> Option<Vec<Value>> {
    let (200, body) =
        crate::model_routes::manager(app, Method::GET, "/api/v1/setups", None, DEADLINE).await?
    else {
        return None;
    };
    body.get("items")?.as_array().cloned()
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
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
    if id.user.role != server_auth::Role::Admin {
        return error(StatusCode::FORBIDDEN, NOT_ADMIN);
    }
    let Some(tuner) = app.config.autoengine.clone() else {
        return error(StatusCode::NOT_FOUND, UNAVAILABLE);
    };
    if !app.config.models.model_loader {
        return error(StatusCode::NOT_FOUND, UNAVAILABLE);
    }
    let start = start_id(&path).and_then(server_projects::js::decode_uri_component);
    let wanted = if start.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    if parts.method != wanted {
        return error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    let confirm = match &start {
        None => None,
        Some(_) => {
            let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
                return error(StatusCode::PAYLOAD_TOO_LARGE, "That request is too large.");
            };
            let sent: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Some(sent.get("confirmPause") == Some(&Value::Bool(true)))
        }
    };
    if confirm == Some(false) {
        return error(
            StatusCode::BAD_REQUEST,
            "Confirm that local chat pauses while the tune runs.",
        );
    }
    let Some(records) = records(app).await else {
        return error(StatusCode::BAD_GATEWAY, NO_RECORDS);
    };
    let Some(model) = start else {
        return match tuner.queue(&records).await {
            Ok(items) => {
                reply::json_text(StatusCode::OK, json!({ "items": items }).to_string(), true)
            }
            Err(message) => error(StatusCode::BAD_GATEWAY, message),
        };
    };
    let Some(record) = records
        .iter()
        .find(|r| r.get("section").and_then(Value::as_str) == Some(model.as_str()))
    else {
        return error(StatusCode::NOT_FOUND, "That model is not in the queue.");
    };
    let router_path = tuner.router_path_for(&model).await;
    match tuner.protection_for(&model, router_path.as_deref()).await {
        Ok(Some(protection)) => return error(StatusCode::CONFLICT, protection.reason()),
        Err(err) => {
            return error(
                StatusCode::from_u16(err.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                err.message(),
            );
        }
        Ok(None) => {}
    }
    let layout = match record.get("mode").and_then(Value::as_str) {
        Some("single-gpu") => Layout::OneCard,
        Some("all-gpus") => Layout::AllCards,
        _ => Layout::Free,
    };
    // The card's files, so the tune carries its sampling. A card that cannot be read now does not
    // hold the tune: the download already wrote the card's settings.
    let card = format!(
        "/api/v1/setups/{}/card",
        crate::model_manager_scan::encode_component(&model)
    );
    if let Some((200, card)) =
        crate::model_routes::manager(app, Method::GET, &card, None, CARD_DEADLINE).await
    {
        let (keeper, name) = (Arc::clone(&tuner), model.clone());
        let _ = tokio::task::spawn_blocking(move || keeper.store_card(&name, &card)).await;
    }
    let body = JValue::obj([
        ("model", JValue::from(model.as_str())),
        ("confirmPause", JValue::Bool(true)),
    ]);
    let (status, answer) = tuner.start_within(&body, layout).await;
    text(status, &answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_queue_paths_match() {
        assert!(matches(PATH));
        assert_eq!(
            start_id("/api/models/autotune/queue/a%20b/start"),
            Some("a%20b")
        );
        for other in [
            "/api/models/autotune/queue/",
            "/api/models/autotune/queue//start",
            "/api/models/autotune/queue/a/b/start",
            "/api/models/autotune/queue/a",
            "/api/models/autotune/queuex/a/start",
            "/api/models/autotune",
        ] {
            assert!(!matches(other), "{other}");
        }
    }
}
