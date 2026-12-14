//! Admin-only `/api/workflows/*` routes backed by the configured `workspace_n8n` upstream.
//! Never exposes n8n credentials or upstream hostnames to clients; audited on mutating actions.
use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REQ_BYTES: usize = 64 * 1024;
const MAX_RESP_BYTES: usize = 2 * 1024 * 1024;

pub fn owns(path: &str) -> bool {
    path == "/api/workflows"
        || path == "/api/workflows/executions"
        || parse_action(path).is_some()
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

enum Action<'a> {
    Active(&'a str),
    Run(&'a str),
}

fn parse_action(path: &str) -> Option<Action<'_>> {
    let rest = path.strip_prefix("/api/workflows/")?;
    let (id, suffix) = rest.split_once('/')?;
    if id.is_empty() || suffix.contains('/') {
        return None;
    }
    match suffix {
        "active" => Some(Action::Active(id)),
        "run" => Some(Action::Run(id)),
        _ => None,
    }
}

fn no_store(mut res: Response<Body>) -> Response<Body> {
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn json_ok(value: &Value) -> Response<Body> {
    no_store(reply::json_text(StatusCode::OK, value.to_string(), true))
}

fn err(status: StatusCode, msg: &str) -> Response<Body> {
    no_store(reply::error(status, msg, true))
}

fn berr(status: StatusCode, message: &str) -> Box<Response<Body>> {
    Box::new(err(status, message))
}

async fn call_n8n(
    app: &App,
    method: reqwest::Method,
    upstream_path: &str,
    body: Option<Value>,
) -> Result<Value, Box<Response<Body>>> {
    let Some(target) = app.config.workspace_n8n.as_ref() else {
        return Err(berr(
            StatusCode::NOT_FOUND,
            "Workflows integration is not configured.",
        ));
    };
    let url = format!("http://{}:{}{}", target.host, target.port, upstream_path);
    let client = reqwest::Client::builder()
        .timeout(UPSTREAM_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n is unreachable"))?;

    let mut req = client.request(method, &url).header("Accept", "application/json");
    if let Some(key) = app.config.n8n_api_key.as_ref() {
        req = req.header("X-N8N-API-KEY", key.as_str());
    }
    if let Some(b) = body {
        req = req
            .header("Content-Type", "application/json")
            .body(b.to_string());
    }

    let resp = req
        .send()
        .await
        .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n is unreachable"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(berr(StatusCode::BAD_GATEWAY, "n8n authentication failed"));
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(berr(StatusCode::NOT_FOUND, "workflow not found"));
    }
    if !status.is_success() {
        return Err(berr(StatusCode::BAD_GATEWAY, "n8n request failed"));
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n response unreadable"))?;
    if bytes.len() > MAX_RESP_BYTES {
        return Err(berr(StatusCode::BAD_GATEWAY, "n8n response too large"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n returned invalid JSON"))
}

fn normalize_workflow(v: &Value) -> Value {
    let nodes_count = v
        .get("nodes")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    json!({
        "id": v.get("id").and_then(Value::as_str).unwrap_or(""),
        "name": v.get("name").and_then(Value::as_str).unwrap_or(""),
        "active": v.get("active").and_then(Value::as_bool).unwrap_or(false),
        "createdAt": v.get("createdAt").cloned().unwrap_or(Value::Null),
        "updatedAt": v.get("updatedAt").cloned().unwrap_or(Value::Null),
        "nodesCount": nodes_count,
    })
}

fn normalize_execution(v: &Value) -> Value {
    let error = v
        .pointer("/data/resultData/error/message")
        .and_then(Value::as_str)
        .or_else(|| v.get("error").and_then(Value::as_str))
        .map(str::to_owned);
    let status = v
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or(if v.get("finished").and_then(Value::as_bool).unwrap_or(false) {
            "success"
        } else {
            "unknown"
        });
    json!({
        "id": v.get("id").and_then(Value::as_str).unwrap_or(""),
        "workflowId": v.get("workflowId").and_then(Value::as_str).unwrap_or(""),
        "status": status,
        "finished": v.get("finished").and_then(Value::as_bool).unwrap_or(false),
        "startedAt": v.get("startedAt").cloned().unwrap_or(Value::Null),
        "stoppedAt": v.get("stoppedAt").cloned().unwrap_or(Value::Null),
        "error": error,
    })
}

pub async fn serve(
    app: &Arc<App>,
    _conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gatepath = path.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gatepath, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(r)) => return no_store(r.into_response()),
        Err(_) => return no_store(identity::Rejection::Unavailable.into_response()),
    };
    if id.user.role != server_auth::Role::Admin {
        return err(StatusCode::FORBIDDEN, "administrator required");
    }
    if app.config.workspace_n8n.is_none() {
        return err(
            StatusCode::NOT_FOUND,
            "Workflows integration is not configured.",
        );
    }

    if path == "/api/workflows" {
        if parts.method != Method::GET {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        return match call_n8n(app, reqwest::Method::GET, "/api/v1/workflows?limit=50", None).await {
            Ok(raw) => {
                let list = raw
                    .get("data")
                    .and_then(Value::as_array)
                    .or_else(|| raw.as_array())
                    .map(|arr| arr.iter().map(normalize_workflow).collect::<Vec<_>>())
                    .unwrap_or_default();
                json_ok(&json!({ "workflows": list, "editorUrl": "/app/n8n/" }))
            }
            Err(r) => *r,
        };
    }

    if path == "/api/workflows/executions" {
        if parts.method != Method::GET {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        let mut wf_filter: Option<String> = None;
        let mut limit: usize = 20;
        for (k, v) in url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()) {
            if k == "workflowId" && !v.is_empty() {
                if !is_valid_id(&v) {
                    return err(StatusCode::BAD_REQUEST, "invalid workflow id");
                }
                wf_filter = Some(v.into_owned());
            } else if k == "limit" {
                if let Ok(n) = v.parse::<usize>() {
                    limit = n.clamp(1, 50);
                }
            }
        }
        let upstream = match wf_filter {
            Some(wf) => format!("/api/v1/executions?limit={limit}&workflowId={wf}&includeData=false"),
            None => format!("/api/v1/executions?limit={limit}&includeData=false"),
        };
        return match call_n8n(app, reqwest::Method::GET, &upstream, None).await {
            Ok(raw) => {
                let list = raw
                    .get("data")
                    .and_then(Value::as_array)
                    .or_else(|| raw.as_array())
                    .map(|arr| arr.iter().map(normalize_execution).collect::<Vec<_>>())
                    .unwrap_or_default();
                json_ok(&json!({ "executions": list }))
            }
            Err(r) => *r,
        };
    }

    if let Some(action) = parse_action(&path) {
        if parts.method != Method::POST {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        match action {
            Action::Active(wf_id) => {
                if !is_valid_id(wf_id) {
                    return err(StatusCode::BAD_REQUEST, "invalid workflow id");
                }
                let collected = match body.collect().await {
                    Ok(c) => c.to_bytes(),
                    Err(_) => return err(StatusCode::BAD_REQUEST, "unreadable request body"),
                };
                if collected.len() > MAX_REQ_BYTES {
                    return err(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
                }
                let parsed: Value = match serde_json::from_slice(&collected) {
                    Ok(v) => v,
                    Err(_) => return err(StatusCode::BAD_REQUEST, "invalid JSON body"),
                };
                let Some(active) = parsed.get("active").and_then(Value::as_bool) else {
                    return err(StatusCode::BAD_REQUEST, "active boolean is required");
                };
                let verb = if active { "activate" } else { "deactivate" };
                let upstream = format!("/api/v1/workflows/{wf_id}/{verb}");
                eprintln!(
                    "[audit] workflows.active user={} workflow={} active={}",
                    id.user.id, wf_id, active
                );
                return match call_n8n(app, reqwest::Method::POST, &upstream, None).await {
                    Ok(raw) => json_ok(&json!({
                        "id": raw.get("id").and_then(Value::as_str).unwrap_or(wf_id),
                        "name": raw.get("name").and_then(Value::as_str).unwrap_or(""),
                        "active": raw.get("active").and_then(Value::as_bool).unwrap_or(active),
                        "updatedAt": raw.get("updatedAt").cloned().unwrap_or(Value::Null),
                    })),
                    Err(r) => *r,
                };
            }
            Action::Run(wf_id) => {
                if !is_valid_id(wf_id) {
                    return err(StatusCode::BAD_REQUEST, "invalid workflow id");
                }
                let upstream = format!("/api/v1/workflows/{wf_id}/run");
                eprintln!("[audit] workflows.run user={} workflow={}", id.user.id, wf_id);
                return match call_n8n(app, reqwest::Method::POST, &upstream, Some(json!({}))).await
                {
                    Ok(raw) => {
                        let exec_id = raw
                            .pointer("/data/executionId")
                            .and_then(Value::as_str)
                            .or_else(|| raw.get("executionId").and_then(Value::as_str))
                            .or_else(|| raw.get("id").and_then(Value::as_str))
                            .unwrap_or("");
                        json_ok(&json!({
                            "executionId": exec_id,
                            "workflowId": wf_id,
                            "status": "running",
                        }))
                    }
                    Err(r) => *r,
                };
            }
        }
    }

    err(StatusCode::NOT_FOUND, "not found")
}
