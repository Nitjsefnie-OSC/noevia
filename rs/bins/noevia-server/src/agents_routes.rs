//! Agents S1 routes (agents-backend PLAN.md section 2), the front's only with `NOEVIA_AGENTS_FEED=1`
//! (config.rs `AGENTS_FEED`). Unset, empty or `0`, lib.rs never calls this module: every
//! `/api/agents/*` and `/api/admin/agents*` request is proxied like any path nobody names (Node's
//! 404), exactly as before the switch existed.
//!
//! On, every request passes the session gate first (401 signed out; CSRF on writes, 403, as every
//! other `/api/` write in the front). Then:
//! - `/api/agents/*`: only for an account the administrator allowed (`GET/PUT /api/admin/agents`
//!   `enabled` + `allowedUsers`; default off for everybody). Anyone else gets `404 {"error":"not found"}`,
//!   so the v2 client keeps its Preview labels. Every read and write is keyed by the session's user:
//!   another user's feed item or run id is also 404.
//! - `/api/admin/agents*`: administrators only (others: 404).
//!
//! Routes (bodies are JSON objects; examples in agents/gate/agents-s1/EVIDENCE.md):
//! `GET /api/agents/feed?channel=&before=&limit=`, `POST /api/agents/feed/{id}/read|dismiss`,
//! `GET /api/agents/summary?since=`, `GET /api/agents/runs?state=&archived=&limit=`,
//! `GET /api/agents/runs/{id}`, `POST /api/agents/runs` (`{"kind":"brief"}`),
//! `POST /api/agents/runs/{id}/cancel|archive`, `GET|PUT /api/agents/settings`,
//! `POST /api/agents/stop`, `GET /api/agents/audit?before=&limit=`,
//! `GET|PUT /api/admin/agents`, `POST /api/admin/agents/stop`.
use crate::agents_runner::{BRIEF_STEPS, Service, TaskSpec};
use crate::{App, identity, reply};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use base64::Engine as _;
use serde_json::{Map, Value, json};
use server_agents::{Admin, Run, Settings};
use server_auth::Role;
use std::sync::Arc;

pub const PREFIX: &str = "/api/agents";
pub const ADMIN: &str = "/api/admin/agents";
const CHANNELS: &str = "/api/channels";
/// An answer given instead (boxed: a `Response` is large).
type Fail = Box<Response<Body>>;
const BODY_LIMIT: usize = 16 * 1024;
const MAX_LIMIT: i64 = 100;
const DEFAULT_LIMIT: i64 = 50;
/// "While you were away" without a `since`: the last 12 hours.
const AWAY_DEFAULT_MS: i64 = 12 * 3600 * 1000;

/// Whether `path` (the WHATWG pathname) is one this module answers when the switch is on.
fn check_allowed_status(path: &str, allowed: bool) -> Option<StatusCode> {
    if allowed {
        return None;
    }
    if path == "/api/agents/outputs"
        || path == "/api/agents/briefing/schedule"
        || path == "/api/agents/browser/sessions"
        || path.starts_with("/api/agents/browser/")
        || path == CHANNELS
        || path.starts_with("/api/channels/")
    {
        Some(StatusCode::FORBIDDEN)
    } else {
        Some(StatusCode::NOT_FOUND)
    }
}

#[cfg(test)]
fn check_channels_allowed(path: &str, allowed: bool) -> Option<StatusCode> {
    check_allowed_status(path, allowed)
}

pub fn owns(path: &str) -> bool {
    [PREFIX, ADMIN, CHANNELS]
        .iter()
        .any(|p| path == *p || path.strip_prefix(p).is_some_and(|r| r.starts_with('/')))
}

fn not_found() -> Response<Body> {
    reply::error(StatusCode::NOT_FOUND, "not found", true)
}

fn ok(v: Value) -> Response<Body> {
    reply::json(StatusCode::OK, &v, true)
}

fn bad(message: &str, code: &str) -> Response<Body> {
    reply::json(
        StatusCode::BAD_REQUEST,
        &json!({"error": message, "code": code}),
        true,
    )
}

fn unavailable() -> Response<Body> {
    reply::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Agents are unavailable right now. Try again shortly.",
        true,
    )
}

fn query(uri: &axum::http::Uri) -> Vec<(String, String)> {
    uri.query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn param<'a>(q: &'a [(String, String)], key: &str) -> Option<&'a str> {
    q.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .filter(|v| !v.is_empty())
}

fn int(q: &[(String, String)], key: &str) -> Result<Option<i64>, Fail> {
    match param(q, key) {
        None => Ok(None),
        Some(v) => v
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 0)
            .map(Some)
            .ok_or_else(|| Box::new(bad(&format!("{key} must be a whole number"), "bad_query"))),
    }
}

fn limit(q: &[(String, String)]) -> Result<i64, Fail> {
    Ok(int(q, "limit")?
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT))
}

/// The request body as a JSON object (an empty body is `{}`).
async fn object(body: Body) -> Result<Map<String, Value>, Fail> {
    let b = crate::account_routes::read_body(body, BODY_LIMIT)
        .await
        .map_err(|()| Box::new(bad("invalid JSON", "bad_json")))?;
    if b.over {
        return Err(Box::new(reply::error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request exceeds size limit",
            true,
        )));
    }
    if b.bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(&b.bytes) {
        Ok(Value::Object(o)) => Ok(o),
        _ => Err(Box::new(bad("invalid JSON", "bad_json"))),
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, server_agents::Error> + Send + 'static,
) -> Result<T, Fail> {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Ok(v),
        _ => Err(Box::new(unavailable())),
    }
}

/// Every request of an owned path when the switch is on (lib.rs).
pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    if req.uri().path() != path {
        // A path WHATWG parsing changes is refused before the gate, as the identity extractor does.
        return identity::Rejection::BadUrl.into_response();
    }
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let gate_path = path.clone();
    let authn =
        match tokio::task::spawn_blocking(move || layer.gate_current_blocking(&creds, &gate_path))
            .await
        {
            Ok(Ok(id)) => id,
            Ok(Err(r)) => return r.into_response(),
            Err(_) => return identity::Rejection::Unavailable.into_response(),
        };
    let Some(svc) = app.agents.clone() else {
        return unavailable();
    };
    let user = authn.user.id.clone();
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let q = query(&parts.uri);
    let m = parts.method.clone();
    if path == ADMIN || path.starts_with("/api/admin/agents/") {
        if authn.user.role != Role::Admin || authn.account_role != Role::Admin {
            return not_found();
        }
        let rest = segs.get(3..).unwrap_or_default();
        return match (m, rest) {
            (Method::GET, []) => admin_get(svc).await,
            (Method::PUT, []) => admin_put(svc, user, body).await,
            (Method::POST, ["stop"]) => admin_stop(svc, user).await,
            (Method::GET, ["browser", "allowlist"]) => browser_allowlist_get(app).await,
            (Method::PUT, ["browser", "allowlist"]) => browser_allowlist_put(app, body).await,
            _ => not_found(),
        };
    }
    // An account the administrator has not allowed sees no agents at all.
    let s = Arc::clone(&svc);
    let allowed = match blocking(move || s.store.admin()).await {
        Ok(a) => a.allows(&user),
        Err(r) => return *r,
    };
    if let Some(code) = check_allowed_status(&path, allowed) {
        if code == StatusCode::FORBIDDEN {
            return reply::error(StatusCode::FORBIDDEN, "Agents access is not enabled for this account.", true);
        }
        return not_found();
    }
    if path == CHANNELS || path.starts_with("/api/channels/") {
        let ch_rest = segs.get(2..).unwrap_or_default();
        let res = match (m, ch_rest) {
            (Method::GET, []) => channels_list(svc, user).await,
            (Method::POST, []) => channels_create(svc, user, body).await,
            (Method::DELETE, [id]) => channels_delete(svc, user, (*id).to_owned()).await,
            _ => Err(Box::new(not_found())),
        };
        return res.unwrap_or_else(|r| *r);
    }
    let rest = segs.get(2..).unwrap_or_default();
    let result = match (m, rest) {
        (Method::GET, ["feed"]) => feed(svc, user, q).await,
        (Method::GET, ["outputs"]) => outputs(svc, user, q).await,
        (Method::GET, ["browser", "sessions"]) => browser_sessions_list(user).await,
        (Method::POST, ["browser", "sessions"]) => browser_sessions_create(user, body).await,
        (Method::GET, ["browser", "sessions", id, "stream"]) => browser_session_stream(user, (*id).to_owned()).await,
        (Method::POST, ["browser", "sessions", id, "action"]) => browser_session_action(user, (*id).to_owned(), body).await,
        (Method::DELETE, ["browser", "sessions", id]) => browser_session_delete(user, (*id).to_owned()).await,
        (Method::GET, ["briefing", "schedule"]) => briefing_schedule_get(app, user).await,
        (Method::PUT, ["briefing", "schedule"]) => briefing_schedule_put(app, user, body).await,
        (Method::POST, ["feed", id, action @ ("read" | "dismiss")]) => {
            mark(svc, user, (*id).to_owned(), *action == "dismiss", body).await
        }
        (Method::GET, ["summary"]) => summary(svc, user, q).await,
        (Method::GET, ["runs"]) => runs(svc, user, q).await,
        (Method::POST, ["runs"]) => create(svc, user, body).await,
        (Method::GET, ["runs", id]) => run(svc, user, (*id).to_owned()).await,
        (Method::POST, ["runs", id, "cancel"]) => cancel(svc, user, (*id).to_owned(), body).await,
        (Method::POST, ["runs", id, "archive"]) => archive(svc, user, (*id).to_owned(), body).await,
        (Method::GET, ["runs", id, "attachments"]) => {
            attachments_list(svc, user, (*id).to_owned()).await
        }
        (Method::POST, ["runs", id, "attachments"]) => {
            attachments_upload(svc, user, (*id).to_owned(), body).await
        }
        (Method::GET, ["settings"]) => settings_get(svc, user).await,
        (Method::PUT, ["settings"]) => settings_put(svc, user, body).await,
        (Method::POST, ["stop"]) => stop(svc, user, body).await,
        (Method::GET, ["audit"]) => audit(svc, user, q).await,
        _ => Err(Box::new(not_found())),
    };
    result.unwrap_or_else(|r| *r)
}

