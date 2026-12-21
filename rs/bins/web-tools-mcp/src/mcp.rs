//! Stateless Streamable-HTTP MCP server (`POST /mcp`, `GET /healthz`).
//!
//! Protocol: JSON-RPC 2.0 (`initialize`, `notifications/initialized`, `ping`, `tools/list`,
//! `tools/call`) per MCP `2025-06-18`. Every `/mcp` request requires a valid
//! `Authorization: Bearer <WEB_TOOLS_MCP_TOKEN>` header checked in constant time.

use crate::auth::AuthToken;
use crate::fetcher::SafeFetcher;
use crate::searxng::SearxngClient;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use std::sync::Arc;

pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const MAX_MCP_BODY_BYTES: usize = 64 * 1024;

pub struct AppState {
    pub auth: AuthToken,
    pub searxng: Arc<SearxngClient>,
    pub fetcher: Arc<SafeFetcher>,
    pub max_response_bytes: usize,
    pub max_output_chars: usize,
    pub max_redirects: usize,
}

/// Builds the Axum router for `web-tools-mcp`.
pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(handle_healthz))
        .route("/mcp", post(handle_mcp).get(method_not_allowed).delete(method_not_allowed))
        .with_state(state)
}

async fn handle_healthz() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        r#"{"status":"ok"}"#,
    )
        .into_response()
}

async fn method_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        "method not allowed",
    )
        .into_response()
}

fn json_response(status: StatusCode, body: Value) -> Response {
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn tool_error(text: &str) -> Value {
    json!({
        "isError": true,
        "content": [
            { "type": "text", "text": text }
        ]
    })
}

fn tool_ok_json(payload: &impl serde::Serialize) -> Value {
    let text = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "isError": false,
        "content": [
            { "type": "text", "text": text }
        ]
    })
}

async fn handle_mcp(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 1. Constant-time bearer auth gate BEFORE inspecting body.
    if !state.auth.verify_headers(&headers) {
        return json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "unauthorized" }),
        );
    }

    // 2. Hard body cap.
    if body.len() > MAX_MCP_BODY_BYTES {
        return json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            rpc_error(Value::Null, -32600, "request_too_large"),
        );
    }

    // 3. Parse JSON-RPC envelope.
    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                rpc_error(Value::Null, -32700, "parse_error"),
            );
        }
    };
    let Some(obj) = req.as_object() else {
        return json_response(
            StatusCode::BAD_REQUEST,
            rpc_error(Value::Null, -32600, "invalid_request"),
        );
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return json_response(
            StatusCode::BAD_REQUEST,
            rpc_error(Value::Null, -32600, "invalid_jsonrpc_version"),
        );
    }
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return json_response(
            StatusCode::BAD_REQUEST,
            rpc_error(Value::Null, -32600, "missing_method"),
        );
    };
    let has_id = obj.contains_key("id");
    let id = obj.get("id").cloned().unwrap_or(Value::Null);

    // Notifications (no id, including notifications/initialized) return 202 Accepted.
    if !has_id {
        return StatusCode::ACCEPTED.into_response();
    }

    let params = obj.get("params");
    match method {
        "initialize" => json_response(
            StatusCode::OK,
            rpc_ok(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "web-tools-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ),
        ),
        "ping" => json_response(StatusCode::OK, rpc_ok(id, json!({}))),
        "tools/list" => json_response(StatusCode::OK, rpc_ok(id, tool_definitions())),
        "tools/call" => {
            let result = dispatch_tool_call(&state, params).await;
            json_response(StatusCode::OK, rpc_ok(id, result))
        }
        _ => json_response(
            StatusCode::OK,
            rpc_error(id, -32601, "method_not_found"),
        ),
    }
}

