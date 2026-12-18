//! Admin-only `/api/workflows/*` routes backed by the configured n8n upstream.
//!
//! Credentials (`NOEVIA_N8N_API_KEY`) stay strictly server-side and are never
//! returned to clients. Every mutating request (`POST`) is gated by session
//! auth + CSRF + Origin (`IdentityLayer::gate_blocking`) and logged with `[audit]`.

use crate::identity::{self, creds_of, now_ms};
use crate::App;
use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESP_BYTES: usize = 2 * 1024 * 1024;
const EDITOR_URL: &str = "/app/n8n/";

pub fn owns(path: &str) -> bool {
    path == "/api/workflows" || path == "/api/workflows/executions" || parse_action(path).is_some()
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_valid_webhook_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 200
        && !path.starts_with('/')
        && !path.contains("..")
        && !path.contains('?')
        && !path.contains('#')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/' | b'.'))
}

fn parse_action(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/workflows/")?;
    let (id, action) = rest.split_once('/')?;
    if matches!(action, "active" | "run") && !action.contains('/') {
        Some((id, action))
    } else {
        None
    }
}

fn json_resp(status: StatusCode, body: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body.to_string()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn json_ok(body: &Value) -> Response<Body> {
    json_resp(StatusCode::OK, body)
}

fn err(status: StatusCode, message: &str) -> Response<Body> {
    json_resp(status, &json!({ "error": message }))
}

fn berr(status: StatusCode, message: &str) -> Box<Response<Body>> {
    Box::new(err(status, message))
}

fn value_to_id(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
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
    if app.config.n8n_api_key.is_none() {
        return Err(Box::new(json_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({
                "error": "n8n API key is not configured.",
                "code": "N8N_KEY_MISSING",
                "editorUrl": EDITOR_URL,
            }),
        )));
    }
    let url = format!("http://{}:{}{}", target.host, target.port, upstream_path);
    let client = crate::egress::Client::builder()
        .timeout(UPSTREAM_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n is unreachable"))?;

    let mut req = client
        .request(method, &url)
        .header("Accept", "application/json");
    // The API key is for n8n's public API only. Never send it to a webhook path: n8n records
    // incoming webhook headers in the execution data, which the editor shows.
    if upstream_path.starts_with("/api/v1/") {
        if let Some(key) = app.config.n8n_api_key.as_ref() {
            req = req.header("X-N8N-API-KEY", key.as_str());
        }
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
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n returned invalid JSON"))
}

fn find_webhook_trigger(workflow: &Value) -> Option<(reqwest::Method, String)> {
    let nodes = workflow.get("nodes").and_then(Value::as_array)?;
    for node in nodes {
        let ntype = node.get("type").and_then(Value::as_str).unwrap_or("");
        if ntype != "n8n-nodes-base.webhook" {
            continue;
        }
        let params = node.get("parameters")?;
        let raw_path = params.get("path").and_then(Value::as_str)?.trim();
        let trimmed = raw_path.trim_start_matches('/');
        if !is_valid_webhook_path(trimmed) {
            continue;
        }
        let method = match params
            .get("httpMethod")
            .and_then(Value::as_str)
            .unwrap_or("GET")
            .to_ascii_uppercase()
            .as_str()
        {
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            _ => reqwest::Method::GET,
        };
        return Some((method, trimmed.to_string()));
    }
    None
}

fn normalize_workflow(v: &Value) -> Value {
    let nodes_count = v.get("nodes").and_then(Value::as_array).map_or(0, Vec::len);
    let active = v.get("active").and_then(Value::as_bool).unwrap_or(false);
    let can_run = active && find_webhook_trigger(v).is_some();
    json!({
        "id": value_to_id(v.get("id")),
        "name": v.get("name").and_then(Value::as_str).unwrap_or(""),
        "active": active,
        "canRun": can_run,
        "createdAt": v.get("createdAt").cloned().unwrap_or(Value::Null),
        "updatedAt": v.get("updatedAt").cloned().unwrap_or(Value::Null),
        "nodesCount": nodes_count,
    })
}

fn normalize_execution(v: &Value) -> Value {
    let err_msg = v
        .get("data")
        .and_then(|d| d.get("resultData"))
        .and_then(|r| r.get("error"))
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| v.get("error").and_then(Value::as_str))
        .map(str::to_owned);
    let status = v.get("status").and_then(Value::as_str).unwrap_or(
        if v.get("finished").and_then(Value::as_bool).unwrap_or(false) {
            "success"
        } else {
            "unknown"
        },
    );
    json!({
        "id": value_to_id(v.get("id")),
        "workflowId": value_to_id(v.get("workflowId")),
        "status": status,
        "finished": v.get("finished").and_then(Value::as_bool).unwrap_or(false),
        "startedAt": v.get("startedAt").cloned().unwrap_or(Value::Null),
        "stoppedAt": v.get("stoppedAt").cloned().unwrap_or(Value::Null),
        "error": err_msg,
    })
}

pub async fn serve(
    app: &Arc<App>,
    _conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    let (parts, req_body) = req.into_parts();
    let creds = creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = now_ms();
    let gatepath = path.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gatepath, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rej)) => return rej.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if parts.method == Method::POST {
        if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &id.user.id).await {
            return refused;
        }
    }
    if !matches!(id.user.role, server_auth::Role::Admin) {
        return err(StatusCode::FORBIDDEN, "Administrator access required.");
    }
    let body = match to_bytes(req_body, 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return err(StatusCode::BAD_REQUEST, "body too large"),
    };
    let path = path.as_str();

    if path == "/api/workflows" {
        if parts.method != Method::GET {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        return match call_n8n(
            app,
            reqwest::Method::GET,
            "/api/v1/workflows?limit=50",
            None,
        )
        .await
        {
            Ok(raw) => {
                let list = raw
                    .get("data")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().map(normalize_workflow).collect::<Vec<_>>())
                    .unwrap_or_default();
                json_ok(&json!({ "workflows": list, "editorUrl": EDITOR_URL }))
            }
            Err(r) => *r,
        };
    }

    if path == "/api/workflows/executions" {
        if parts.method != Method::GET {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        let mut limit: u64 = 25;
        let mut wf_filter: Option<String> = None;
        if let Some(q) = parts.uri.query() {
            for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
                if k == "limit" {
                    if let Ok(n) = v.parse::<u64>() {
                        limit = n.clamp(1, 50);
                    }
                } else if k == "workflowId" && !v.is_empty() {
                    if !is_valid_id(&v) {
                        return err(StatusCode::BAD_REQUEST, "invalid workflowId");
                    }
                    wf_filter = Some(v.into_owned());
                }
            }
        }
        let upstream = match wf_filter {
            Some(wf) => {
                format!("/api/v1/executions?limit={limit}&workflowId={wf}&includeData=false")
            }
            None => format!("/api/v1/executions?limit={limit}&includeData=false"),
        };
        return match call_n8n(app, reqwest::Method::GET, &upstream, None).await {
            Ok(raw) => {
                let list = raw
                    .get("data")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().map(normalize_execution).collect::<Vec<_>>())
                    .unwrap_or_default();
                json_ok(&json!({ "executions": list }))
            }
            Err(r) => *r,
        };
    }

    if let Some((wf_id, action)) = parse_action(path) {
        if parts.method != Method::POST {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        if !is_valid_id(wf_id) {
            return err(StatusCode::BAD_REQUEST, "invalid workflow id");
        }
        match action {
            "active" => {
                let parsed: Value = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(_) => return err(StatusCode::BAD_REQUEST, "invalid JSON body"),
                };
                let Some(active) = parsed.get("active").and_then(Value::as_bool) else {
                    return err(StatusCode::BAD_REQUEST, "active boolean required");
                };
                let verb = if active { "activate" } else { "deactivate" };
                let upstream = format!("/api/v1/workflows/{wf_id}/{verb}");
                eprintln!(
                    "[audit] workflows.active user_id={} workflow_id={} active={}",
                    id.user.id, wf_id, active
                );
                return match call_n8n(app, reqwest::Method::POST, &upstream, None).await {
                    Ok(raw) => {
                        let resp_id = value_to_id(raw.get("id"));
                        json_ok(&json!({
                            "id": if resp_id.is_empty() { wf_id } else { &resp_id },
                            "name": raw.get("name").and_then(Value::as_str).unwrap_or(""),
                            "active": raw.get("active").and_then(Value::as_bool).unwrap_or(active),
                            "updatedAt": raw.get("updatedAt").cloned().unwrap_or(Value::Null),
                        }))
                    }
                    Err(r) => *r,
                };
            }
            "run" => {
                // n8n public API v1 has no POST /api/v1/workflows/{id}/run endpoint.
                // Trigger server-side only when the workflow is active and exposes a
                // Webhook trigger node; otherwise return explicit 501 RUN_UNAVAILABLE.
                let wf_upstream = format!("/api/v1/workflows/{wf_id}");
                let wf = match call_n8n(app, reqwest::Method::GET, &wf_upstream, None).await {
                    Ok(v) => v,
                    Err(r) => return *r,
                };
                let is_active = wf.get("active").and_then(Value::as_bool).unwrap_or(false);
                let Some((wh_method, wh_path)) = find_webhook_trigger(&wf) else {
                    return json_resp(
                        StatusCode::NOT_IMPLEMENTED,
                        &json!({
                            "error": "Manual run is unavailable via n8n public API v1 for workflows without a Webhook trigger. Open the n8n editor to run manually.",
                            "code": "RUN_UNAVAILABLE",
                            "editorUrl": EDITOR_URL,
                        }),
                    );
                };
                if !is_active {
                    return json_resp(
                        StatusCode::CONFLICT,
                        &json!({
                            "error": "Activate this workflow before running its webhook trigger.",
                            "code": "WORKFLOW_INACTIVE",
                            "editorUrl": EDITOR_URL,
                        }),
                    );
                }
                // n8n serves webhooks at its own root (N8N_PATH only shapes the URLs it generates; see workspace_proxy.rs).
                let hook_upstream = format!("/webhook/{wh_path}");
                eprintln!(
                    "[audit] workflows.run user_id={} workflow_id={}",
                    id.user.id, wf_id
                );
                let payload = if wh_method == reqwest::Method::GET {
                    None
                } else {
                    Some(json!({}))
                };
                return match call_n8n(app, wh_method, &hook_upstream, payload).await {
                    Ok(raw) => {
                        let exec_id = raw
                            .get("executionId")
                            .or_else(|| raw.get("data").and_then(|d| d.get("executionId")))
                            .map(|v| value_to_id(Some(v)))
                            .filter(|s| !s.is_empty());
                        json_ok(&json!({
                            "executionId": exec_id,
                            "workflowId": wf_id,
                            "status": "triggered",
                            "mode": "webhook",
                        }))
                    }
                    Err(r) => *r,
                };
            }
            _ => {}
        }
    }

    err(StatusCode::NOT_FOUND, "not found")
}