type Answer = Result<Response<Body>, Fail>;

fn feed_json(item: &server_agents::FeedItem, states: &[(String, String)]) -> Value {
    let mut o = match &item.body {
        Value::Object(b) => b.clone(),
        _ => Map::new(),
    };
    if let Some(Value::Array(links)) = o.get_mut("links") {
        for l in links.iter_mut() {
            let id = l.get("id").and_then(Value::as_str).map(str::to_owned);
            if let (Some(id), Some(lo)) = (id, l.as_object_mut()) {
                let state = states
                    .iter()
                    .find(|(r, _)| *r == id)
                    .map(|(_, s)| s.clone());
                lo.insert("state".into(), json!(state));
            }
        }
    }
    for (k, v) in [
        ("id", json!(item.id)),
        ("kind", json!(item.kind)),
        ("channel", json!(item.channel)),
        ("title", json!(item.title)),
        ("createdAt", json!(item.created_at)),
        ("readAt", json!(item.read_at)),
        ("dismissedAt", json!(item.dismissed_at)),
        ("runId", json!(item.run_id)),
    ] {
        o.insert(k.into(), v);
    }
    Value::Object(o)
}

fn link_ids(items: &[server_agents::FeedItem]) -> Vec<String> {
    let mut ids: Vec<String> = items
        .iter()
        .flat_map(|i| {
            i.body
                .get("links")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|l| l.get("id").and_then(Value::as_str).map(str::to_owned))
        })
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

async fn feed(svc: Arc<Service>, user: String, q: Vec<(String, String)>) -> Answer {
    let channel = param(&q, "channel").map(str::to_owned);
    let before = int(&q, "before")?;
    let n = limit(&q)?;
    let (items, states) = blocking(move || {
        let items = svc.store.feed(&user, channel.as_deref(), before, n)?;
        let states = svc.store.states_of(&user, &link_ids(&items))?;
        Ok((items, states))
    })
    .await?;
    let next = (i64::try_from(items.len()).unwrap_or(0) == n)
        .then(|| items.last().map(|i| i.created_at))
        .flatten();
    let list: Vec<Value> = items.iter().map(|i| feed_json(i, &states)).collect();
    let mut out = json!({ "items": list });
    if let (Some(next), Some(o)) = (next, out.as_object_mut()) {
        o.insert("next".into(), json!(next));
    }
    Ok(ok(out))
}

async fn mark(svc: Arc<Service>, user: String, id: String, dismiss: bool, body: Body) -> Answer {
    object(body).await?;
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    let now = identity::now_ms();
    if blocking(move || svc.store.mark_feed(&user, &id, dismiss, now)).await? {
        Ok(ok(json!({"ok": true})))
    } else {
        Err(Box::new(not_found()))
    }
}

async fn summary(svc: Arc<Service>, user: String, q: Vec<(String, String)>) -> Answer {
    let now = identity::now_ms();
    let since = int(&q, "since")?.unwrap_or(now - AWAY_DEFAULT_MS);
    let v = blocking(move || {
        let (unread, needs, running) = svc.store.counts(&user)?;
        let finished = svc.store.finished_since(&user, since, 100)?;
        let briefs = svc
            .store
            .runs(&user, Some("done"), None, 100)?
            .into_iter()
            .filter(|r| r.kind == "brief" && r.ended_at.is_some_and(|e| e >= since))
            .count();
        let items = svc.store.feed_since(&user, since)?;
        let last = svc.store.runs(&user, None, None, 1)?;
        let status = if svc.store.runs(&user, Some("running"), None, 1)?.is_empty() {
            if running > 0 || needs > 0 {
                "waiting"
            } else {
                "idle"
            }
        } else {
            "running"
        };
        let last_at = last.first().map(|r| r.ended_at.unwrap_or(r.created_at));
        let lines: Vec<&str> = items.iter().take(5).map(|i| i.title.as_str()).collect();
        Ok(json!({
            "needsYou": needs,
            "unread": unread,
            "running": running,
            "since": since,
            "away": {
                "finished": finished.len() + briefs,
                "outputs": items.iter().filter(|i| i.kind == "briefing").count(),
                "needs": needs,
                "lines": lines,
            },
            "agent": {"name": server_agents::AGENT_NAME, "status": status, "last": last_at},
        }))
    })
    .await?;
    Ok(ok(v))
}

async fn runs(svc: Arc<Service>, user: String, q: Vec<(String, String)>) -> Answer {
    let state = param(&q, "state").map(str::to_owned);
    if let Some(s) = &state {
        if !server_agents::STATES.contains(&s.as_str()) {
            return Err(Box::new(bad("unknown state", "bad_query")));
        }
    }
    let archived = match param(&q, "archived") {
        None | Some("0") => Some(false),
        Some("1") => Some(true),
        Some("all") => None,
        Some(_) => return Err(Box::new(bad("archived must be 0, 1 or all", "bad_query"))),
    };
    let n = limit(&q)?;
    let now = identity::now_ms();
    let list = blocking(move || svc.store.runs(&user, state.as_deref(), archived, n)).await?;
    Ok(ok(
        json!({"runs": list.iter().map(|r| r.summary_json(now)).collect::<Vec<_>>()}),
    ))
}

/// v2 RUN_FLOW: the brief's fixed steps with their state from the log.
fn steps(run: &Run, events: &[server_agents::Event]) -> Vec<Value> {
    BRIEF_STEPS
        .iter()
        .map(|(id, label)| {
            let mine: Vec<&server_agents::Event> = events
                .iter()
                .filter(|e| e.step.as_deref() == Some(*id))
                .collect();
            let started = mine.iter().any(|e| e.event == "step.started");
            let last_start = mine.iter().rposition(|e| e.event == "step.started");
            let last_done = mine.iter().rposition(|e| e.event == "step.completed");
            let state = match (last_start, last_done) {
                (Some(s), Some(d)) if d > s => "done",
                _ if !started => "pending",
                _ if run.active() => "running",
                _ if run.state == "failed" => "failed",
                _ => "pending",
            };
            json!({"id": id, "label": label, "state": state})
        })
        .collect()
}

