use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post},
    Json, Router,
};
use noevia_browser_sidecar::{SessionError, SessionManager};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
struct AppState {
    mgr: SessionManager,
    token: String,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn auth_ok(headers: &HeaderMap, expected: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .is_some_and(|tok| tok == expected)
}

fn caller_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-noevia-user")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn map_err(e: SessionError) -> (StatusCode, Json<Value>) {
    match e {
        SessionError::CapReached => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": "maximum concurrent browser sessions reached (2)"})),
        ),
        SessionError::NotFound => (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))),
        SessionError::Forbidden => (StatusCode::FORBIDDEN, Json(json!({"error": "forbidden"}))),
        SessionError::BadUrl(u) => (StatusCode::BAD_REQUEST, Json(json!({"error": u.as_str()}))),
    }
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true}))
}

async fn list_sessions(
    State(st): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !auth_ok(&headers, &st.token) {
        return Err((StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"}))));
    }
    let Some(user) = caller_id(&headers) else {
        return Err((StatusCode::FORBIDDEN, Json(json!({"error": "missing user"}))));
    };
    let sessions = st.mgr.list_for_user(&user, now_ms());
    Ok(Json(json!({"sessions": sessions})))
}

async fn create_session(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    if !auth_ok(&headers, &st.token) {
        return Err((StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"}))));
    }
    let Some(user) = caller_id(&headers) else {
        return Err((StatusCode::FORBIDDEN, Json(json!({"error": "missing user"}))));
    };
    let run_id = body.get("runId").and_then(Value::as_str).map(str::to_owned);
    let url = body.get("url").and_then(Value::as_str);
    let sess = st.mgr.create(&user, run_id, url, now_ms()).map_err(map_err)?;
    Ok((StatusCode::CREATED, Json(json!({"session": sess}))))
}

async fn action_session(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !auth_ok(&headers, &st.token) {
        return Err((StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"}))));
    }
    let Some(user) = caller_id(&headers) else {
        return Err((StatusCode::FORBIDDEN, Json(json!({"error": "missing user"}))));
    };
    let kind = body.get("kind").and_then(Value::as_str).unwrap_or("");
    let url = body.get("url").and_then(Value::as_str);
    let sess = st.mgr.action(&user, &id, kind, url, now_ms()).map_err(map_err)?;
    Ok(Json(json!({"session": sess})))
}

async fn delete_session(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !auth_ok(&headers, &st.token) {
        return Err((StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"}))));
    }
    let Some(user) = caller_id(&headers) else {
        return Err((StatusCode::FORBIDDEN, Json(json!({"error": "missing user"}))));
    };
    st.mgr.delete(&user, &id, now_ms()).map_err(map_err)?;
    Ok(Json(json!({"deleted": true})))
}

#[tokio::main]
async fn main() {
    let bind = std::env::var("BROWSER_SIDECAR_BIND").unwrap_or_else(|_| "0.0.0.0:8060".to_owned());
    let token = std::env::var("BROWSER_SIDECAR_TOKEN").unwrap_or_default();
    let allow: Vec<String> = std::env::var("BROWSER_EGRESS_ALLOWLIST")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let state = AppState {
        mgr: SessionManager::new(allow),
        token,
    };
    let app = Router::new()
        .route("/health", get(health))
        .route("/sessions", get(list_sessions).post(create_session))
        .route("/sessions/{id}/action", post(action_session))
        .route("/sessions/{id}", delete(delete_session))
        .with_state(state);
    if let Ok(listener) = tokio::net::TcpListener::bind(&bind).await {
        let _ = axum::serve(listener, app).await;
    }
}
