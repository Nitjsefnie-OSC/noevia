//! Admin-only `/api/workflows/*` routes backed by the configured n8n upstream.
//!
//! Credentials (`NOEVIA_N8N_API_KEY`) stay strictly server-side and are never
//! returned to clients. Every mutating request (`POST`) is gated by session
//! auth + CSRF + Origin (`IdentityLayer::gate_blocking`) and logged with `[audit]`.

use crate::identity::{self, creds_of, now_ms};
use crate::workflow_results;
use crate::App;
use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESP_BYTES: usize = 2 * 1024 * 1024;
/// One execution with its data: a fetched web page is kept in it, so it outgrows the list cap.
const MAX_EXECUTION_BYTES: usize = 8 * 1024 * 1024;
const EDITOR_URL: &str = "/app/n8n/";

pub fn owns(path: &str) -> bool {
    path == "/api/workflows"
        || path == "/api/workflows/executions"
        || parse_execution(path).is_some()
        || parse_action(path).is_some()
}

/// `/api/workflows/executions/<id>`; n8n execution ids are positive integers.
fn parse_execution(path: &str) -> Option<&str> {
    let id = path.strip_prefix("/api/workflows/executions/")?;
    (!id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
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
    let resp = send_n8n(app, method, upstream_path, body)
        .await?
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
    let bytes = read_capped(resp, MAX_RESP_BYTES)
        .await?
        .ok_or_else(|| berr(StatusCode::BAD_GATEWAY, "n8n response too large"))?;
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n returned invalid JSON"))
}

/// The body, or `None` once it passes `cap` (nothing past the cap is buffered).
async fn read_capped(
    mut resp: reqwest::Response,
    cap: usize,
) -> Result<Option<Vec<u8>>, Box<Response<Body>>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n response unreadable"))?
    {
        if bytes.len().saturating_add(chunk.len()) > cap {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

/// Sends one request. The outer error is a setup problem; the inner one is the transport's.
async fn send_n8n(
    app: &App,
    method: reqwest::Method,
    upstream_path: &str,
    body: Option<Value>,
) -> Result<Result<reqwest::Response, reqwest::Error>, Box<Response<Body>>> {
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
    let client = reqwest::Client::builder()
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

    Ok(req.send().await)
}

/// Calls a workflow's webhook. A run that outlasts the timeout, or fails inside n8n, was still
/// started: its execution record says how it went, so both count as triggered.
/// Returns the execution id when the workflow's own answer carries one.
async fn trigger_webhook(
    app: &App,
    method: reqwest::Method,
    upstream_path: &str,
    body: Option<Value>,
) -> Result<Option<String>, Box<Response<Body>>> {
    let resp = match send_n8n(app, method, upstream_path, body).await? {
        Ok(resp) => resp,
        Err(e) if e.is_timeout() && !e.is_connect() => return Ok(None),
        Err(_) => return Err(berr(StatusCode::BAD_GATEWAY, "n8n is unreachable")),
    };
    let status = resp.status();
    if status == reqwest::StatusCode::INTERNAL_SERVER_ERROR {
        return Ok(None);
    }
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(berr(
            StatusCode::BAD_GATEWAY,
            "This workflow's trigger asks for its own password, so it cannot be run from here.",
        ));
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(berr(
            StatusCode::BAD_GATEWAY,
            "n8n has not registered this workflow's trigger. Deactivate it, activate it again, then run it.",
        ));
    }
    if !status.is_success() {
        return Err(berr(StatusCode::BAD_GATEWAY, "n8n request failed"));
    }
    let raw: Value = match read_capped(resp, MAX_RESP_BYTES).await {
        Ok(Some(bytes)) => serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        _ => Value::Null,
    };
    Ok(raw
        .get("executionId")
        .or_else(|| raw.get("data").and_then(|d| d.get("executionId")))
        .map(|v| value_to_id(Some(v)))
        .filter(|s| !s.is_empty()))
}

/// The newest execution of a workflow before a run: `"0"` when it has none, `None` when unknown.
async fn newest_execution_id(app: &App, wf_id: &str) -> Option<String> {
    let upstream = format!("/api/v1/executions?limit=1&workflowId={wf_id}&includeData=false");
    let raw = call_n8n(app, reqwest::Method::GET, &upstream, None)
        .await
        .ok()?;
    let list = raw.get("data")?.as_array()?;
    Some(match list.first() {
        Some(newest) => value_to_id(newest.get("id")),
        None => "0".to_string(),
    })
}

/// One execution with its readable result. An execution too big to read still reports its status.
async fn execution_detail(app: &App, id: &str) -> Result<Value, Box<Response<Body>>> {
    let upstream = format!("/api/v1/executions/{id}?includeData=true");
    let resp = send_n8n(app, reqwest::Method::GET, &upstream, None)
        .await?
        .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n is unreachable"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(berr(StatusCode::NOT_FOUND, "run not found"));
    }
    if !status.is_success() {
        return Err(berr(StatusCode::BAD_GATEWAY, "n8n request failed"));
    }
    let (raw, too_large) = match read_capped(resp, MAX_EXECUTION_BYTES).await? {
        Some(bytes) => {
            let raw: Value = serde_json::from_slice(&bytes)
                .map_err(|_| berr(StatusCode::BAD_GATEWAY, "n8n returned invalid JSON"))?;
            let too_large = raw
                .get("data")
                .and_then(|d| d.get("dataTooLargeToDisplay"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            (raw, too_large)
        }
        None => {
            let upstream = format!("/api/v1/executions/{id}?includeData=false");
            (
                call_n8n(app, reqwest::Method::GET, &upstream, None).await?,
                true,
            )
        }
    };
    let secrets = server_secrets(app);
    let mut out = normalize_execution(&raw, &secrets);
    if let Some(map) = out.as_object_mut() {
        let result = workflow_results::result_text(&raw, &secrets);
        map.insert("resultText".into(), json!(result));
        map.insert("resultTooLarge".into(), json!(too_large));
    }
    Ok(out)
}

fn server_secrets(app: &App) -> Vec<&str> {
    app.config
        .n8n_api_key
        .iter()
        .map(|k| k.as_str())
        .collect()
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

fn normalize_execution(v: &Value, secrets: &[&str]) -> Value {
    let err_msg = workflow_results::error_text(v, secrets);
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
                    .map(|arr| {
                        let secrets = server_secrets(app);
                        arr.iter()
                            .map(|v| normalize_execution(v, &secrets))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                json_ok(&json!({ "executions": list }))
            }
            Err(r) => *r,
        };
    }

    if let Some(execution_id) = parse_execution(path) {
        if parts.method != Method::GET {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        return match execution_detail(app, execution_id).await {
            Ok(detail) => json_ok(&detail),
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
                // Read before triggering, so the page can tell this run from earlier ones.
                let previous = newest_execution_id(app, wf_id).await;
                let triggered_at = chrono::DateTime::from_timestamp_millis(now_ms())
                    .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
                return match trigger_webhook(app, wh_method, &hook_upstream, payload).await {
                    Ok(exec_id) => json_ok(&json!({
                        "executionId": exec_id,
                        "workflowId": wf_id,
                        "status": "triggered",
                        "mode": "webhook",
                        "previousExecutionId": previous,
                        "triggeredAt": triggered_at,
                    })),
                    Err(r) => *r,
                };
            }
            _ => {}
        }
    }

    err(StatusCode::NOT_FOUND, "not found")
}