/// v2 TOOL_LOG: one entry per call, `ok` null while it runs.
fn tools(events: &[server_agents::Event]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for e in events {
        match e.event.as_str() {
            "tool.started" => {
                out.push(json!({"at": e.at, "tool": e.tool, "arg": e.arg, "ok": null}))
            }
            "tool.completed" => {
                let open = out.iter_mut().rev().find(|t| {
                    t.get("ok").is_some_and(Value::is_null)
                        && t.get("tool").and_then(Value::as_str) == e.tool.as_deref()
                });
                if let Some(t) = open.and_then(Value::as_object_mut) {
                    t.insert("ok".into(), json!(e.ok));
                    if e.arg.is_some() {
                        t.insert("arg".into(), json!(e.arg));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

async fn run(svc: Arc<Service>, user: String, id: String) -> Answer {
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    let now = identity::now_ms();
    let s = Arc::clone(&svc);
    let rid = id.clone();
    let found = blocking(move || {
        let Some(run) = s.store.run(&user, &rid)? else {
            return Ok(None);
        };
        let events = s.store.events(&user, &rid)?;
        Ok(Some((run, events)))
    })
    .await?;
    let Some((run, events)) = found else {
        return Err(Box::new(not_found()));
    };
    let mut v = run.detail_json(now);
    if let Some(o) = v.as_object_mut() {
        o.insert("steps".into(), json!(steps(&run, &events)));
        o.insert("tools".into(), json!(tools(&events)));
        if let Some(spec) = svc.load_task_spec(&id) {
            o.insert(
                "task".into(),
                serde_json::to_value(&spec).unwrap_or(Value::Null),
            );
        }
    }
    Ok(ok(v))
}

async fn create(svc: Arc<Service>, user: String, body: Body) -> Answer {
    let o = object(body).await?;
    if o.contains_key("routineId") {
        return Err(Box::new(bad(
            "Routines are not available yet.",
            "routines_unavailable",
        )));
    }
    let kind = o.get("kind").and_then(Value::as_str);
    let made = match kind {
        Some("brief") => {
            if o.keys().any(|k| k != "kind") {
                return Err(Box::new(bad(
                    "Only {\"kind\":\"brief\"} can be run.",
                    "bad_kind",
                )));
            }
            let s = Arc::clone(&svc);
            let u = user.clone();
            blocking(move || s.create(&u, "Daily brief")).await?
        }
        Some("task") => {
            for k in o.keys() {
                if !matches!(
                    k.as_str(),
                    "kind" | "prompt" | "harness" | "effort" | "approval" | "clientSentAt" | "clientTimeZone"
                ) {
                    return Err(Box::new(bad("Unknown field in task request.", "bad_field")));
                }
            }
            let prompt = o
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if prompt.is_empty() || prompt.chars().count() > 8192 {
                return Err(Box::new(bad(
                    "Task prompt must be between 1 and 8192 characters.",
                    "bad_prompt",
                )));
            }
            let harness = match o.get("harness") {
                None | Some(Value::Null) => "auto".to_owned(),
                Some(Value::String(h)) if h == "auto" => "auto".to_owned(),
                Some(Value::String(h))
                    if !h.is_empty()
                        && h.len() <= 64
                        && h.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
                        }) =>
                {
                    return Err(Box::new(bad(
                        "Only the automatic local harness is supported for free-text tasks.",
                        "harness_unsupported",
                    )));
                }
                _ => return Err(Box::new(bad("Invalid harness identifier.", "bad_harness"))),
            };
            let effort = match o.get("effort") {
                None | Some(Value::Null) => "medium".to_owned(),
                Some(Value::String(e)) if matches!(e.as_str(), "low" | "medium" | "high") => {
                    e.clone()
                }
                _ => {
                    return Err(Box::new(bad(
                        "Effort must be low, medium or high.",
                        "bad_effort",
                    )));
                }
            };
            let approval = match o.get("approval") {
                None | Some(Value::Null) => "ask".to_owned(),
                Some(Value::String(a)) if matches!(a.as_str(), "ask" | "auto") => a.clone(),
                _ => {
                    return Err(Box::new(bad(
                        "Approval must be ask or auto.",
                        "bad_approval",
                    )));
                }
            };
            let title: String = prompt
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("Task")
                .chars()
                .take(80)
                .collect();
            if approval == "auto" {
                let s_set = Arc::clone(&svc);
                let u_set = user.clone();
                let settings = blocking(move || s_set.store.settings(&u_set)).await?;
                if !settings.full_auto {
                    return Err(Box::new(reply::json(
                        StatusCode::FORBIDDEN,
                        &json!({
                            "error": "Full-auto approval is not enabled in your agent settings.",
                            "code": "auto_not_enabled"
                        }),
                        true,
                    )));
                }
            }
            let spec = TaskSpec {
                prompt: prompt.to_owned(),
                harness,
                effort,
                approval,
                client_sent_at: chat_prepare::turn_times::client_sent(&js_json::JValue::Num(
                    o.get("clientSentAt").and_then(Value::as_f64).unwrap_or(0.0),
                )),
                time_zone: o
                    .get("clientTimeZone")
                    .and_then(Value::as_str)
                    .filter(|z| chat_prepare::time::zone(z).is_some())
                    .map(str::to_owned),
            };
            let s = Arc::clone(&svc);
            let u = user.clone();
            blocking(move || s.create_task(&u, &title, spec)).await?
        }
        _ => {
            return Err(Box::new(bad(
                "Only {\"kind\":\"brief\"} or {\"kind\":\"task\"} can be run.",
                "bad_kind",
            )));
        }
    };
    match made {
        Ok(id) => Ok(reply::json(
            StatusCode::ACCEPTED,
            &json!({"runId": id}),
            true,
        )),
        Err(server_agents::Refusal::NotAllowed) => Err(Box::new(not_found())),
        Err(r) => Ok(reply::json(
            StatusCode::CONFLICT,
            &json!({"error": refusal_text(r), "code": r.code()}),
            true,
        )),
    }
}

fn refusal_text(r: server_agents::Refusal) -> &'static str {
    match r {
        server_agents::Refusal::Paused => "Agents are paused.",
        server_agents::Refusal::Busy => "Another agent run is in progress.",
        server_agents::Refusal::Cap => "The agents' token budget for today is used up.",
        server_agents::Refusal::NotAllowed => "not found",
    }
}

async fn cancel(svc: Arc<Service>, user: String, id: String, body: Body) -> Answer {
    object(body).await?;
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    match blocking(move || Ok(svc.cancel(&user, &id, "user"))).await? {
        Some(state) => Ok(ok(json!({"state": state}))),
        None => Err(Box::new(not_found())),
    }
}

async fn archive(svc: Arc<Service>, user: String, id: String, body: Body) -> Answer {
    let o = object(body).await?;
    let archived = match o.get("archived") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(Box::new(bad("archived must be true or false", "bad_body"))),
    };
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    match blocking(move || svc.store.archive(&user, &id, archived)).await? {
        None => Err(Box::new(not_found())),
        Some(false) => Ok(reply::json(
            StatusCode::CONFLICT,
            &json!({"error": "A run that is still active cannot be archived.", "code": "active"}),
            true,
        )),
        Some(true) => Ok(ok(json!({"ok": true, "archived": archived}))),
    }
}

fn settings_json(s: &Settings, used: i64) -> Value {
    json!({
        "paused": s.paused,
        "fullAuto": s.full_auto,
        "dailyTokenCap": s.daily_token_cap,
        "usedToday": used,
        "runTokenCap": server_agents::RUN_TOKEN_CAP,
        "maxRunSecs": s.max_run_secs,
    })
}

async fn settings_get(svc: Arc<Service>, user: String) -> Answer {
    let now = identity::now_ms();
    let (s, used) = blocking(move || {
        Ok((
            svc.store.settings(&user)?,
            svc.store
                .tokens_since(Some(&user), server_agents::day_start(now))?,
        ))
    })
    .await?;
    Ok(ok(settings_json(&s, used)))
}

async fn settings_put(svc: Arc<Service>, user: String, body: Body) -> Answer {
    let o = object(body).await?;
    if o.keys().any(|k| {
        !matches!(
            k.as_str(),
            "paused" | "fullAuto" | "dailyTokenCap" | "confirm"
        )
    }) {
        return Err(Box::new(bad("unknown setting", "bad_body")));
    }
    let paused = match o.get("paused") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(Box::new(bad("paused must be true or false", "bad_body"))),
    };
    match o.get("fullAuto") {
        None | Some(Value::Bool(false)) => {}
        // S4: Full auto needs agent writes and durable approvals; S1 has neither.
        Some(_) => {
            return Err(Box::new(bad(
                "Full auto is not available yet.",
                "full_auto_unavailable",
            )));
        }
    }
    let cap = match o.get("dailyTokenCap") {
        None => None,
        Some(v) => match v
            .as_i64()
            .filter(|n| (0..=server_agents::MAX_TOKEN_CAP).contains(n))
        {
            Some(n) => Some(n),
            None => {
                return Err(Box::new(bad(
                    "dailyTokenCap must be 0 to 10000000",
                    "bad_body",
                )));
            }
        },
    };
    let now = identity::now_ms();
    let (s, used) = blocking(move || {
        let mut s = svc.store.settings(&user)?;
        if let Some(p) = paused {
            s.paused = p;
        }
        if let Some(c) = cap {
            s.daily_token_cap = c;
        }
        svc.store.put_settings(&user, &s)?;
        let code = format!(
            "paused:{}{}",
            if s.paused { "on" } else { "off" },
            if cap.is_some() { ",cap" } else { "" }
        );
        svc.store.audit(
            &user,
            now,
            &server_agents::Audit {
                run_id: None,
                actor: "user",
                action: "settings.put",
                target: None,
                outcome: "ok",
                detail_code: Some(&code),
            },
        )?;
        let used = svc
            .store
            .tokens_since(Some(&user), server_agents::day_start(now))?;
        Ok((s, used))
    })
    .await?;
    Ok(ok(settings_json(&s, used)))
}

async fn stop(svc: Arc<Service>, user: String, body: Body) -> Answer {
    object(body).await?;
    let n = blocking(move || svc.stop_user(&user)).await?;
    Ok(ok(json!({"ok": true, "paused": true, "cancelled": n})))
}

async fn audit(svc: Arc<Service>, user: String, q: Vec<(String, String)>) -> Answer {
    let before = int(&q, "before")?;
    let n = limit(&q)?;
    let list = blocking(move || svc.store.audit_entries(&user, before, n)).await?;
    Ok(ok(
        json!({"entries": list.iter().map(server_agents::AuditEntry::json).collect::<Vec<_>>()}),
    ))
}

async fn admin_get(svc: Arc<Service>) -> Response<Body> {
    match blocking(move || svc.store.admin()).await {
        Ok(a) => ok(a.json()),
        Err(r) => *r,
    }
}

async fn admin_put(svc: Arc<Service>, admin: String, body: Body) -> Response<Body> {
    let o = match object(body).await {
        Ok(o) => o,
        Err(r) => return *r,
    };
    if o.keys().any(|k| {
        !matches!(
            k.as_str(),
            "enabled" | "maxConcurrentRuns" | "globalTokenCapPerDay" | "allowedUsers"
        )
    }) {
        return bad("unknown setting", "bad_body");
    }
    if o.get("maxConcurrentRuns")
        .is_some_and(|v| v.as_i64() != Some(1))
    {
        return bad("maxConcurrentRuns is 1", "bad_body");
    }
    let enabled = match o.get("enabled") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return bad("enabled must be true or false", "bad_body"),
    };
    let cap = match o.get("globalTokenCapPerDay") {
        None => None,
        Some(v) => match v
            .as_i64()
            .filter(|n| (0..=server_agents::MAX_TOKEN_CAP).contains(n))
        {
            Some(n) => Some(n),
            None => return bad("globalTokenCapPerDay must be 0 to 10000000", "bad_body"),
        },
    };
    let users = match o.get("allowedUsers") {
        None => None,
        Some(Value::Array(a)) => {
            let list: Option<Vec<String>> =
                a.iter().map(|u| u.as_str().map(str::to_owned)).collect();
            match list.filter(|l| server_agents::valid_allowed_users(l)) {
                Some(mut l) => {
                    l.sort();
                    l.dedup();
                    Some(l)
                }
                None => return bad("allowedUsers must be up to 64 account ids", "bad_body"),
            }
        }
        Some(_) => return bad("allowedUsers must be a list", "bad_body"),
    };
    let now = identity::now_ms();
    let done = blocking(move || {
        // One transaction: a stop that lands meanwhile is never overwritten with a stale copy.
        let a: Admin = svc.store.update_admin(|a| {
            if let Some(e) = enabled {
                a.enabled = e;
            }
            if let Some(c) = cap {
                a.global_token_cap = c;
            }
            if let Some(u) = users {
                a.allowed_users = u;
            }
        })?;
        svc.store.audit(
            &admin,
            now,
            &server_agents::Audit {
                run_id: None,
                actor: "user",
                action: "admin.put",
                target: None,
                outcome: "ok",
                detail_code: Some(if a.enabled { "enabled" } else { "disabled" }),
            },
        )?;
        Ok(a)
    })
    .await;
    match done {
        Ok(a) => ok(a.json()),
        Err(r) => *r,
    }
}

