//! Pre-tune snapshot listing and restore ("Put back my settings"):
//!
//! - `GET /api/models/autotune/snapshots`: lists models that have a saved pre-tune snapshot
//!   (`{snapshots: [{model, savedAt, iniRevision}]}`).
//! - `POST /api/models/autotune/restore` `{model}`: restores the model's exact pre-tune
//!   `models.ini` section atomically under a maintenance hold and reloads the router.
//!
//! Administrators only. Refuses while an active tune job is running on that model (`409`),
//! refuses invalid or path-traversal model names (`400`), and refuses missing snapshots (`404`).

use crate::autotune_snapshots::{self, SnapshotError};
use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{header, HeaderValue, Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use serde_json::{json, Value};
use std::sync::Arc;

pub const PATH: &str = "/api/models/autotune/restore";
pub const SNAPSHOTS: &str = "/api/models/autotune/snapshots";
const UNAVAILABLE: &str = "Auto-tune is unavailable";
const NOT_ADMIN: &str = "administrator required";
const BODY_LIMIT: usize = 16 * 1024;

pub fn matches(path: &str) -> bool {
    path == PATH || path == SNAPSHOTS
}

fn no_store(mut res: Response<Body>) -> Response<Body> {
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn error(status: StatusCode, message: &str) -> Response<Body> {
    no_store(reply::error(status, message, true))
}

fn autotune_available(app: &App) -> bool {
    (app.config.autoengine.is_some() || app.config.autotune.is_some())
        && app.config.maint.ini.is_some()
}

fn is_tuning_or_calibrating(app: &App, model: &str) -> bool {
    if app
        .config
        .autoengine
        .as_ref()
        .is_some_and(|t| t.is_tuning_model(model))
    {
        return true;
    }
    if app
        .config
        .autotune
        .as_ref()
        .is_some_and(|n| n.is_tuning_model(model))
    {
        return true;
    }
    if let Some(cal) = app.config.calibration.as_ref() {
        if cal.starting() || cal.recovering() {
            return true;
        }
        let job = cal.job();
        if job.get("status").as_str() == Some("running") {
            if job.get("model").as_str() == Some(model) {
                return true;
            }
            if autotune_runner::js::items(job.get("models"))
                .iter()
                .any(|m| m.get("model").as_str() == Some(model))
            {
                return true;
            }
        }
    }
    false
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
    let is_restore = path == PATH;
    if is_restore {
        crate::auto_roles_routes::invalidate_model_reads(app).await;
    }
    if id.user.role != server_auth::Role::Admin {
        return error(StatusCode::FORBIDDEN, NOT_ADMIN);
    }
    if is_restore && parts.method != Method::OPTIONS {
        crate::model_manager_scan::clear(app).await;
    }
    let wanted = if is_restore {
        Method::POST
    } else {
        Method::GET
    };
    if parts.method != wanted {
        return error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    if !autotune_available(app) {
        return error(StatusCode::NOT_FOUND, UNAVAILABLE);
    }
    if !is_restore {
        let maint = Arc::clone(&app.config.maint);
        let list = tokio::task::spawn_blocking(move || autotune_snapshots::list(&maint))
            .await
            .unwrap_or_default();
        return no_store(reply::json_text(
            StatusCode::OK,
            json!({ "snapshots": list }).to_string(),
            true,
        ));
    }

    let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "That request is too large.");
    };
    let parsed: Value = match serde_json::from_slice::<Value>(&bytes) {
        Ok(v) if v.is_object() => v,
        _ => return error(StatusCode::BAD_REQUEST, "invalid JSON"),
    };
    let Some(model) = parsed.get("model").and_then(Value::as_str) else {
        return error(StatusCode::BAD_REQUEST, "Invalid model name.");
    };
    if autotune_snapshots::validate_model_name(model).is_err() {
        return error(StatusCode::BAD_REQUEST, "Invalid model name.");
    }
    if is_tuning_or_calibrating(app, model) {
        return error(
            StatusCode::CONFLICT,
            "Auto-tune is currently running for this model. Cancel it before restoring settings.",
        );
    }
    let maint = Arc::clone(&app.config.maint);
    let model_owned = model.to_owned();
    let snap =
        match tokio::task::spawn_blocking(move || autotune_snapshots::read(&maint, &model_owned))
            .await
        {
            Ok(Ok(Some(s))) => s,
            Ok(Ok(None)) => {
                return error(
                    StatusCode::NOT_FOUND,
                    "No saved pre-tune settings found for this model.",
                );
            }
            Ok(Err(SnapshotError::InvalidName)) => {
                return error(StatusCode::BAD_REQUEST, "Invalid model name.");
            }
            _ => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Saved pre-tune settings could not be read.",
                );
            }
        };

    let app_busy = Arc::clone(app);
    let model_busy = model.to_owned();
    let answer = app
        .config
        .maint
        .restore_autotune_section(model, &snap, move || {
            is_tuning_or_calibrating(&app_busy, &model_busy)
        })
        .await;
    if answer.status == 200 {
        if let Some(tuner) = app.config.autoengine.as_ref() {
            tuner.clear_model_history(model);
        }
        if let Some(native) = app.config.autotune.as_ref() {
            native.clear_model_history(model);
        }
        crate::auto_roles_routes::invalidate_model_reads(app).await;
        crate::model_manager_scan::clear(app).await;
    }
    no_store(reply::json_text(
        StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        answer.body,
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_restore_and_snapshots_paths_match() {
        assert!(matches(PATH));
        assert!(matches(SNAPSHOTS));
        for other in [
            "/api/models/autotune/restore/",
            "/api/models/autotune/snapshots/",
            "/api/models/autotune/restore/foo",
            "/api/models/autotune",
        ] {
            assert!(!matches(other), "{other}");
        }
    }
}