fn tool_definitions() -> Value {
    json!({
        "tools": [
            {
                "name": "web_search",
                "description": "Search the public web through self-hosted SearXNG (paced >= 1 req/5s, egress-scrubbed queries, results wrapped as UNTRUSTED data). No JS execution, no cookies, no stealth.",
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "openWorldHint": true
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["query"],
                    "properties": {
                        "query": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 400,
                            "description": "Public search query (secret-like values are scrubbed before egress)."
                        },
                        "max_results": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 10,
                            "description": "Maximum number of results to return (default 5, max 10)."
                        }
                    }
                }
            },
            {
                "name": "web_read",
                "description": "Read a public http(s) web page via dial-time SSRF-pinned HTTP with robots.txt respect, per-host pacing, size/time/content-type caps, HTML5 text extraction, and an UNTRUSTED taint envelope. No JS execution, no cookies, no stealth.",
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "openWorldHint": true
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["url"],
                    "properties": {
                        "url": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 2048,
                            "description": "Public http or https URL (no credentials, no private/metadata hosts)."
                        },
                        "max_chars": {
                            "type": "integer",
                            "minimum": 100,
                            "maximum": 15000,
                            "description": "Maximum extracted characters to return (default 15000, max 15000)."
                        }
                    }
                }
            },
            {
                "name": "web_status",
                "description": "Report service health, policy invariants, and current pacing queue state without exposing URLs, queries, or secrets.",
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "openWorldHint": false
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {}
                }
            }
        ]
    })
}

async fn dispatch_tool_call(state: &AppState, params: Option<&Value>) -> Value {
    let Some(pobj) = params.and_then(Value::as_object) else {
        return tool_error("invalid_params");
    };
    let Some(name) = pobj.get("name").and_then(Value::as_str) else {
        return tool_error("missing_tool_name");
    };
    let empty_map = serde_json::Map::new();
    let args = match pobj.get("arguments") {
        None | Some(Value::Null) => &empty_map,
        Some(Value::Object(m)) => m,
        Some(_) => return tool_error("invalid_arguments"),
    };

    match name {
        "web_search" => {
            if args
                .keys()
                .any(|k| k != "query" && k != "max_results")
            {
                return tool_error("unknown_argument");
            }
            let Some(query) = args.get("query").and_then(Value::as_str) else {
                return tool_error("missing_or_invalid_query");
            };
            let max_results = match args.get("max_results") {
                None => None,
                Some(v) => {
                    let Some(n) = v.as_u64() else {
                        return tool_error("invalid_max_results");
                    };
                    if n == 0 || n > 10 {
                        return tool_error("max_results_out_of_range");
                    }
                    usize::try_from(n).ok()
                }
            };
            match state.searxng.search(query, max_results).await {
                Ok(env) => tool_ok_json(&env),
                Err(e) => tool_error(&e.to_string()),
            }
        }
        "web_read" => {
            if args.keys().any(|k| k != "url" && k != "max_chars") {
                return tool_error("unknown_argument");
            }
            let Some(url) = args.get("url").and_then(Value::as_str) else {
                return tool_error("missing_or_invalid_url");
            };
            let max_chars = match args.get("max_chars") {
                None => None,
                Some(v) => {
                    let Some(n) = v.as_u64() else {
                        return tool_error("invalid_max_chars");
                    };
                    if !(100..=15_000).contains(&n) {
                        return tool_error("max_chars_out_of_range");
                    }
                    usize::try_from(n).ok()
                }
            };
            match state.fetcher.fetch(url, max_chars).await {
                Ok(env) => tool_ok_json(&env),
                Err(e) => tool_error(&e.to_string()),
            }
        }
        "web_status" => {
            if !args.is_empty() {
                return tool_error("unknown_argument");
            }
            let snap = state.searxng.pacer_snapshot();
            tool_ok_json(&json!({
                "status": "ok",
                "js_execution": false,
                "cookies": false,
                "stealth": false,
                "tor": false,
                "robots_txt": true,
                "searxng_configured": state.searxng.is_configured(),
                "search_pacer": {
                    "queued": snap.queued,
                    "max_queue": snap.max_queue,
                    "min_interval_ms": snap.min_interval_ms,
                    "next_slot_in_ms": snap.next_slot_in_ms
                },
                "tracked_hosts": state.fetcher.tracked_hosts(),
                "caps": {
                    "max_response_bytes": state.max_response_bytes,
                    "max_output_chars": state.max_output_chars,
                    "max_redirects": state.max_redirects
                }
            }))
        }
        _ => tool_error("unknown_tool"),
    }
}