async fn admin_stop(svc: Arc<Service>, admin: String) -> Response<Body> {
    match blocking(move || svc.stop_all(&admin)).await {
        Ok(n) => ok(json!({"ok": true, "cancelled": n})),
        Err(r) => *r,
    }
}

const ATTACHMENT_BODY_LIMIT: usize = 3 * 1024 * 1024;
const ATTACHMENT_MAX_BYTES: usize = 2 * 1024 * 1024;
const ATTACHMENT_MAX_COUNT: usize = 10;

fn valid_attachment_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 120 || name.contains("..") {
        return false;
    }
    !name
        .chars()
        .any(|c| c == '/' || c == '\\' || c == '\0' || c.is_control())
}

fn allowed_attachment_ext(name: &str) -> bool {
    let Some(ext) = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    else {
        return false;
    };
    matches!(
        ext.as_str(),
        "txt"
            | "md"
            | "json"
            | "csv"
            | "log"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "rs"
            | "py"
            | "html"
            | "css"
            | "yaml"
            | "yml"
            | "toml"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "pdf"
    )
}

async fn attachments_list(svc: Arc<Service>, user: String, id: String) -> Answer {
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    let s = Arc::clone(&svc);
    let u = user.clone();
    let rid = id.clone();
    let owned = blocking(move || s.store.run(&u, &rid)).await?;
    if owned.is_none() {
        return Err(Box::new(not_found()));
    }
    let dir = svc.attachments_dir(&id);
    let mut items: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    if let Some(name) = entry.file_name().to_str() {
                        items.push(json!({"name": name, "bytes": meta.len()}));
                    }
                }
            }
        }
    }
    Ok(reply::json(
        StatusCode::OK,
        &json!({"attachments": items}),
        true,
    ))
}

async fn attachments_upload(svc: Arc<Service>, user: String, id: String, body: Body) -> Answer {
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    let bytes = axum::body::to_bytes(body, ATTACHMENT_BODY_LIMIT)
        .await
        .map_err(|_| {
            Box::new(reply::json(
                StatusCode::PAYLOAD_TOO_LARGE,
                &json!({"error": "Attachment payload too large.", "code": "too_large"}),
                true,
            ))
        })?;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Box::new(bad("Invalid JSON body.", "bad_json")))?;
    let Some(o) = val.as_object() else {
        return Err(Box::new(bad("Expected JSON object.", "bad_json")));
    };
    let name = o.get("name").and_then(Value::as_str).unwrap_or("");
    if !valid_attachment_name(name) {
        return Err(Box::new(bad("Invalid attachment filename.", "bad_name")));
    }
    if !allowed_attachment_ext(name) {
        return Err(Box::new(bad(
            "Attachment file type is not allowed.",
            "bad_type",
        )));
    }
    let ct = o
        .get("contentType")
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream");
    let data_b64 = o
        .get("dataBase64")
        .and_then(Value::as_str)
        .ok_or_else(|| Box::new(bad("Missing dataBase64.", "bad_data")))?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(data_b64)
        .map_err(|_| Box::new(bad("Invalid base64 payload.", "bad_data")))?;
    if decoded.len() > ATTACHMENT_MAX_BYTES {
        return Err(Box::new(reply::json(
            StatusCode::PAYLOAD_TOO_LARGE,
            &json!({"error": "Attachment exceeds 2 MiB limit.", "code": "too_large"}),
            true,
        )));
    }
    let s = Arc::clone(&svc);
    let u = user.clone();
    let rid = id.clone();
    let Some(run) = blocking(move || s.store.run(&u, &rid)).await? else {
        return Err(Box::new(not_found()));
    };
    if !matches!(run.state.as_str(), "queued" | "running") {
        return Err(Box::new(reply::json(
            StatusCode::CONFLICT,
            &json!({
                "error": "Attachments can only be added while a run is queued or running.",
                "code": "run_not_active"
            }),
            true,
        )));
    }
    let dir = svc.attachments_dir(&id);
    std::fs::create_dir_all(&dir).map_err(|_| {
        Box::new(reply::json(
            StatusCode::INTERNAL_SERVER_ERROR,
            &json!({"error": "Failed to prepare attachment workspace."}),
            true,
        ))
    })?;
    let existing = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.metadata().is_ok_and(|m| m.is_file()))
                .count()
        })
        .unwrap_or(0);
    if existing >= ATTACHMENT_MAX_COUNT {
        return Err(Box::new(bad("Maximum 10 attachments per run.", "too_many")));
    }
    let target = dir.join(name);
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(Box::new(reply::json(
                StatusCode::CONFLICT,
                &json!({
                    "error": "An attachment with that name already exists.",
                    "code": "attachment_exists"
                }),
                true,
            )));
        }
        Err(_) => {
            return Err(Box::new(reply::json(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({"error": "Failed to save attachment."}),
                true,
            )));
        }
    };
    use std::io::Write as _;
    file.write_all(&decoded).map_err(|_| {
        Box::new(reply::json(
            StatusCode::INTERNAL_SERVER_ERROR,
            &json!({"error": "Failed to save attachment."}),
            true,
        ))
    })?;
    let s2 = Arc::clone(&svc);
    let u2 = user.clone();
    let rid2 = id.clone();
    let nm2 = name.to_owned();
    let now = crate::identity::now_ms();
    let _ = blocking(move || {
        s2.store.audit(
            &u2,
            now,
            &server_agents::Audit {
                run_id: Some(&rid2),
                actor: &u2,
                action: "task.attach",
                target: Some(&nm2),
                outcome: "accepted",
                detail_code: None,
            },
        )
    })
    .await;
    Ok(reply::json(
        StatusCode::CREATED,
        &json!({"name": name, "bytes": decoded.len(), "contentType": ct}),
        true,
    ))
}


async fn outputs(svc: Arc<Service>, user: String, q: Vec<(String, String)>) -> Answer {
    let before = int(&q, "before")?;
    let n = limit(&q)?;
    let (items, states) = blocking(move || {
        let items = svc.store.feed(&user, None, before, n)?;
        let states = svc.store.states_of(&user, &link_ids(&items))?;
        Ok((items, states))
    })
    .await?;
    let list: Vec<Value> = items
        .iter()
        .filter(|i| i.kind == "briefing" || i.kind == "output")
        .map(|i| feed_json(i, &states))
        .collect();
    let next = (i64::try_from(items.len()).unwrap_or(0) == n)
        .then(|| items.last().map(|i| i.created_at))
        .flatten();
    let mut out = json!({ "outputs": list });
    if let (Some(next), Some(o)) = (next, out.as_object_mut()) {
        o.insert("next".into(), json!(next));
    }
    Ok(ok(out))
}

fn default_days() -> Vec<u8> {
    vec![0, 1, 2, 3, 4, 5, 6]
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct BriefingSchedule {
    pub enabled: bool,
    pub hour: u8,
    pub minute: u8,
    #[serde(default = "default_days")]
    pub days: Vec<u8>,
    pub timezone: String,
}

impl Default for BriefingSchedule {
    fn default() -> Self {
        Self {
            enabled: true,
            hour: 8,
            minute: 0,
            days: default_days(),
            timezone: "UTC".to_owned(),
        }
    }
}

fn briefing_schedule_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("agents-briefing-schedules.json")
}

fn read_all_briefing_schedules(
    data_dir: &std::path::Path,
) -> std::collections::HashMap<String, BriefingSchedule> {
    let path = briefing_schedule_path(data_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return std::collections::HashMap::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn read_briefing_schedule(data_dir: &std::path::Path, user: &str) -> BriefingSchedule {
    read_all_briefing_schedules(data_dir)
        .get(user)
        .cloned()
        .unwrap_or_default()
}

fn write_briefing_schedule(
    data_dir: &std::path::Path,
    user: &str,
    sched: &BriefingSchedule,
) -> std::io::Result<()> {
    let path = briefing_schedule_path(data_dir);
    let mut map = read_all_briefing_schedules(data_dir);
    map.insert(user.to_owned(), sched.clone());
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(&map)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// What the scheduler remembers across a restart: the slot each user was last fired for (so a restart inside the
/// fire minute does not fire it again) and when it last looked (so a slot that came due while the server was down is
/// fired late, once, when it comes back).
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SchedulerState {
    #[serde(default)]
    pub fired: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub last_tick_ms: Option<i64>,
}

/// A slot missed while the server was down is still fired when it comes back within this long (a restart, not a day off).
pub const CATCH_UP_MS: i64 = 6 * 3600 * 1000;

fn scheduler_state_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("agents-briefing-fired.json")
}

/// The saved scheduler state; missing or unreadable means a fresh one (the slot dedup then falls back to memory).
pub fn load_scheduler_state(data_dir: &std::path::Path) -> SchedulerState {
    std::fs::read(scheduler_state_path(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Saves the scheduler state atomically (write beside, then rename).
pub fn save_scheduler_state(data_dir: &std::path::Path, state: &SchedulerState) -> std::io::Result<()> {
    let path = scheduler_state_path(data_dir);
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec(state).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path)
}

/// The instant a local `date` `hour:minute` happens in `tz`. A repeated local time (DST fall-back) is its first
/// occurrence; a local time that does not exist (DST spring-forward) happens at the first minute that does.
fn slot_instant(tz: chrono_tz::Tz, date: chrono::NaiveDate, hour: u8, minute: u8) -> Option<i64> {
    use chrono::TimeZone;
    let mut naive = date.and_hms_opt(u32::from(hour), u32::from(minute), 0)?;
    for _ in 0..=180 {
        if let Some(dt) = tz.from_local_datetime(&naive).earliest() {
            return Some(dt.timestamp_millis());
        }
        naive += chrono::Duration::minutes(1);
    }
    None
}

/// Evaluates saved briefing schedules for the window `(since_ms, now_ms]` (UTC epoch ms) in each schedule's IANA
/// timezone, skipping paused users (`is_paused(user)`), and calls `enqueue(user)` once per local date+time slot (so a
/// DST fall-back repeated hour never double-fires, and a spring-forward gap fires right after the gap).
/// Only the newest due slot of a user fires in one call.
pub fn tick_briefing_schedules_since(
    data_dir: &std::path::Path,
    since_ms: i64,
    now_ms: i64,
    last_fired: &mut std::collections::HashMap<String, String>,
    is_paused: impl Fn(&str) -> bool,
    mut enqueue: impl FnMut(&str),
) -> Vec<String> {
    use chrono::Datelike;
    let (Some(since_dt), Some(now_dt)) = (
        chrono::DateTime::from_timestamp_millis(since_ms),
        chrono::DateTime::from_timestamp_millis(now_ms),
    ) else {
        return Vec::new();
    };
    let mut fired = Vec::new();
    for (user, sched) in read_all_briefing_schedules(data_dir) {
        if !sched.enabled || is_paused(&user) {
            continue;
        }
        let Ok(tz) = sched.timezone.parse::<chrono_tz::Tz>() else {
            continue;
        };
        let first = since_dt.with_timezone(&tz).date_naive();
        let last = now_dt.with_timezone(&tz).date_naive();
        let mut due: Option<(i64, String)> = None;
        let mut date = first;
        while date <= last {
            let weekday = date.weekday().num_days_from_sunday() as u8;
            if sched.days.contains(&weekday) {
                if let Some(at) = slot_instant(tz, date, sched.hour, sched.minute) {
                    if at > since_ms && at <= now_ms && due.as_ref().is_none_or(|(best, _)| at > *best) {
                        due = Some((at, format!("{}:{:02}:{:02}", date, sched.hour, sched.minute)));
                    }
                }
            }
            let Some(next) = date.succ_opt() else { break };
            date = next;
        }
        let Some((_, slot_key)) = due else { continue };
        if last_fired.get(&user).map(String::as_str) == Some(slot_key.as_str()) {
            continue;
        }
        last_fired.insert(user.clone(), slot_key);
        enqueue(&user);
        fired.push(user);
    }
    fired
}

/// The one-minute form: fires the slots that came due in the minute before `now_ms`.
pub fn tick_briefing_schedules(
    data_dir: &std::path::Path,
    now_ms: i64,
    last_fired: &mut std::collections::HashMap<String, String>,
    is_paused: impl Fn(&str) -> bool,
    enqueue: impl FnMut(&str),
) -> Vec<String> {
    tick_briefing_schedules_since(data_dir, now_ms - 60_000, now_ms, last_fired, is_paused, enqueue)
}

fn parse_briefing_schedule_patch(
    current: &BriefingSchedule,
    o: &serde_json::Map<String, Value>,
) -> Result<BriefingSchedule, (&'static str, &'static str)> {
    if o.keys().any(|k| !matches!(k.as_str(), "enabled" | "hour" | "minute" | "days" | "timezone")) {
        return Err(("unknown schedule field", "bad_body"));
    }
    let mut next = current.clone();
    if let Some(v) = o.get("enabled") {
        next.enabled = v.as_bool().ok_or(("enabled must be a boolean", "bad_body"))?;
    }
    if let Some(v) = o.get("hour") {
        let h = v.as_u64().ok_or(("hour must be 0..=23", "bad_body"))?;
        if h > 23 {
            return Err(("hour must be 0..=23", "bad_body"));
        }
        next.hour = h as u8;
    }
    if let Some(v) = o.get("minute") {
        let m = v.as_u64().ok_or(("minute must be 0..=59", "bad_body"))?;
        if m > 59 {
            return Err(("minute must be 0..=59", "bad_body"));
        }
        next.minute = m as u8;
    }
    if let Some(v) = o.get("days") {
        let arr = v.as_array().ok_or(("days must be an array of 0..=6", "bad_body"))?;
        let mut parsed = Vec::with_capacity(arr.len());
        for item in arr {
            let d = item.as_u64().ok_or(("days must be 0..=6", "bad_body"))?;
            if d > 6 {
                return Err(("days must be 0..=6", "bad_body"));
            }
            if !parsed.contains(&(d as u8)) {
                parsed.push(d as u8);
            }
        }
        next.days = parsed;
    }
    if let Some(v) = o.get("timezone") {
        let tz = v.as_str().ok_or(("timezone must be a string", "bad_body"))?.trim();
        if tz.is_empty() || tz.len() > 64 || tz.parse::<chrono_tz::Tz>().is_err() {
            return Err(("unknown IANA timezone", "bad_body"));
        }
        next.timezone = tz.to_owned();
    }
    Ok(next)
}

async fn briefing_schedule_get(app: &Arc<App>, user: String) -> Answer {
    let Some(dir) = app.config.data_dir.clone() else { return Err(Box::new(unavailable())); };
    let sched = tokio::task::spawn_blocking(move || read_briefing_schedule(&dir, &user))
        .await
        .map_err(|_| Box::new(unavailable()))?;
    Ok(ok(json!({ "schedule": sched })))
}

async fn briefing_schedule_put(app: &Arc<App>, user: String, body: Body) -> Answer {
    let o = object(body).await?;
    let Some(dir) = app.config.data_dir.clone() else { return Err(Box::new(unavailable())); };
    let user_c = user.clone();
    let current = tokio::task::spawn_blocking(move || read_briefing_schedule(&dir, &user_c))
        .await
        .map_err(|_| Box::new(unavailable()))?;
    let next = parse_briefing_schedule_patch(&current, &o)
        .map_err(|(msg, code)| Box::new(bad(msg, code)))?;
    let Some(dir) = app.config.data_dir.clone() else { return Err(Box::new(unavailable())); };
    let next_c = next.clone();
    tokio::task::spawn_blocking(move || write_briefing_schedule(&dir, &user, &next_c))
        .await
        .map_err(|_| Box::new(unavailable()))?
        .map_err(|_| Box::new(unavailable()))?;
    Ok(ok(json!({ "schedule": next })))
}

#[cfg(test)]
mod briefing_schedule_tests {
    use super::*;

    fn ms(iso: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(iso)
            .expect("valid rfc3339")
            .timestamp_millis()
    }

    #[test]
    fn schedule_default_and_roundtrip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let def = read_briefing_schedule(tmp.path(), "u1");
        assert_eq!(def, BriefingSchedule::default());

        let patch: serde_json::Map<String, Value> =
            serde_json::from_value(json!({ "enabled": false, "hour": 7, "minute": 30, "days": [1, 3, 5], "timezone": "America/New_York" }))
                .unwrap();
        let updated = parse_briefing_schedule_patch(&def, &patch).expect("valid patch");
        write_briefing_schedule(tmp.path(), "u1", &updated).expect("write");

        let reloaded = read_briefing_schedule(tmp.path(), "u1");
        assert_eq!(reloaded, updated);
        assert_eq!(read_briefing_schedule(tmp.path(), "u2"), BriefingSchedule::default());
    }

    #[test]
    fn schedule_rejects_invalid_fields_and_unknown_iana_tz() {
        let def = BriefingSchedule::default();
        for bad_json in [
            json!({ "hour": 24 }),
            json!({ "minute": 60 }),
            json!({ "days": [7] }),
            json!({ "timezone": "" }),
            json!({ "timezone": "Mars/Olympus" }),
            json!({ "timezone": "Not/A_Zone" }),
            json!({ "unknown": 1 }),
        ] {
            let map: serde_json::Map<String, Value> = serde_json::from_value(bad_json.clone()).unwrap();
            assert!(parse_briefing_schedule_patch(&def, &map).is_err(), "expected err for {bad_json}");
        }
    }

    #[test]
    fn scheduler_respects_iana_timezone_winter_and_summer() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // America/New_York 08:00 Monday (weekday 1)
        let sched = BriefingSchedule {
            enabled: true,
            hour: 8,
            minute: 0,
            days: vec![1],
            timezone: "America/New_York".to_owned(),
        };
        write_briefing_schedule(tmp.path(), "u1", &sched).expect("write");

        let mut last_fired = std::collections::HashMap::new();
        let mut enqueued = Vec::new();

        // Winter Monday 2026-01-05: 08:00Z is 03:00 EST -> must NOT fire
        tick_briefing_schedules(tmp.path(), ms("2026-01-05T08:00:00Z"), &mut last_fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert!(enqueued.is_empty(), "must not fire at 08:00Z in winter");

        // Winter Monday 2026-01-05: 13:00Z is 08:00 EST -> fires once
        tick_briefing_schedules(tmp.path(), ms("2026-01-05T13:00:00Z"), &mut last_fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert_eq!(enqueued.len(), 1, "must fire at 13:00Z in winter (08:00 EST)");

        // Summer Monday 2026-07-06: 08:00Z is 04:00 EDT -> must NOT fire
        tick_briefing_schedules(tmp.path(), ms("2026-07-06T08:00:00Z"), &mut last_fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert_eq!(enqueued.len(), 1, "must not fire at 08:00Z in summer");

        // Summer Monday 2026-07-06: 12:00Z is 08:00 EDT -> fires once
        tick_briefing_schedules(tmp.path(), ms("2026-07-06T12:00:00Z"), &mut last_fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert_eq!(enqueued.len(), 2, "must fire at 12:00Z in summer (08:00 EDT)");
    }

    #[test]
    fn scheduler_dst_fallback_fires_once_and_skips_paused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // 2026-11-01 is Sunday (weekday 0), DST fall-back in America/New_York:
        // 01:30 occurs twice: 05:30Z (EDT) and 06:30Z (EST).
        let sched = BriefingSchedule {
            enabled: true,
            hour: 1,
            minute: 30,
            days: vec![0],
            timezone: "America/New_York".to_owned(),
        };
        write_briefing_schedule(tmp.path(), "u1", &sched).expect("write");
        write_briefing_schedule(tmp.path(), "u_paused", &sched).expect("write");

        let mut last_fired = std::collections::HashMap::new();
        let mut enqueued = Vec::new();

        // First 01:30 (EDT = 05:30Z): u1 fires, u_paused skipped
        tick_briefing_schedules(
            tmp.path(),
            ms("2026-11-01T05:30:00Z"),
            &mut last_fired,
            |u| u == "u_paused",
            |u| enqueued.push(u.to_owned()),
        );
        assert_eq!(enqueued, vec!["u1".to_owned()]);

        // Second 01:30 (EST = 06:30Z): same local date+time slot -> must NOT double-fire
        tick_briefing_schedules(
            tmp.path(),
            ms("2026-11-01T06:30:00Z"),
            &mut last_fired,
            |u| u == "u_paused",
            |u| enqueued.push(u.to_owned()),
        );
        assert_eq!(enqueued, vec!["u1".to_owned()], "DST fall-back must fire only once");
    }

    fn ny_schedule(hour: u8, minute: u8, day: u8) -> BriefingSchedule {
        BriefingSchedule { enabled: true, hour, minute, days: vec![day], timezone: "America/New_York".to_owned() }
    }

    #[test]
    fn restart_inside_the_fire_minute_does_not_fire_again() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_briefing_schedule(tmp.path(), "u1", &ny_schedule(8, 0, 1)).expect("write");
        let now = ms("2026-01-05T13:00:10Z"); // Monday 08:00:10 EST
        let mut enqueued = Vec::new();
        let mut state = load_scheduler_state(tmp.path());
        tick_briefing_schedules_since(tmp.path(), now - 60_000, now, &mut state.fired, |_| false, |u| enqueued.push(u.to_owned()));
        state.last_tick_ms = Some(now);
        save_scheduler_state(tmp.path(), &state).expect("save");
        assert_eq!(enqueued.len(), 1);
        // The process is killed and starts again 5 s later: a new state read from disk, the same minute.
        let mut again = load_scheduler_state(tmp.path());
        assert_eq!(again, state, "the state survives a restart");
        let later = now + 5_000;
        tick_briefing_schedules_since(tmp.path(), again.last_tick_ms.unwrap_or(0), later, &mut again.fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert_eq!(enqueued.len(), 1, "a restart inside the fire minute must not fire the slot twice");
    }

    #[test]
    fn slot_missed_while_down_fires_once_when_back() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_briefing_schedule(tmp.path(), "u1", &ny_schedule(8, 0, 1)).expect("write");
        let last_tick = ms("2026-01-05T12:59:40Z"); // 07:59:40 EST, then the server is down
        let back = ms("2026-01-05T13:20:00Z"); // 08:20 EST
        let mut fired = std::collections::HashMap::new();
        let mut enqueued = Vec::new();
        tick_briefing_schedules_since(tmp.path(), last_tick, back, &mut fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert_eq!(enqueued, vec!["u1".to_owned()], "the 08:00 slot is fired late, once");
        tick_briefing_schedules_since(tmp.path(), back, back + 30_000, &mut fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert_eq!(enqueued.len(), 1, "and not again");
    }

    #[test]
    fn editing_the_time_to_one_already_past_does_not_fire_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_briefing_schedule(tmp.path(), "u1", &ny_schedule(8, 0, 1)).expect("write");
        let mut fired = std::collections::HashMap::new();
        let mut enqueued = Vec::new();
        // 14:00 EST on the Monday; the last tick was 30 s ago: the 08:00 slot is long past and was never missed.
        let now = ms("2026-01-05T19:00:00Z");
        tick_briefing_schedules_since(tmp.path(), now - 60_000, now, &mut fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert!(enqueued.is_empty());
    }

    #[test]
    fn dst_spring_forward_fires_right_after_the_gap() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // 2026-03-08 is a Sunday: 02:00-03:00 does not exist in America/New_York (02:00 EST -> 03:00 EDT at 07:00Z).
        write_briefing_schedule(tmp.path(), "u1", &ny_schedule(2, 30, 0)).expect("write");
        let mut fired = std::collections::HashMap::new();
        let mut enqueued = Vec::new();
        let before = ms("2026-03-08T06:59:30Z"); // 01:59:30 EST
        tick_briefing_schedules(tmp.path(), before, &mut fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert!(enqueued.is_empty(), "not before the gap");
        let after = ms("2026-03-08T07:00:10Z"); // 03:00:10 EDT
        tick_briefing_schedules(tmp.path(), after, &mut fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert_eq!(enqueued, vec!["u1".to_owned()], "the skipped 02:30 runs when the clock first reads 03:00");
        tick_briefing_schedules(tmp.path(), after + 30_000, &mut fired, |_| false, |u| enqueued.push(u.to_owned()));
        assert_eq!(enqueued.len(), 1, "once");
    }

    #[test]
    fn unreadable_scheduler_state_starts_fresh() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert_eq!(load_scheduler_state(tmp.path()), SchedulerState::default());
        std::fs::write(tmp.path().join("agents-briefing-fired.json"), b"{not json").expect("write");
        assert_eq!(load_scheduler_state(tmp.path()), SchedulerState::default());
    }

    #[test]
    fn non_allowed_member_gets_403_and_outputs_are_caller_scoped() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = server_agents::Store::open(tmp.path()).expect("open store");
        let admin_cfg = store.admin().expect("admin");
        let allowed = admin_cfg.allows("member-no-agents");
        assert!(!allowed, "member without Agents access is not allowed");
        assert_eq!(check_allowed_status("/api/agents/outputs", allowed), Some(StatusCode::FORBIDDEN));
        assert_eq!(check_allowed_status("/api/agents/briefing/schedule", allowed), Some(StatusCode::FORBIDDEN));
        assert_eq!(check_allowed_status("/api/agents/outputs", true), None);

        let b_items = store.feed("user-b", None, None, 50).expect("feed b");
        assert!(b_items.is_empty(), "user-b must not see user-a outputs");
    }
}

fn channel_json(c: &server_agents::Channel) -> Value {
    json!({
        "id": c.id,
        "name": c.name,
        "createdAt": c.created_at,
    })
}

async fn channels_list(svc: Arc<Service>, user: String) -> Answer {
    let list = blocking(move || svc.store.list_channels(&user)).await?;
    Ok(ok(json!({ "channels": list.iter().map(channel_json).collect::<Vec<_>>() })))
}

async fn channels_create(svc: Arc<Service>, user: String, body: Body) -> Answer {
    let o = object(body).await?;
    let raw = o
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if raw.is_empty() || raw.len() > 40 || !raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(Box::new(bad(
            "channel name must be 1..=40 ASCII letters, digits, hyphens or underscores",
            "bad_channel_name",
        )));
    }
    let name = raw.to_ascii_lowercase();
    let now = identity::now_ms();
    let created = blocking(move || svc.store.create_channel(&user, &name, now)).await?;
    Ok(reply::json(StatusCode::CREATED, &json!({ "channel": channel_json(&created) }), true))
}

async fn channels_delete(svc: Arc<Service>, user: String, id: String) -> Answer {
    let removed = blocking(move || svc.store.delete_channel(&user, &id)).await?;
    if !removed {
        return Err(Box::new(not_found()));
    }
    Ok(ok(json!({ "deleted": true })))
}


#[cfg(test)]
mod channels_authz_tests {
    use super::*;

    #[test]
    fn non_allowed_member_gets_403_and_cannot_access_other_users_channels() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = server_agents::Store::open(tmp.path()).expect("open");
        let allowed = store.admin().expect("admin").allows("member-no-agents");
        assert!(!allowed);
        assert_eq!(check_channels_allowed("/api/channels", allowed), Some(StatusCode::FORBIDDEN));
        assert_eq!(check_channels_allowed("/api/channels/ch_1", allowed), Some(StatusCode::FORBIDDEN));
        assert_eq!(check_channels_allowed("/api/channels", true), None);

        let ch = store.create_channel("user-a", "alerts", 1_700_000_000_000).expect("create");
        assert!(store.list_channels("user-b").expect("list b").is_empty());
        assert!(!store.delete_channel("user-b", &ch.id).expect("del b"));
        assert_eq!(store.list_channels("user-a").expect("list a").len(), 1);
    }
}


fn browser_executor_enabled() -> bool {
    matches!(
        std::env::var("NOEVIA_FEATURE_BROWSER_EXECUTOR")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "on"
    )
}

fn global_browser_manager() -> &'static noevia_browser_sidecar::SessionManager {
    static MGR: std::sync::OnceLock<noevia_browser_sidecar::SessionManager> =
        std::sync::OnceLock::new();
    MGR.get_or_init(|| {
        let initial: Vec<String> = std::env::var("BROWSER_EGRESS_ALLOWLIST")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        noevia_browser_sidecar::SessionManager::new(initial)
    })
}

fn map_browser_err(e: noevia_browser_sidecar::SessionError) -> Fail {
    use noevia_browser_sidecar::SessionError;
    match e {
        SessionError::CapReached => Box::new(reply::error(
            StatusCode::TOO_MANY_REQUESTS,
            "Maximum concurrent browser sessions reached (2).",
            true,
        )),
        SessionError::NotFound => Box::new(not_found()),
        SessionError::Forbidden => Box::new(reply::error(
            StatusCode::FORBIDDEN,
            "You do not own this browser session.",
            true,
        )),
        SessionError::BadUrl(u) => Box::new(bad(u.as_str(), "bad_url")),
        SessionError::LaunchFailed(m) => Box::new(reply::error(StatusCode::BAD_GATEWAY, &m, true)),
    }
}

async fn browser_allowlist_get(app: &Arc<App>) -> Response<Body> {
    let dir = app.config.data_dir.clone();
    let list = if let Some(d) = dir {
        let path = d.join("browser-egress-allowlist.json");
        std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
            .unwrap_or_else(|| global_browser_manager().allowlist())
    } else {
        global_browser_manager().allowlist()
    };
    ok(json!({ "allowlist": list }))
}

async fn browser_allowlist_put(app: &Arc<App>, body: Body) -> Response<Body> {
    let Ok(o) = object(body).await else {
        return bad("expected JSON object", "bad_body");
    };
    let Some(arr) = o.get("allowlist").and_then(Value::as_array) else {
        return bad("allowlist must be an array of host strings", "bad_body");
    };
    let entries: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let saved = global_browser_manager().set_allowlist(entries);
    if let Some(d) = app.config.data_dir.clone() {
        let path = d.join("browser-egress-allowlist.json");
        let tmp = path.with_extension("json.tmp");
        if let Ok(bytes) = serde_json::to_vec_pretty(&saved) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
    ok(json!({ "allowlist": saved }))
}

async fn browser_sessions_list(user: String) -> Answer {
    let enabled = browser_executor_enabled();
    if !enabled {
        return Ok(ok(json!({ "enabled": false, "sessions": [] })));
    }
    let sessions = global_browser_manager().list_for_user(&user, identity::now_ms());
    Ok(ok(json!({ "enabled": true, "sessions": sessions })))
}


fn load_browser_egress_grant_key() -> Option<egress::GrantKey> {
    if let Ok(path) = std::env::var("CODE_EGRESS_GRANT_KEY_FILE") {
        let p = path.trim();
        if !p.is_empty() {
            if let Ok(text) = std::fs::read_to_string(p) {
                if let Ok(k) = egress::GrantKey::from_hex(&text) {
                    return Some(k);
                }
            }
        }
    }
    if let Ok(raw) = std::env::var("CODE_EGRESS_GRANT_KEY") {
        if let Ok(k) = egress::GrantKey::from_hex(raw.trim()) {
            return Some(k);
        }
    }
    None
}

fn browser_egress_proxy_url() -> Option<String> {
    std::env::var("BROWSER_EGRESS_PROXY")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_owned())
        .filter(|v| !v.is_empty())
}

fn browser_session_ttl_ms() -> u64 {
    std::env::var("BROWSER_SESSION_IDLE_TTL_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&v| v >= 1_000)
        .unwrap_or(noevia_browser_sidecar::IDLE_TTL_MS as u64)
}

async fn send_browser_egress_revoke(task_id: &str) {
    let (Some(key), Some(proxy_url)) = (load_browser_egress_grant_key(), browser_egress_proxy_url())
    else {
        return;
    };
    let now_u64 = u64::try_from(identity::now_ms()).unwrap_or(1_700_000_000_000);
    let Some(revoke_tok) = mint_browser_egress_revoke(&key, task_id, now_u64) else {
        return;
    };
    let url = format!("{proxy_url}/v1/revoke");
    if let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(3))
        .build()
    {
        let _ = client
            .post(url)
            .header("authorization", format!("Bearer {revoke_tok}"))
            .send()
            .await;
    }
}

async fn browser_sessions_create(user: String, body: Body) -> Answer {
    if !browser_executor_enabled() {
        return Err(Box::new(reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Remote browser is disabled.",
            true,
        )));
    }
    let o = object(body).await?;
    let run_id = o.get("runId").and_then(Value::as_str).map(str::to_owned);
    let url = o.get("url").and_then(Value::as_str);
    let now = identity::now_ms();
    let now_u64 = u64::try_from(now).unwrap_or(1_700_000_000_000);
    let task_id = format!("br-{}", now_u64);
    let hosts = global_browser_manager().allowlist();
    let egress_tok = load_browser_egress_grant_key().and_then(|key| {
        mint_browser_egress_grant(&key, &task_id, &hosts, now_u64, browser_session_ttl_ms())
    });
    let sess = global_browser_manager()
        .create_with_token(&user, run_id, url, Some(task_id), egress_tok.as_deref(), now)
        .map_err(map_browser_err)?;
    Ok(reply::json(StatusCode::CREATED, &json!({ "session": sess }), true))
}

async fn browser_session_stream(user: String, id: String) -> Answer {
    if !browser_executor_enabled() {
        return Err(Box::new(reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Remote browser is disabled.",
            true,
        )));
    }
    let sess = global_browser_manager()
        .get_for_user(&user, &id, identity::now_ms())
        .map_err(map_browser_err)?;
    Ok(ok(json!({ "session": sess })))
}

async fn browser_session_action(user: String, id: String, body: Body) -> Answer {
    if !browser_executor_enabled() {
        return Err(Box::new(reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Remote browser is disabled.",
            true,
        )));
    }
    let o = object(body).await?;
    let kind = o.get("kind").and_then(Value::as_str).unwrap_or("");
    let url = o.get("url").and_then(Value::as_str);
    let sess = global_browser_manager()
        .action(&user, &id, kind, url, identity::now_ms())
        .map_err(map_browser_err)?;
    Ok(ok(json!({ "session": sess })))
}

async fn browser_session_delete(user: String, id: String) -> Answer {
    if !browser_executor_enabled() {
        return Err(Box::new(reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Remote browser is disabled.",
            true,
        )));
    }
    global_browser_manager()
        .delete(&user, &id, identity::now_ms())
        .map_err(map_browser_err)?;
    send_browser_egress_revoke(&id).await;
    Ok(ok(json!({ "deleted": true })))
}


/// Mint a signed `ngr1.` egress grant for a remote browser session using the
/// server-only `CODE_EGRESS_GRANT_KEY_FILE` / `CODE_EGRESS_GRANT_KEY`.
/// The sidecar never sees the signing key or any writable grants file.
pub(crate) fn mint_browser_egress_grant(
    key: &egress::GrantKey,
    task_id: &str,
    hosts: &[String],
    now_ms: u64,
    ttl_ms: u64,
) -> Option<String> {
    let g = egress::SignedGrant {
        act: egress::Act::Grant,
        task: task_id.to_owned(),
        hosts: hosts.to_vec(),
        iat: now_ms,
        exp: now_ms.saturating_add(ttl_ms),
        idle: ttl_ms,
        nonce: format!("{:022x}", now_ms),
    };
    egress::mint(key, &g)
}

pub(crate) fn mint_browser_egress_revoke(
    key: &egress::GrantKey,
    task_id: &str,
    now_ms: u64,
) -> Option<String> {
    let g = egress::SignedGrant {
        act: egress::Act::Revoke,
        task: task_id.to_owned(),
        hosts: Vec::new(),
        iat: now_ms,
        exp: now_ms.saturating_add(60_000),
        idle: 60_000,
        nonce: format!("{:022x}", now_ms.saturating_add(1)),
    };
    egress::mint(key, &g)
}

#[cfg(test)]
mod browser_sidecar_tests {
    use super::*;
    use noevia_browser_sidecar::{IDLE_TTL_MS, SessionError, SessionManager, UrlError, validate_url};

    #[test]
    fn member_without_agents_access_gets_403_on_browser_routes() {
        assert_eq!(
            check_allowed_status("/api/agents/browser/sessions", false),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            check_allowed_status("/api/agents/browser/sessions/bs_1/stream", false),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            check_allowed_status("/api/agents/browser/sessions/bs_1/action", false),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(check_allowed_status("/api/agents/browser/sessions", true), None);
    }

    #[test]
    fn cross_user_403_ssrf_rejected_cap_2_idle_ttl_and_delete_teardown() {
        let mgr = SessionManager::new(vec!["example.com".to_owned(), "127.0.0.1".to_owned()]);
        let t0 = 1_700_000_000_000i64;

        // file:// and 127.0.0.1 rejected even when allowlisted
        assert_eq!(
            validate_url("file:///etc/passwd", &mgr.allowlist()),
            Err(UrlError::DisallowedScheme)
        );
        assert_eq!(
            validate_url("http://127.0.0.1:8080/", &mgr.allowlist()),
            Err(UrlError::SsrfBlocked)
        );

        let s1 = mgr.create("user-a", None, Some("https://example.com/"), t0).ok();
        let s1_id = s1.map(|s| s.id).unwrap_or_default();
        assert!(mgr.create("user-a", None, None, t0 + 1000).is_ok());
        // Session cap = 2
        assert_eq!(mgr.create("user-a", None, None, t0 + 2000), Err(SessionError::CapReached));

        // Cross-user stream/action/delete -> 403 Forbidden
        assert_eq!(mgr.get_for_user("user-b", &s1_id, t0 + 3000), Err(SessionError::Forbidden));
        assert_eq!(mgr.action("user-b", &s1_id, "click", None, t0 + 3000), Err(SessionError::Forbidden));
        assert_eq!(mgr.delete("user-b", &s1_id, t0 + 3000), Err(SessionError::Forbidden));

        // DELETE teardown
        assert_eq!(mgr.delete("user-a", &s1_id, t0 + 4000), Ok(()));
        assert_eq!(mgr.get_for_user("user-a", &s1_id, t0 + 4000), Err(SessionError::NotFound));

        // Idle TTL expires remaining session
        assert!(mgr.list_for_user("user-a", t0 + 4000 + IDLE_TTL_MS + 1).is_empty());
    }

    #[test]
    fn signed_browser_egress_grant_verifies_and_forged_or_unsigned_is_refused() {
        let key = egress::GrantKey::from_bytes([0x42u8; 32]);
        let wrong_key = egress::GrantKey::from_bytes([0x99u8; 32]);
        let now = 1_700_000_000_000u64;
        let hosts = vec!["example.com".to_owned()];
        let tok = mint_browser_egress_grant(&key, "br-sess-1", &hosts, now, 600_000);
        assert!(tok.is_some());
        if let Some(t) = tok {
            assert!(t.starts_with(egress::GRANT_PREFIX));
            assert!(egress::verify(&key, t.as_bytes(), now + 1000).is_ok());
            // Forged with wrong key -> refused
            assert!(egress::verify(&wrong_key, t.as_bytes(), now + 1000).is_err());
            // Unsigned plain token -> refused
            assert!(egress::verify(&key, b"unsigned-token", now + 1000).is_err());
        }
        let rev = mint_browser_egress_revoke(&key, "br-sess-1", now + 2000);
        assert!(rev.is_some());
        if let Some(r) = rev {
            let parsed = egress::verify(&key, r.as_bytes(), now + 2000);
            assert!(parsed.is_ok());
            if let Ok(g) = parsed {
                assert_eq!(g.act, egress::Act::Revoke);
            }
        }
    }
}
