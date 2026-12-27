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
//!
//! Schedules (L38 PR 6; agent_schedules.rs), for an allowed account like the briefing schedule (403 otherwise):
//! `GET /api/agents/schedules`, `POST /api/agents/schedules` (a `rule` + `timezone`, or a `text` read by the fixed
//! rules and saved only with `confirm: true`), `POST /api/agents/schedules/parse` (`{text, timezone}`: what a phrase
//! would schedule, saved nowhere), `PUT|DELETE /api/agents/schedules/{id}`, `POST /api/agents/schedules/{id}/pause|resume`.
//! `GET|PUT /api/agents/briefing/schedule` still work: they read and edit the schedule `brief`.
use crate::agent_schedules as schedules;
use crate::agents_runner::{Service, TaskSpec, BRIEF_STEPS, TASK_STEPS};
use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use base64::Engine as _;
use serde_json::{json, Map, Value};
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
        || path == "/api/agents/schedules"
        || path.starts_with("/api/agents/schedules/")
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
    match crate::egress::spawn_blocking_in_context(f).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(server_agents::Error::Conflict)) => Err(Box::new(reply::json(
            StatusCode::CONFLICT,
            &json!({"error": "Channel already exists.", "code": "conflict"}),
            true,
        ))),
        _ => Err(Box::new(unavailable())),
    }
}

const RESERVED_CHANNEL_SLUGS: &[&str] = &["brief", "tasks", "all", "everything"];

fn is_valid_channel_slug(norm: &str) -> bool {
    !norm.is_empty()
        && norm.len() <= 40
        && norm
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !RESERVED_CHANNEL_SLUGS.contains(&norm)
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
    let user = authn.user.id.clone();
    // R3-1: Refuse external-capable agent run / reply / browser-session mutations for ANY
    // credential of a Diary-tainted tenant (read-only GETs and cancel/stop remain available).
    if matches!(parts.method, Method::POST | Method::PUT) {
        let segs_pre: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let rest_pre = segs_pre.get(2..).unwrap_or_default();
        let is_egress_mutation = matches!(
            rest_pre,
            ["runs"]
                | ["runs", _, "steer"]
                | ["runs", _, "attachments"]
                | ["approvals", _]
                | ["feed", "reply"]
                | ["feed", "proposals", _, "confirm"]
                | ["browser", "sessions"]
                | ["browser", "sessions", _, "action"]
                | ["schedules"]
                | ["schedules", "parse"]
                | ["schedules", _]
                | ["schedules", _, "resume"]
                | ["briefing", "schedule"]
        );
        if is_egress_mutation {
            if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &user).await {
                return refused;
            }
        }
    }
    let Some(svc) = app.agents.clone() else {
        return unavailable();
    };
    // Only a person at the keyboard may have a model loaded for a run. A service token (n8n and the like) is not one,
    // nor is a device token, which `/api/models/load` treats as a member's whatever the account is.
    let trigger = if authn.is_service() {
        "service"
    } else if authn.is_device() || authn.user.role != authn.account_role {
        "device"
    } else {
        "manual"
    };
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
            (Method::POST, ["stop"]) => admin_stop(app, svc, user).await,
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
            return reply::error(
                StatusCode::FORBIDDEN,
                "Agents access is not enabled for this account.",
                true,
            );
        }
        return not_found();
    }
    if path == CHANNELS || path.starts_with("/api/channels/") {
        let ch_rest = segs.get(2..).unwrap_or_default();
        let res = match (m, ch_rest) {
            (Method::GET, []) => channels_list(svc, user).await,
            (Method::POST, []) => channels_create(svc, user, body).await,
            (Method::PATCH, [id]) => channels_update(svc, user, (*id).to_owned(), body).await,
            (Method::DELETE, [id]) => {
                channels_delete(app.config.data_dir.clone(), svc, user, (*id).to_owned()).await
            }
            _ => Err(Box::new(not_found())),
        };
        return res.unwrap_or_else(|r| *r);
    }
    let rest = segs.get(2..).unwrap_or_default();
    let result = match (m, rest) {
        (Method::GET, ["feed"]) => feed(svc, user, q).await,
        (Method::GET, ["feed", "messages"]) => feed_messages(svc, user, q).await,
        (Method::POST, ["feed", "reply"]) => {
            let max_effort = if authn.user.role == Role::Admin {
                "high".to_owned()
            } else {
                crate::reasoning_settings_routes::read_member_max_effort(app)
            };
            feed_reply_as(
                app.config.data_dir.clone(),
                svc,
                user,
                body,
                trigger,
                authn.user.role,
                &max_effort,
            )
            .await
        }
        (Method::POST, ["feed", "proposals", id, "confirm"]) => {
            feed_proposal_confirm(
                app.config.data_dir.clone(),
                svc,
                user,
                (*id).to_owned(),
                body,
            )
            .await
        }
        (Method::POST, ["feed", "proposals", id, "cancel"]) => {
            feed_proposal_cancel(svc, user, (*id).to_owned(), body).await
        }
        (Method::GET, ["outputs"]) => outputs(svc, user, q).await,
        (Method::GET, ["browser", "sessions"]) => browser_sessions_list(user).await,
        (Method::POST, ["browser", "sessions"]) => browser_sessions_create(user, body).await,
        (Method::GET, ["browser", "sessions", id, "stream"]) => {
            browser_session_stream(user, (*id).to_owned()).await
        }
        (Method::POST, ["browser", "sessions", id, "action"]) => {
            browser_session_action(user, (*id).to_owned(), body).await
        }
        (Method::DELETE, ["browser", "sessions", id]) => {
            browser_session_delete(user, (*id).to_owned()).await
        }
        (Method::GET, ["briefing", "schedule"]) => briefing_schedule_get(app, user).await,
        (Method::PUT, ["briefing", "schedule"]) => briefing_schedule_put(app, user, body).await,
        (Method::GET, ["schedules"]) => schedules_list(app, user).await,
        (Method::POST, ["schedules"]) => schedules_create(app, user, body).await,
        (Method::POST, ["schedules", "parse"]) => schedules_parse(svc, user, body).await,
        (Method::PUT, ["schedules", id]) => {
            schedules_update(app, user, (*id).to_owned(), body).await
        }
        (Method::DELETE, ["schedules", id]) => schedules_delete(app, user, (*id).to_owned()).await,
        (Method::POST, ["schedules", id, "pause"]) => {
            schedules_set_enabled(app, user, (*id).to_owned(), false, body).await
        }
        (Method::POST, ["schedules", id, "resume"]) => {
            schedules_set_enabled(app, user, (*id).to_owned(), true, body).await
        }
        (Method::POST, ["feed", id, action @ ("read" | "dismiss")]) => {
            mark(svc, user, (*id).to_owned(), *action == "dismiss", body).await
        }
        (Method::GET, ["summary"]) => summary(svc, user, q).await,
        (Method::GET, ["runs"]) => runs(svc, user, q).await,
        (Method::POST, ["runs"]) => {
            let max_effort = if authn.user.role == Role::Admin {
                "high".to_owned()
            } else {
                crate::reasoning_settings_routes::read_member_max_effort(app)
            };
            create(svc, user, body, trigger, authn.user.role, &max_effort).await
        }
        (Method::GET, ["runs", id]) => run(svc, user, (*id).to_owned()).await,
        (Method::POST, ["runs", id, "cancel"]) => cancel(svc, user, (*id).to_owned(), body).await,
        (Method::POST, ["runs", id, "archive"]) => archive(svc, user, (*id).to_owned(), body).await,
        (Method::GET, ["runs", id, "attachments"]) => {
            attachments_list(svc, user, (*id).to_owned()).await
        }
        (Method::POST, ["runs", id, "attachments"]) => {
            attachments_upload(svc, user, (*id).to_owned(), body).await
        }
        (Method::GET, ["runs", id, "outputs"]) => {
            run_outputs_list(svc, user, (*id).to_owned()).await
        }
        (Method::GET, ["runs", id, "outputs", name]) => {
            run_output_download(svc, user, (*id).to_owned(), (*name).to_owned()).await
        }
        (Method::POST, ["runs", id, "steer"]) => run_steer(svc, user, (*id).to_owned(), body).await,
        (Method::POST, ["approvals", id]) => {
            decide_approval(app, svc, user, (*id).to_owned(), body).await
        }
        (Method::GET, ["waiting-room"]) => waiting_room_get(svc, user).await,
        (Method::POST, ["waiting-room", id, "promote"]) => {
            waiting_room_promote(svc, user, (*id).to_owned()).await
        }
        (Method::POST, ["waiting-room", id, "dismiss"]) => {
            waiting_room_dismiss(svc, user, (*id).to_owned()).await
        }
        (Method::POST, ["waiting-room", id, "defer"]) => {
            waiting_room_defer(svc, user, (*id).to_owned(), body).await
        }
        (Method::GET, ["memory"]) => memory_identity_get(svc, user).await,
        (Method::GET, ["identity"]) => identity_sheet_get(svc, user).await,
        (Method::POST, ["identity", "traits", id, "approve"]) => {
            identity_trait_decide(svc, user, (*id).to_owned(), true, trigger).await
        }
        (Method::POST, ["identity", "traits", id, "reject"]) => {
            identity_trait_decide(svc, user, (*id).to_owned(), false, trigger).await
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
    let channel = param(&q, "channel")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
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
    let channel = param(&q, "channel")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let n = limit(&q)?;
    let now = identity::now_ms();
    let list = blocking(move || {
        svc.store
            .runs_in_channel(&user, state.as_deref(), archived, channel.as_deref(), n)
    })
    .await?;
    Ok(ok(
        json!({"runs": list.iter().map(|r| r.summary_json(now)).collect::<Vec<_>>()}),
    ))
}

/// Formats a single tool call step label using the canonical redacted tool entry.
fn tool_step_label(tool: &str, arg: Option<&str>, diary_hidden: bool) -> String {
    if diary_hidden {
        return format!("Tool: {DIARY_PLACEHOLDER}");
    }
    match arg {
        Some(a) if !a.is_empty() && !a.starts_with("argument hidden") => {
            let short: String = a.chars().take(80).collect();
            format!("Tool: {tool} ({short})")
        }
        _ => format!("Tool: {tool}"),
    }
}

/// v2 RUN_FLOW: the run kind's fixed steps with their state from the log, plus any governed
/// tool calls executed during a task run (redacted through [`redact_tool_entry`], noevia#4238).
pub(crate) fn steps(run: &Run, events: &[server_agents::Event]) -> Vec<Value> {
    let fixed = if run.kind == "task" {
        TASK_STEPS
    } else {
        BRIEF_STEPS
    };
    let tool_steps: Vec<Value> =
        if run.kind == "task" {
            struct ToolStepEntry {
                raw: Option<String>,
                name: String,
                arg: Option<String>,
                ok: Option<bool>,
                diary_hidden: bool,
            }
            let mut list: Vec<ToolStepEntry> = Vec::new();
            for e in events {
                if e.tool.as_deref() == Some("model.complete") {
                    continue;
                }
                let (display_tool, safe_arg, is_diary) =
                    redact_tool_entry(e.tool.as_deref(), e.arg.as_deref());
                match e.event.as_str() {
                    "tool.started" => {
                        let name = display_tool.unwrap_or_else(|| "tool".to_owned());
                        list.push(ToolStepEntry {
                            raw: e.tool.clone(),
                            name,
                            arg: safe_arg,
                            ok: None,
                            diary_hidden: is_diary,
                        });
                    }
                    "tool.completed" => {
                        if let Some(entry) = list.iter_mut().rev().find(|item| {
                            item.ok.is_none() && item.raw.as_deref() == e.tool.as_deref()
                        }) {
                            entry.ok = e.ok;
                            if is_diary || entry.diary_hidden {
                                entry.name = DIARY_PLACEHOLDER.to_owned();
                                entry.arg = Some(DIARY_PLACEHOLDER.to_owned());
                                entry.diary_hidden = true;
                            } else if let Some(arg) = safe_arg {
                                entry.arg = Some(arg);
                            }
                        }
                    }
                    _ => {}
                }
            }
            list.into_iter()
                .enumerate()
                .map(
                    |(
                        i,
                        ToolStepEntry {
                            name,
                            arg,
                            ok,
                            diary_hidden,
                            ..
                        },
                    )| {
                        let state = match ok {
                            Some(true) => "done",
                            Some(false) => "failed",
                            None if run.active() => "running",
                            None if run.state == "failed" => "failed",
                            None => "pending",
                        };
                        json!({
                            "id": format!("tool-{}", i + 1),
                            "label": tool_step_label(&name, arg.as_deref(), diary_hidden),
                            "state": state,
                        })
                    },
                )
                .collect()
        } else {
            Vec::new()
        };

    let mut out = Vec::with_capacity(fixed.len() + tool_steps.len());
    for (id, label) in fixed {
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
        out.push(json!({"id": id, "label": label, "state": state}));
        if *id == "write" && !tool_steps.is_empty() {
            out.extend(tool_steps.iter().cloned());
        }
    }
    out
}

const DIARY_PLACEHOLDER: &str = "Diary (hidden)";
const REDACT_SCAN_MAX_BYTES: usize = 4096;
const MAX_JSON_DEPTH: usize = 4;
const MAX_PARSE_JSON_DEPTH: usize = 32;
const MAX_DISPLAY_CHARS: usize = 320;
const MAX_ARRAY_ITEMS: usize = 6;

const DIARY_ARG_NEEDLES: &[&[u8]] = &[
    b"/var/lib/noevia-diary",
    b"noevia-diary",
    b"diaryro",
    b"diary_entry",
    b"diary-entry",
];

fn is_safe_display_key(key_lower: &str) -> bool {
    matches!(
        key_lower,
        "action"
            | "category"
            | "channel"
            | "channel_id"
            | "channelid"
            | "count"
            | "days"
            | "dir"
            | "file"
            | "filename"
            | "format"
            | "from"
            | "hours"
            | "id"
            | "k"
            | "kind"
            | "lang"
            | "language"
            | "limit"
            | "locale"
            | "max"
            | "method"
            | "min"
            | "mode"
            | "model"
            | "name"
            | "offset"
            | "order"
            | "page"
            | "page_id"
            | "pageid"
            | "path"
            | "q"
            | "query"
            | "run_id"
            | "runid"
            | "scope"
            | "since"
            | "sort"
            | "space_id"
            | "spaceid"
            | "status"
            | "title"
            | "to"
            | "type"
            | "until"
            | "uri"
            | "url"
    )
}

fn is_url_key(key_lower: &str) -> bool {
    matches!(key_lower, "url" | "uri")
}

fn is_path_key(key_lower: &str) -> bool {
    matches!(key_lower, "path" | "file" | "filename" | "dir")
}

fn is_numeric_key(key_lower: &str) -> bool {
    matches!(
        key_lower,
        "limit" | "offset" | "count" | "page" | "days" | "hours" | "max" | "min" | "k"
    )
}

/// Bounded, zero-allocation ASCII case-insensitive byte substring search.
fn contains_ascii_ci_bounded(haystack: &str, needle_lower: &[u8], max_bytes: usize) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let bytes = haystack.as_bytes();
    let end = bytes.len().min(max_bytes);
    let Some(window_src) = bytes.get(..end) else {
        return false;
    };
    if window_src.len() < needle_lower.len() {
        return false;
    }
    window_src.windows(needle_lower.len()).any(|w| {
        w.iter()
            .zip(needle_lower.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
    })
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Bounded lossy UTF-8 percent-decoding for Diary detection (scans at most `max_bytes`).
fn percent_decode_bounded_lossy(raw: &str, max_bytes: usize) -> String {
    let bytes = raw.as_bytes();
    let end = bytes.len().min(max_bytes);
    let mut out = Vec::with_capacity(end);
    let mut i = 0usize;
    while i < end {
        if bytes.get(i) == Some(&b'%') && i + 2 < end {
            if let (Some(h1), Some(h2)) = (
                bytes.get(i + 1).copied().and_then(hex_val),
                bytes.get(i + 2).copied().and_then(hex_val),
            ) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        if let Some(&b) = bytes.get(i) {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn touches_diary_text_full(s: &str) -> bool {
    DIARY_ARG_NEEDLES
        .iter()
        .any(|needle| contains_ascii_ci_bounded(s, needle, s.len()))
}

fn touches_diary_text(s: &str) -> bool {
    DIARY_ARG_NEEDLES
        .iter()
        .any(|needle| contains_ascii_ci_bounded(s, needle, REDACT_SCAN_MAX_BYTES))
}

pub(crate) fn touches_diary(tool: Option<&str>, arg: Option<&str>) -> bool {
    if let Some(t) = tool {
        if contains_ascii_ci_bounded(t, b"diary", REDACT_SCAN_MAX_BYTES) {
            return true;
        }
    }
    if let Some(a) = arg {
        // Zero-allocation scan over full raw arg catches late Diary markers even when arg > 4 KiB.
        if touches_diary_text_full(a) {
            return true;
        }
        if a.as_bytes()
            .iter()
            .take(REDACT_SCAN_MAX_BYTES)
            .any(|&b| b == b'%')
        {
            let decoded = percent_decode_bounded_lossy(a, REDACT_SCAN_MAX_BYTES);
            if touches_diary_text(&decoded) {
                return true;
            }
        }
    }
    false
}

fn json_contains_diary(val: &Value) -> bool {
    match val {
        Value::String(s) => touches_diary_text(s),
        Value::Array(arr) => arr.iter().any(json_contains_diary),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| touches_diary_text(k) || json_contains_diary(v)),
        _ => false,
    }
}

fn contains_pem(s: &str) -> bool {
    contains_ascii_ci_bounded(s, b"-----begin", REDACT_SCAN_MAX_BYTES)
        && contains_ascii_ci_bounded(s, b"private key", REDACT_SCAN_MAX_BYTES)
}

fn contains_percent_encoded(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes
        .windows(3)
        .any(|w| matches!(w, [b'%', h1, h2] if h1.is_ascii_hexdigit() && h2.is_ascii_hexdigit()))
}

fn is_token_run_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'/' | b'=' | b'-')
}

fn has_known_secret_prefix(tok: &str) -> bool {
    if tok.starts_with("AKIA") && tok.len() > 4 {
        return true;
    }
    let low = tok.to_ascii_lowercase();
    if low.starts_with("sk-") && tok.len() > 3 {
        return true;
    }
    if (low.starts_with("ghp_")
        || low.starts_with("gho_")
        || low.starts_with("ghu_")
        || low.starts_with("ghs_"))
        && tok.len() > 4
    {
        return true;
    }
    if low.starts_with("github_pat_") && tok.len() > 11 {
        return true;
    }
    if low.starts_with("ngr1.") && tok.len() > 5 {
        return true;
    }
    let lb = low.as_bytes();
    if lb.len() > 5
        && lb.starts_with(b"xox")
        && matches!(lb.get(3), Some(b'b' | b'p' | b'a' | b's' | b'r'))
        && lb.get(4) == Some(&b'-')
    {
        return true;
    }
    false
}

/// Checks whether `s` itself OR any `.`, `_`, or `-` separated sub-part starts with a known secret prefix.
fn has_prefix_at_any_subpart(s: &str) -> bool {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if i == 0
            || bytes
                .get(i - 1)
                .is_some_and(|&b| matches!(b, b'.' | b'_' | b'-' | b',' | b'\'' | b'?' | b'!'))
        {
            if let Some(sub) = s.get(i..) {
                if has_known_secret_prefix(sub) {
                    return true;
                }
            }
        }
    }
    false
}

fn is_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn replace_bearer_or_basic_tail(s: &str) -> String {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if !s.is_char_boundary(i) {
            continue;
        }
        if i > 0 && bytes.get(i - 1).is_some_and(|&b| is_word_char(b)) {
            continue;
        }
        let rest = s.get(i..).unwrap_or("");
        let rest_bytes = rest.as_bytes();
        let scheme_len = if rest_bytes.len() >= 6
            && rest_bytes
                .get(..6)
                .is_some_and(|w| w.eq_ignore_ascii_case(b"bearer"))
        {
            6
        } else if rest_bytes.len() >= 5
            && rest_bytes
                .get(..5)
                .is_some_and(|w| w.eq_ignore_ascii_case(b"basic"))
        {
            5
        } else {
            continue;
        };
        let after_str = rest.get(scheme_len..).unwrap_or("");
        let has_sep = after_str
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || c == ':' || c == '=')
            || after_str
                .as_bytes()
                .get(..3)
                .is_some_and(|w| w.eq_ignore_ascii_case(b"%20"));
        if has_sep {
            let prefix = s.get(..i).unwrap_or("");
            return format!("{prefix}[redacted]");
        }
    }
    s.to_owned()
}

fn scrub_long_token_runs(tok: &str) -> String {
    let bytes = tok.as_bytes();
    let mut out = String::with_capacity(tok.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i).is_some_and(|&b| is_token_run_byte(b)) {
            let mut j = i;
            while j < bytes.len() && bytes.get(j).is_some_and(|&b| is_token_run_byte(b)) {
                j += 1;
            }
            if j - i >= 20 {
                out.push_str("[redacted]");
            } else if let Some(seg) = tok.get(i..j) {
                out.push_str(seg);
            }
            i = j;
        } else if let Some(ch) = tok.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Final belt-and-braces pass: PEM blocks, Bearer/Basic + anything, known prefixes, %-encoded runs,
/// and >=20-char runs of [A-Za-z0-9_+/=-].
fn belt_and_braces_scrub(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if contains_pem(&cleaned) {
        return "[redacted]".to_owned();
    }
    let bearer_done = replace_bearer_or_basic_tail(&cleaned);
    let mut out = String::with_capacity(bearer_done.len());
    let mut cursor = 0usize;
    let bytes = bearer_done.as_bytes();
    while cursor < bytes.len() {
        let Some(ch) = bearer_done.get(cursor..).and_then(|s| s.chars().next()) else {
            break;
        };
        if ch.is_whitespace() {
            out.push(ch);
            cursor += ch.len_utf8();
            continue;
        }
        let mut end = cursor + ch.len_utf8();
        while let Some(nc) = bearer_done.get(end..).and_then(|s| s.chars().next()) {
            if nc.is_whitespace() {
                break;
            }
            end += nc.len_utf8();
        }
        let part = bearer_done.get(cursor..end).unwrap_or("");
        cursor = end;
        if part == "[redacted]" || part == "[hidden]" {
            out.push_str(part);
            continue;
        }
        if contains_percent_encoded(part) {
            out.push_str("[redacted]");
            continue;
        }
        let trimmed = part.trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';'
            )
        });
        if has_prefix_at_any_subpart(trimmed) {
            out.push_str("[redacted]");
            continue;
        }
        out.push_str(&scrub_long_token_runs(part));
    }
    out
}

fn is_valid_host_label(label: &str) -> bool {
    if label.is_empty() || label.len() >= 20 {
        return false;
    }
    if label.starts_with('-') || label.ends_with('-') {
        return false;
    }
    if label
        .as_bytes()
        .get(..4)
        .is_some_and(|w| w.eq_ignore_ascii_case(b"xn--"))
    {
        return false;
    }
    if !label
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return false;
    }
    if has_prefix_at_any_subpart(label) {
        return false;
    }
    true
}

/// A path or URL segment is shown only if it is under 20 chars TOTAL (dots included), ASCII safe,
/// and no `.`, `_`, or `-` separated sub-part matches a known secret prefix.
fn is_safe_path_segment(seg: &str) -> bool {
    if seg.is_empty() || seg.len() >= 20 {
        return false;
    }
    if !seg
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return false;
    }
    if has_prefix_at_any_subpart(seg) {
        return false;
    }
    if belt_and_braces_scrub(seg) != seg {
        return false;
    }
    true
}

/// Strict URL sanitizer using `url::Url::parse`: http/https only, stripped userinfo/query/fragment,
/// validated host labels and numeric port, per-segment path filtering. Also flags `diary_hit` if a
/// rejected/long parsed URL host touches the Diary.
fn sanitize_url_display(raw: &str, diary_hit: &mut bool) -> String {
    if raw.chars().any(|c| c.is_control() || c == '\\') {
        return "[hidden]".to_owned();
    }
    let trimmed = raw.trim();
    let ok_scheme_prefix = (trimmed.len() >= 8
        && trimmed
            .as_bytes()
            .get(..8)
            .is_some_and(|w| w.eq_ignore_ascii_case(b"https://")))
        || (trimmed.len() >= 7
            && trimmed
                .as_bytes()
                .get(..7)
                .is_some_and(|w| w.eq_ignore_ascii_case(b"http://")));
    if !ok_scheme_prefix {
        return "[hidden]".to_owned();
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return "[hidden]".to_owned();
    };
    let scheme = match parsed.scheme() {
        "https" => "https",
        "http" => "http",
        _ => return "[hidden]".to_owned(),
    };
    let Some(host) = parsed.host_str() else {
        return "[hidden]".to_owned();
    };
    if host.is_empty() {
        return "[hidden]".to_owned();
    }
    if touches_diary_text(host) {
        *diary_hit = true;
    }
    let host_ok = if host.starts_with('[') && host.ends_with(']') {
        let inner = host.get(1..host.len() - 1).unwrap_or("");
        !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
    } else {
        !host.split('.').any(|lbl| !is_valid_host_label(lbl))
    };
    if !host_ok {
        return "[hidden]".to_owned();
    }

    let kept: Vec<&str> = parsed
        .path()
        .split('/')
        .filter(|seg| !seg.is_empty() && is_safe_path_segment(seg))
        .collect();

    let authority = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    if kept.is_empty() {
        format!("{scheme}://{authority}")
    } else {
        format!("{scheme}://{authority}/{}", kept.join("/"))
    }
}

/// Segment-by-segment path sanitizer: preserves normal long paths while dropping segments >=20 chars
/// total or with any `.`/`_`/`-` sub-part matching a known secret prefix.
fn sanitize_path_display(raw: &str) -> String {
    if raw.chars().any(|c| c.is_control() || c == '\\') {
        return "[hidden]".to_owned();
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || contains_pem(trimmed) {
        return "[hidden]".to_owned();
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '?' | '#' | '@' | ':' | '`'))
    {
        return "[hidden]".to_owned();
    }
    let leading_slash = trimmed.starts_with('/');
    let kept: Vec<&str> = trimmed
        .split('/')
        .filter(|seg| !seg.is_empty() && is_safe_path_segment(seg))
        .collect();
    if kept.is_empty() {
        return "[hidden]".to_owned();
    }
    if leading_slash {
        format!("/{}", kept.join("/"))
    } else {
        kept.join("/")
    }
}

/// ASCII-only free-text charset: printable ASCII letters, digits, spaces, and `.,-_'?!`.
/// Non-ASCII free text (including fullwidth homoglyphs) is rejected as `[hidden]`.
fn is_allowed_free_text_char(c: char) -> bool {
    c.is_ascii_alphabetic()
        || c.is_ascii_digit()
        || matches!(c, ' ' | '.' | ',' | '-' | '_' | '\'' | '?' | '!')
}

/// Strict ASCII-only free-text gate: allowed charset only, every word < 20 chars, every `.`/`_`/`-`
/// sub-part checked for known secret prefixes, no PEM, no Bearer/Basic.
fn format_free_text_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if contains_pem(trimmed) {
        return "[hidden]".to_owned();
    }
    if !trimmed.chars().all(is_allowed_free_text_char) {
        return "[hidden]".to_owned();
    }
    if belt_and_braces_scrub(trimmed) != trimmed {
        return "[hidden]".to_owned();
    }
    for word in trimmed.split(' ') {
        if word.is_empty() {
            continue;
        }
        if word.len() >= 20 {
            return "[hidden]".to_owned();
        }
        let bare = word.trim_matches(|c: char| matches!(c, '.' | ',' | '\'' | '?' | '!'));
        if has_prefix_at_any_subpart(bare) {
            return "[hidden]".to_owned();
        }
    }
    trimmed.to_owned()
}

fn json_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"[hidden]\"".to_owned())
}

/// Recognizes our canonical collapsed hidden-fields marker `"[N hidden fields]"` (with value `"[hidden]"`)
/// so re-running `redact_tool_entry` is a fixed point (`f(f(x)) == f(x)`).
fn parse_hidden_fields_marker(k: &str, v: &Value) -> Option<usize> {
    if v.as_str() != Some("[hidden]") {
        return None;
    }
    let mid = k.strip_prefix('[').and_then(|s| {
        s.strip_suffix(" hidden fields]")
            .or_else(|| s.strip_suffix(" hidden field]"))
    })?;
    if mid.is_empty() || mid.len() > 4 || !mid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: usize = mid.parse().ok()?;
    (n > 0).then_some(n)
}

/// Strict JSON parser that rejects duplicate object keys at any depth (including Unicode-escaped
/// duplicates) and enforces a hard nesting depth cap (<= `MAX_PARSE_JSON_DEPTH`).
struct StrictJsonValue(usize);

impl<'de> serde::de::DeserializeSeed<'de> for StrictJsonValue {
    type Value = Value;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct StrictVisitor(usize);

        impl<'de> serde::de::Visitor<'de> for StrictVisitor {
            type Value = Value;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON value without duplicate object keys")
            }

            fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
                Ok(Value::Bool(v))
            }

            fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
                Ok(Value::from(v))
            }

            fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
                Ok(Value::from(v))
            }

            fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
                Ok(serde_json::Number::from_f64(v).map_or(Value::Null, Value::Number))
            }

            fn visit_str<E>(self, v: &str) -> Result<Value, E> {
                Ok(Value::String(v.to_owned()))
            }

            fn visit_string<E>(self, v: String) -> Result<Value, E> {
                Ok(Value::String(v))
            }

            fn visit_none<E>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }

            fn visit_unit<E>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                if self.0 >= MAX_PARSE_JSON_DEPTH {
                    return Err(serde::de::Error::custom("json depth limit exceeded"));
                }
                let mut vec = Vec::new();
                while let Some(elem) = seq.next_element_seed(StrictJsonValue(self.0 + 1))? {
                    vec.push(elem);
                }
                Ok(Value::Array(vec))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                if self.0 >= MAX_PARSE_JSON_DEPTH {
                    return Err(serde::de::Error::custom("json depth limit exceeded"));
                }
                let mut obj = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if obj.contains_key(&key) {
                        return Err(serde::de::Error::custom("duplicate json key"));
                    }
                    let val = map.next_value_seed(StrictJsonValue(self.0 + 1))?;
                    obj.insert(key, val);
                }
                Ok(Value::Object(obj))
            }
        }

        deserializer.deserialize_any(StrictVisitor(self.0))
    }
}

fn parse_json_no_duplicates(s: &str) -> Result<Value, ()> {
    let mut de = serde_json::Deserializer::from_str(s);
    let val =
        serde::de::DeserializeSeed::deserialize(StrictJsonValue(0), &mut de).map_err(|_| ())?;
    de.end().map_err(|_| ())?;
    Ok(val)
}

fn format_json_object(
    map: &serde_json::Map<String, Value>,
    depth: usize,
    max_chars: usize,
    diary_hit: &mut bool,
) -> String {
    if depth >= MAX_JSON_DEPTH {
        return "\"[hidden]\"".to_owned();
    }
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    let mut entries: Vec<(String, String)> = Vec::with_capacity(keys.len());
    let mut hidden_count: usize = 0;
    let mut has_ellipsis = false;

    for k in keys {
        let Some(v) = map.get(k) else {
            continue;
        };
        if k == "…" && v.as_str() == Some("…") {
            has_ellipsis = true;
            continue;
        }
        if let Some(prev_n) = parse_hidden_fields_marker(k, v) {
            hidden_count = hidden_count.saturating_add(prev_n).min(9999);
            continue;
        }
        let k_low = k.to_ascii_lowercase();
        if !k.is_ascii() || !is_safe_display_key(&k_low) {
            hidden_count = hidden_count.saturating_add(1).min(9999);
            continue;
        }
        let val_json = match v {
            Value::Object(sub) => {
                if depth + 1 >= MAX_JSON_DEPTH {
                    "\"[hidden]\"".to_owned()
                } else {
                    format_json_object(
                        sub,
                        depth + 1,
                        max_chars.saturating_sub(16).max(32),
                        diary_hit,
                    )
                }
            }
            Value::String(s) => {
                let display = if is_url_key(&k_low) {
                    sanitize_url_display(s, diary_hit)
                } else if is_path_key(&k_low) {
                    sanitize_path_display(s)
                } else {
                    format_free_text_display(s)
                };
                json_quote(&display)
            }
            Value::Number(n) => {
                if is_numeric_key(&k_low) {
                    n.to_string()
                } else {
                    "\"[hidden]\"".to_owned()
                }
            }
            Value::Bool(b) => b.to_string(),
            Value::Null => "null".to_owned(),
            Value::Array(arr) => {
                if depth + 1 >= MAX_JSON_DEPTH {
                    "\"[hidden]\"".to_owned()
                } else {
                    format_json_array(
                        arr,
                        depth + 1,
                        &k_low,
                        max_chars.saturating_sub(16).max(32),
                        diary_hit,
                    )
                }
            }
        };
        entries.push((k.clone(), val_json));
    }

    if hidden_count > 0 {
        entries.push((
            format!("[{hidden_count} hidden fields]"),
            "\"[hidden]\"".to_owned(),
        ));
    }
    if has_ellipsis {
        entries.push(("…".to_owned(), "\"…\"".to_owned()));
    }

    // Sort deterministically (with "…" always last) so f(f(x)) == f(x).
    entries.sort_by(|a, b| match (a.0 == "…", b.0 == "…") {
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        _ => a.0.cmp(&b.0),
    });

    let ellipsis_pair = "\"…\":\"…\"";
    let ellipsis_len = ellipsis_pair.chars().count();
    let mut body = String::new();
    let mut body_len = 0usize;
    let mut truncated = false;

    for (idx, (ek, ev)) in entries.iter().enumerate() {
        let pair = format!("{}:{ev}", json_quote(ek));
        let pair_len = pair.chars().count();
        let sep_len = if body_len == 0 { 0 } else { 1 };
        let has_more = idx + 1 < entries.len();
        let reserve = if has_more { 1 + ellipsis_len } else { 0 };
        if 2 + body_len + sep_len + pair_len + reserve <= max_chars {
            if body_len > 0 {
                body.push(',');
                body_len += 1;
            }
            body.push_str(&pair);
            body_len += pair_len;
        } else {
            truncated = true;
            break;
        }
    }

    if truncated {
        if body_len == 0 {
            format!("{{{ellipsis_pair}}}")
        } else {
            format!("{{{body},{ellipsis_pair}}}")
        }
    } else {
        format!("{{{body}}}")
    }
}

fn format_json_array(
    arr: &[Value],
    depth: usize,
    key_lower: &str,
    max_chars: usize,
    diary_hit: &mut bool,
) -> String {
    if depth >= MAX_JSON_DEPTH {
        return "\"[hidden]\"".to_owned();
    }
    let mut items: Vec<String> = Vec::new();
    for item in arr.iter().take(MAX_ARRAY_ITEMS) {
        let s = match item {
            Value::String(st) if st == "…" => "\"…\"".to_owned(),
            Value::Null => "null".to_owned(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => {
                if is_numeric_key(key_lower) {
                    n.to_string()
                } else {
                    "\"[hidden]\"".to_owned()
                }
            }
            Value::String(st) => {
                let display = if is_url_key(key_lower) {
                    sanitize_url_display(st, diary_hit)
                } else if is_path_key(key_lower) {
                    sanitize_path_display(st)
                } else {
                    format_free_text_display(st)
                };
                json_quote(&display)
            }
            Value::Array(sub) => {
                if depth + 1 >= MAX_JSON_DEPTH {
                    "\"[hidden]\"".to_owned()
                } else {
                    format_json_array(
                        sub,
                        depth + 1,
                        key_lower,
                        max_chars.saturating_sub(8).max(24),
                        diary_hit,
                    )
                }
            }
            Value::Object(sub) => {
                if depth + 1 >= MAX_JSON_DEPTH {
                    "\"[hidden]\"".to_owned()
                } else {
                    format_json_object(
                        sub,
                        depth + 1,
                        max_chars.saturating_sub(8).max(24),
                        diary_hit,
                    )
                }
            }
        };
        items.push(s);
    }
    let has_overflow = arr.len() > MAX_ARRAY_ITEMS;
    let ell = "\"…\"";
    let ell_len = ell.chars().count();
    let mut body = String::new();
    let mut body_len = 0usize;
    let mut truncated = has_overflow;
    for (idx, it) in items.iter().enumerate() {
        let it_len = it.chars().count();
        let sep_len = if body_len == 0 { 0 } else { 1 };
        let more = has_overflow || idx + 1 < items.len();
        let reserve = if more { 1 + ell_len } else { 0 };
        if 2 + body_len + sep_len + it_len + reserve <= max_chars {
            if body_len > 0 {
                body.push(',');
                body_len += 1;
            }
            body.push_str(it);
            body_len += it_len;
        } else {
            truncated = true;
            break;
        }
    }
    if truncated {
        if body_len == 0 {
            format!("[{ell}]")
        } else {
            format!("[{body},{ell}]")
        }
    } else {
        format!("[{body}]")
    }
}

fn allowlisted_tool_summary(tool: Option<&str>, raw: &str) -> Option<String> {
    if tool == Some("runs.finished") {
        if let Some(prefix) = raw.strip_suffix(" runs") {
            if !prefix.is_empty() && prefix.len() <= 6 && prefix.bytes().all(|b| b.is_ascii_digit())
            {
                return Some(raw.to_owned());
            }
        }
    }
    if let Some(mid) = raw
        .strip_prefix("argument hidden (")
        .and_then(|s| s.strip_suffix(" chars)"))
    {
        if !mid.is_empty() && mid.bytes().all(|b| b.is_ascii_digit()) {
            return Some(raw.to_owned());
        }
    }
    None
}

/// Single-source-of-truth idempotent allowlist redaction for a tool event (`(tool, arg, diary_hidden)`).
/// Rejects duplicate keys and non-object top-level JSON, collapses non-allowlisted key names into
/// `"[N hidden fields]"`, enforces ASCII-only free text and per-segment path/URL filtering, re-checks
/// the final emitted string for Diary hits, and guarantees `f(f(x)) == f(x)`.
fn sanitize_tool_name(tool: Option<&str>) -> Option<String> {
    let t = tool?;
    let ok_shape = !t.is_empty()
        && t.len() <= 64
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        && !has_prefix_at_any_subpart(t);
    if ok_shape {
        Some(t.to_owned())
    } else {
        Some("tool".to_owned())
    }
}

pub(crate) fn redact_tool_entry(
    tool: Option<&str>,
    arg: Option<&str>,
) -> (Option<String>, Option<String>, bool) {
    if touches_diary(tool, arg) {
        return (
            Some(DIARY_PLACEHOLDER.to_owned()),
            Some(DIARY_PLACEHOLDER.to_owned()),
            true,
        );
    }
    if tool.is_some_and(|t| t.len() > REDACT_SCAN_MAX_BYTES) {
        let hidden_arg = arg.and_then(|a| {
            (!a.is_empty()).then(|| format!("argument hidden ({} chars)", a.chars().count()))
        });
        return (Some("tool".to_owned()), hidden_arg, false);
    }
    let display_tool = sanitize_tool_name(tool);
    let Some(raw) = arg else {
        return (display_tool, None, false);
    };
    if raw.is_empty() {
        return (display_tool, None, false);
    }
    if raw.len() > REDACT_SCAN_MAX_BYTES {
        return (
            display_tool,
            Some(format!("argument hidden ({} chars)", raw.chars().count())),
            false,
        );
    }
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        if let Ok(val) = parse_json_no_duplicates(trimmed) {
            if let Value::Object(ref map) = val {
                if json_contains_diary(&val) {
                    return (
                        Some(DIARY_PLACEHOLDER.to_owned()),
                        Some(DIARY_PLACEHOLDER.to_owned()),
                        true,
                    );
                }
                let mut diary_hit = false;
                let formatted = format_json_object(map, 0, MAX_DISPLAY_CHARS, &mut diary_hit);
                if diary_hit || touches_diary_text(&formatted) {
                    return (
                        Some(DIARY_PLACEHOLDER.to_owned()),
                        Some(DIARY_PLACEHOLDER.to_owned()),
                        true,
                    );
                }
                return (display_tool, Some(formatted), false);
            }
        }
    }
    if let Some(summary) = allowlisted_tool_summary(tool, raw) {
        return (display_tool, Some(summary), false);
    }
    (
        display_tool,
        Some(format!("argument hidden ({} chars)", raw.chars().count())),
        false,
    )
}

fn events_allow_steering(events: &[server_agents::Event]) -> bool {
    let last_model = events
        .iter()
        .rev()
        .find(|e| e.tool.as_deref() == Some("model.complete"));
    match last_model {
        None => true,
        Some(e) => e.event == "tool.completed" && e.arg.as_deref() == Some("yielded"),
    }
}

fn allowlisted_step_label(step: Option<&str>) -> Option<&'static str> {
    match step? {
        "budgets" => Some("budgets"),
        "wait" => Some("wait"),
        "facts" => Some("facts"),
        "write" => Some("write"),
        "post" => Some("post"),
        _ => None,
    }
}

fn allowlisted_step_finish_reason(step: &str, arg: Option<&str>, ok: bool) -> Option<&'static str> {
    let raw = arg?;
    if touches_diary_text(raw) {
        return None;
    }
    if !ok {
        return match raw {
            "busy" => Some("busy"),
            "no-model" => Some("no-model"),
            "cap" => Some("cap"),
            "time" => Some("time"),
            "engine" => Some("engine"),
            "store" => Some("store"),
            "spec" => Some("spec"),
            "model-changed" => Some("model-changed"),
            "load-failed" => Some("load-failed"),
            "diary_denied" => Some("diary_denied"),
            "task_tools_disabled" => Some("task_tools_disabled"),
            _ => None,
        };
    }
    // Never expose model ids (wait step arg carries the model name).
    if step == "wait" {
        return None;
    }
    match raw {
        "task" => Some("task"),
        "model" => Some("model"),
        "facts" => Some("facts"),
        "suppressed" => Some("suppressed"),
        _ => None,
    }
}

/// Structured, privacy-safe step lifecycle events for `GET /api/agents/runs/<runId>`
/// (noevia#3720). Projects `step.started`, `step.yielded`, `step.resumed`, and `step.finished`
/// (normalizing `step.completed` / `step.failed`) with timestamps, allowlisted labels/reasons,
/// and durations only — never model text, model ids, prompts, or Diary content.
pub(crate) fn step_events(events: &[server_agents::Event]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut last_started_at: std::collections::HashMap<&'static str, i64> =
        std::collections::HashMap::new();
    let mut open_yields: std::collections::HashMap<
        &'static str,
        std::collections::VecDeque<(usize, i64)>,
    > = std::collections::HashMap::new();

    for e in events {
        let Some(step) = allowlisted_step_label(e.step.as_deref()) else {
            continue;
        };
        match e.event.as_str() {
            "step.started" => {
                last_started_at.insert(step, e.at);
                out.push(json!({
                    "seq": e.seq,
                    "event": "step.started",
                    "step": step,
                    "at": e.at,
                    "reason": Value::Null,
                    "durationMs": Value::Null,
                    "ok": Value::Null,
                }));
            }
            "step.yielded" => {
                let (parsed_reason, parsed_duration) =
                    server_agents::parse_step_wait_arg(e.arg.as_deref());
                let reason = parsed_reason.unwrap_or(server_agents::YIELD_REASON_USER_WAITING);
                let idx = out.len();
                open_yields.entry(step).or_default().push_back((idx, e.at));
                out.push(json!({
                    "seq": e.seq,
                    "event": "step.yielded",
                    "step": step,
                    "at": e.at,
                    "reason": reason,
                    "durationMs": parsed_duration,
                    "ok": Value::Null,
                }));
            }
            "step.resumed" => {
                let (parsed_reason, parsed_duration) =
                    server_agents::parse_step_wait_arg(e.arg.as_deref());
                let reason = parsed_reason.unwrap_or(server_agents::YIELD_REASON_USER_WAITING);
                let paired = open_yields.get_mut(step).and_then(|q| q.pop_front());
                let duration_ms = parsed_duration.or_else(|| {
                    paired.and_then(|(_, y_at)| u64::try_from(e.at.saturating_sub(y_at)).ok())
                });
                if let (Some((y_idx, _)), Some(dur)) = (paired, duration_ms) {
                    if let Some(obj) = out.get_mut(y_idx).and_then(Value::as_object_mut) {
                        if obj.get("durationMs").is_some_and(Value::is_null) {
                            obj.insert("durationMs".into(), json!(dur));
                        }
                    }
                }
                out.push(json!({
                    "seq": e.seq,
                    "event": "step.resumed",
                    "step": step,
                    "at": e.at,
                    "reason": reason,
                    "durationMs": duration_ms,
                    "ok": Value::Null,
                }));
            }
            "step.completed" | "step.finished" | "step.failed" => {
                let ok = if e.event == "step.failed" {
                    false
                } else {
                    e.ok.unwrap_or(true)
                };
                let duration_ms = last_started_at
                    .remove(step)
                    .and_then(|start| u64::try_from(e.at.saturating_sub(start)).ok());
                let reason = allowlisted_step_finish_reason(step, e.arg.as_deref(), ok);
                out.push(json!({
                    "seq": e.seq,
                    "event": "step.finished",
                    "step": step,
                    "at": e.at,
                    "reason": reason,
                    "durationMs": duration_ms,
                    "ok": ok,
                }));
            }
            _ => {}
        }
    }
    out
}

/// v2 TOOL_LOG: one entry per call, `ok` null while it runs. Pairs completed to started by raw
/// tool name in a parallel vec; if either event touches the Diary, both are hidden and closed.
pub(crate) fn tools(events: &[server_agents::Event]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut raw_tools: Vec<Option<String>> = Vec::new();
    for e in events {
        let (display_tool, safe_arg, is_diary) =
            redact_tool_entry(e.tool.as_deref(), e.arg.as_deref());
        let display_tool_ref = display_tool.as_deref();
        match e.event.as_str() {
            "tool.started" => {
                let mut obj = json!({
                    "at": e.at,
                    "tool": display_tool_ref,
                    "arg": safe_arg,
                    "ok": null,
                });
                if is_diary {
                    if let Some(m) = obj.as_object_mut() {
                        m.insert("diaryHidden".into(), json!(true));
                    }
                }
                out.push(obj);
                raw_tools.push(e.tool.clone());
            }
            "tool.completed" => {
                let match_idx = out.iter().enumerate().rev().find_map(|(idx, t)| {
                    let is_open = t.get("ok").is_some_and(Value::is_null);
                    let raw_match =
                        raw_tools.get(idx).and_then(Option::as_deref) == e.tool.as_deref();
                    (is_open && raw_match).then_some(idx)
                });
                if let Some(t) = match_idx
                    .and_then(|idx| out.get_mut(idx))
                    .and_then(Value::as_object_mut)
                {
                    let already_diary = t
                        .get("diaryHidden")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    t.insert("ok".into(), json!(e.ok));
                    if is_diary || already_diary {
                        t.insert("tool".into(), json!(DIARY_PLACEHOLDER));
                        t.insert("arg".into(), json!(DIARY_PLACEHOLDER));
                        t.insert("diaryHidden".into(), json!(true));
                    } else if let Some(arg) = safe_arg {
                        t.insert("arg".into(), json!(arg));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn list_attachments_meta(svc: &Service, run_id: &str) -> Vec<Value> {
    let dir = svc.attachments_dir(run_id);
    let mut items: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            if let Ok(meta) = std::fs::symlink_metadata(entry.path()) {
                if meta.file_type().is_file() {
                    if let Some(name) = entry.file_name().to_str() {
                        items.push(json!({"name": name, "bytes": meta.len()}));
                    }
                }
            }
        }
    }
    items
}

fn steer_json(s: &server_agents::ChannelSteer) -> Value {
    json!({
        "id": s.id,
        "channel": s.channel,
        "runId": s.run_id,
        "instruction": s.instruction,
        "createdAt": s.created_at,
        "appliedAt": s.applied_at,
    })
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
        let steers = s
            .store
            .list_channel_steers(&user, &run.channel, Some(&rid))?;
        Ok(Some((run, events, steers)))
    })
    .await?;
    let Some((run, events, steers)) = found else {
        return Err(Box::new(not_found()));
    };
    let s_io = Arc::clone(&svc);
    let rid_io = id.clone();
    let (spec, run_outputs, attachments) = tokio::task::spawn_blocking(move || {
        let spec = s_io.load_task_spec(&rid_io);
        let run_outputs = s_io.list_run_outputs(&rid_io);
        let attachments = list_attachments_meta(&s_io, &rid_io);
        (spec, run_outputs, attachments)
    })
    .await
    .map_err(|_| Box::new(unavailable()))?;

    let steerable = run.kind == "task"
        && (run.state == "queued" || (run.state == "running" && events_allow_steering(&events)));
    let mut v = run.detail_json(now);
    if let Some(o) = v.as_object_mut() {
        o.insert("steps".into(), json!(steps(&run, &events)));
        o.insert("stepEvents".into(), json!(step_events(&events)));
        o.insert("tools".into(), json!(tools(&events)));
        o.insert("steerable".into(), json!(steerable));
        o.insert(
            "steers".into(),
            json!(steers.iter().map(steer_json).collect::<Vec<_>>()),
        );
        o.insert("outputs".into(), json!(run_outputs));
        o.insert("attachments".into(), json!(attachments));
        if let Some(spec) = spec {
            o.insert(
                "task".into(),
                serde_json::to_value(&spec).unwrap_or(Value::Null),
            );
        }
    }
    Ok(ok(v))
}

async fn run_outputs_list(svc: Arc<Service>, user: String, id: String) -> Answer {
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    let s = Arc::clone(&svc);
    let rid = id.clone();
    let owned = blocking(move || s.store.run(&user, &rid)).await?;
    if owned.is_none() {
        return Err(Box::new(not_found()));
    }
    let s_io = Arc::clone(&svc);
    let rid_io = id;
    let items = tokio::task::spawn_blocking(move || s_io.list_run_outputs(&rid_io))
        .await
        .map_err(|_| Box::new(unavailable()))?;
    Ok(ok(json!({ "outputs": items })))
}

async fn run_output_download(svc: Arc<Service>, user: String, id: String, name: String) -> Answer {
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    // Check run ownership FIRST so cross-user probes always get 404 regardless of filename.
    let s = Arc::clone(&svc);
    let rid = id.clone();
    let owned = blocking(move || s.store.run(&user, &rid)).await?;
    if owned.is_none() {
        return Err(Box::new(not_found()));
    }
    if !crate::agents_runner::is_allowed_output_name(&name) {
        return Err(Box::new(bad(
            "Output filename is not allowed.",
            "bad_output_name",
        )));
    }
    let s_io = Arc::clone(&svc);
    let rid_io = id;
    let name_io = name;
    let loaded = tokio::task::spawn_blocking(move || s_io.read_run_output(&rid_io, &name_io))
        .await
        .map_err(|_| Box::new(unavailable()))?;
    let Some((meta, bytes)) = loaded else {
        return Err(Box::new(not_found()));
    };
    let safe_mime = crate::agents_runner::output_mime_type(&meta.name)
        .ok_or_else(|| Box::new(bad("Output filename is not allowed.", "bad_output_name")))?;
    let content_type = format!("{safe_mime}; charset=utf-8");
    let disposition = format!("attachment; filename=\"{}\"", meta.name);
    let resp = Response::builder()
        .status(StatusCode::OK)
        .header(axum::http::header::CONTENT_TYPE, content_type)
        .header(axum::http::header::CONTENT_DISPOSITION, disposition)
        .header(axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            axum::http::header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox",
        )
        .header(axum::http::header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .map_err(|_| Box::new(unavailable()))?;
    Ok(resp)
}

pub(crate) async fn run_steer(svc: Arc<Service>, user: String, id: String, body: Body) -> Answer {
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    // Check run ownership FIRST before body validation or load_task_spec so non-owners get 404 even on empty/invalid body.
    let s_own = Arc::clone(&svc);
    let u_own = user.clone();
    let rid_own = id.clone();
    let Some(run_row) = blocking(move || s_own.store.run(&u_own, &rid_own)).await? else {
        return Err(Box::new(not_found()));
    };

    let o = object(body).await?;
    let text = o
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if text.is_empty() || text.chars().count() > crate::agents_runner::MAX_STEER_CHARS {
        return Err(Box::new(bad(
            "Steer text must be between 1 and 2048 characters.",
            "bad_text",
        )));
    }
    if run_row.kind != "task" {
        return Ok(ok(json!({
            "steerable": false,
            "reason": "not_steerable",
        })));
    }
    let text_owned = text.to_owned();
    let now = identity::now_ms();
    let spec = tokio::task::spawn_blocking({
        let s_io = Arc::clone(&svc);
        let rid_io = id.clone();
        move || s_io.load_task_spec(&rid_io)
    })
    .await
    .map_err(|_| Box::new(unavailable()))?;

    enum SteerRouteResult {
        RunNotFound,
        ChannelNotFound,
        NotSteerable(&'static str),
        Queued(server_agents::ChannelSteer),
    }

    let s = Arc::clone(&svc);
    let u_q = user.clone();
    let rid = id.clone();
    let outcome = blocking(move || {
        // Re-check ownership in the steer transaction path.
        let Some(run_row) = s.store.run(&u_q, &rid)? else {
            return Ok(SteerRouteResult::RunNotFound);
        };
        // Resolve the real channel and real worker_lane strictly on the server side.
        let channel = spec
            .as_ref()
            .and_then(|sp| sp.channel.as_deref())
            .filter(|c| !c.is_empty())
            .unwrap_or(if run_row.channel.is_empty() {
                "tasks"
            } else {
                run_row.channel.as_str()
            })
            .to_owned();
        let worker_lane = if channel == "tasks" {
            "lane_tasks".to_owned()
        } else {
            let Some(ch) = s.store.channel_by_name(&u_q, &channel)? else {
                return Ok(SteerRouteResult::ChannelNotFound);
            };
            if let Some(expected_id) = spec
                .as_ref()
                .and_then(|sp| sp.channel_context.as_ref())
                .map(|ctx| ctx.channel_id.as_str())
            {
                if ch.id != expected_id {
                    return Ok(SteerRouteResult::ChannelNotFound);
                }
            }
            ch.worker_lane
        };
        match s.store.queue_channel_steer_if_steerable(
            &u_q,
            &channel,
            &worker_lane,
            &rid,
            &text_owned,
            now,
        )? {
            server_agents::SteerQueueOutcome::Queued(st) => {
                let _ = s.store.audit(
                    &u_q,
                    now,
                    &server_agents::Audit {
                        run_id: Some(&rid),
                        actor: &u_q,
                        action: "channel.steer",
                        target: Some(&worker_lane),
                        outcome: "queued",
                        detail_code: None,
                    },
                );
                Ok(SteerRouteResult::Queued(st))
            }
            server_agents::SteerQueueOutcome::PastSteerablePoint => {
                let _ = s.store.audit(
                    &u_q,
                    now,
                    &server_agents::Audit {
                        run_id: Some(&rid),
                        actor: &u_q,
                        action: "channel.steer",
                        target: Some(&worker_lane),
                        outcome: "past_steerable_point",
                        detail_code: None,
                    },
                );
                Ok(SteerRouteResult::NotSteerable("past_steerable_point"))
            }
            server_agents::SteerQueueOutcome::NotActive => {
                Ok(SteerRouteResult::NotSteerable("not_active"))
            }
        }
    })
    .await?;

    match outcome {
        SteerRouteResult::RunNotFound => Err(Box::new(not_found())),
        SteerRouteResult::ChannelNotFound => Err(Box::new(reply::json(
            StatusCode::NOT_FOUND,
            &json!({"error": "That channel no longer exists.", "code": "channel_not_found"}),
            true,
        ))),
        SteerRouteResult::NotSteerable(reason) => Ok(ok(json!({
            "steerable": false,
            "reason": reason,
        }))),
        SteerRouteResult::Queued(st) => Ok(ok(json!({
            "steerable": true,
            "steer": steer_json(&st),
        }))),
    }
}

/// Enforces the admin-configured member thinking cap on agent tasks (#4202 MED-2).
/// Maps agent `"medium"` <-> canonical `"default"`; missing/corrupt max row defaults to `"high"`
/// (uncapped) by design for older databases. Admins are uncapped.
pub(crate) fn cap_agent_effort(role: Role, effort: String, max_effort: &str) -> String {
    if role == Role::Admin {
        return effort;
    }
    let mapped = match effort.as_str() {
        "low" => "low",
        "medium" => "default",
        _ => "high",
    };
    match server_reasoning_settings::cap_effort(mapped, max_effort) {
        "low" => "low".to_owned(),
        "default" => "medium".to_owned(),
        _ => "high".to_owned(),
    }
}

async fn create(
    svc: Arc<Service>,
    user: String,
    body: Body,
    trigger: &'static str,
    role: Role,
    max_effort: &str,
) -> Answer {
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
            blocking(move || s.create_triggered(&u, "Daily brief", trigger)).await?
        }
        Some("task") => {
            for k in o.keys() {
                if !matches!(
                    k.as_str(),
                    "kind"
                        | "prompt"
                        | "harness"
                        | "effort"
                        | "approval"
                        | "clientSentAt"
                        | "clientTimeZone"
                        | "channel"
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
            let effort = cap_agent_effort(role, effort, max_effort);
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
            let (channel_name, channel_context) = match o.get("channel") {
                None | Some(Value::Null) => (None, None),
                Some(Value::String(raw_ch)) => {
                    let norm = raw_ch.trim().to_ascii_lowercase();
                    if !is_valid_channel_slug(&norm) {
                        return Err(Box::new(bad("Invalid channel name.", "bad_channel")));
                    }
                    let s_ch = Arc::clone(&svc);
                    let u_ch = user.clone();
                    let lookup = norm.clone();
                    let found =
                        blocking(move || s_ch.store.channel_by_name(&u_ch, &lookup)).await?;
                    let Some(ch) = found else {
                        return Err(Box::new(reply::json(
                            StatusCode::NOT_FOUND,
                            &json!({"error": "Channel not found.", "code": "channel_not_found"}),
                            true,
                        )));
                    };
                    (
                        Some(ch.name),
                        Some(crate::agents_runner::ChannelContext {
                            channel_id: ch.id,
                            project_id: ch.project_id,
                            memory_namespace: ch.memory_namespace,
                            worker_lane: ch.worker_lane,
                            persona_prompt: ch.persona_prompt,
                        }),
                    )
                }
                _ => return Err(Box::new(bad("Invalid channel name.", "bad_channel"))),
            };
            let spec = TaskSpec {
                reply_scope: None,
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
                channel: channel_name,
                channel_context,
            };
            let s = Arc::clone(&svc);
            let u = user.clone();
            blocking(move || s.create_task_triggered(&u, &title, spec, trigger)).await?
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

pub(crate) fn refusal_text(r: server_agents::Refusal) -> &'static str {
    match r {
        server_agents::Refusal::Paused => "Agents are paused.",
        server_agents::Refusal::Busy => "Another agent run is in progress.",
        server_agents::Refusal::Cap => "The agents' token budget for today is used up.",
        server_agents::Refusal::NotAllowed => "not found",
        server_agents::Refusal::ChannelGone => "That channel no longer exists.",
        server_agents::Refusal::TaskToolsDisabled => {
            "Task tools are disabled by the administrator."
        }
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

/// `POST /api/agents/approvals/{id}` (`{"choice":"approve"|"reject"}`, noevia#4238): answers one
/// pending single-use tool approval owned by the signed-in account. Disabled/deleted accounts
/// and non-owners receive 404.
async fn decide_approval(
    app: &Arc<App>,
    svc: Arc<Service>,
    user: String,
    id: String,
    body: Body,
) -> Answer {
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    let o = object(body).await?;
    if o.keys().any(|k| k != "choice") {
        return Err(Box::new(bad("Only choice is accepted.", "bad_body")));
    }
    let approve = match o.get("choice").and_then(Value::as_str) {
        Some("approve") => true,
        Some("reject") => false,
        _ => {
            return Err(Box::new(bad(
                "choice must be approve or reject",
                "bad_body",
            )));
        }
    };
    let app_c = Arc::clone(app);
    let u_c = user.clone();
    let active = tokio::task::spawn_blocking(move || {
        let Ok(writer) = app_c.writes.writer() else {
            return false;
        };
        writer
            .read(|r| {
                r.row(
                    "SELECT id FROM users WHERE id=?1 AND (disabled_at IS NULL OR disabled_at=0)",
                    [&u_c],
                    |row| row.get::<_, String>(0),
                )
            })
            .ok()
            .flatten()
            .is_some()
    })
    .await
    .unwrap_or(false);
    if !active {
        return Err(Box::new(not_found()));
    }
    match blocking(move || Ok(svc.decide_approval(&user, &id, approve))).await? {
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

fn settings_json(s: &Settings, used: i64, include_attention: bool) -> Value {
    let mut obj = json!({
        "paused": s.paused,
        "fullAuto": s.full_auto,
        "dailyTokenCap": s.daily_token_cap,
        "usedToday": used,
        "runTokenCap": server_agents::RUN_TOKEN_CAP,
        "maxRunSecs": s.max_run_secs,
        "quietStartHour": s.quiet_start_hour,
        "quietEndHour": s.quiet_end_hour,
    });
    if include_attention {
        if let Some(m) = obj.as_object_mut() {
            m.insert("maxProactivePerDay".into(), json!(s.max_proactive_per_day));
            m.insert("minProactiveGapSecs".into(), json!(s.min_proactive_gap_secs));
            m.insert("quietStartMin".into(), json!(s.quiet_start_min));
            m.insert("quietEndMin".into(), json!(s.quiet_end_min));
            m.insert("waitingFadeHours".into(), json!(s.waiting_fade_hours));
            m.insert("maxPromises".into(), json!(s.max_promises));
        }
    }
    obj
}

async fn settings_get(svc: Arc<Service>, user: String) -> Answer {
    let now = identity::now_ms();
    let include_attention = svc.attention_waiting_room_v1();
    let (s, used) = blocking(move || {
        Ok((
            svc.store.settings(&user)?,
            svc.store
                .tokens_since(Some(&user), server_agents::day_start(now))?,
        ))
    })
    .await?;
    Ok(ok(settings_json(&s, used, include_attention)))
}

async fn settings_put(svc: Arc<Service>, user: String, body: Body) -> Answer {
    let o = object(body).await?;
    if o.keys().any(|k| {
        !matches!(
            k.as_str(),
            "paused"
                | "fullAuto"
                | "dailyTokenCap"
                | "confirm"
                | "quietStartHour"
                | "quietEndHour"
                | "maxProactivePerDay"
                | "minProactiveGapSecs"
                | "quietStartMin"
                | "quietEndMin"
                | "waitingFadeHours"
                | "maxPromises"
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
    let quiet_start = match o.get("quietStartHour") {
        None => None,
        Some(v) => match v.as_u64().and_then(|n| u8::try_from(n).ok()).filter(|&h| h < 24) {
            Some(h) => Some(h),
            None => {
                return Err(Box::new(bad(
                    "quietStartHour must be an integer 0..=23",
                    "bad_body",
                )));
            }
        },
    };
    let quiet_end = match o.get("quietEndHour") {
        None => None,
        Some(v) => match v.as_u64().and_then(|n| u8::try_from(n).ok()).filter(|&h| h < 24) {
            Some(h) => Some(h),
            None => {
                return Err(Box::new(bad(
                    "quietEndHour must be an integer 0..=23",
                    "bad_body",
                )));
            }
        },
    };
    let max_proactive = match o.get("maxProactivePerDay") {
        None => None,
        Some(v) => match v
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .filter(|&n| (1..=24).contains(&n))
        {
            Some(n) => Some(n),
            None => {
                return Err(Box::new(bad(
                    "maxProactivePerDay must be an integer 1..=24",
                    "bad_body",
                )));
            }
        },
    };
    let min_gap_secs = match o.get("minProactiveGapSecs") {
        None => None,
        Some(v) => match v.as_i64().filter(|n| (60..=86_400).contains(n)) {
            Some(n) => Some(n),
            None => {
                return Err(Box::new(bad(
                    "minProactiveGapSecs must be an integer 60..=86400",
                    "bad_body",
                )));
            }
        },
    };
    let quiet_start_min = match o.get("quietStartMin") {
        None => None,
        Some(v) => match v
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|&n| n < 1_440)
        {
            Some(n) => Some(n),
            None => {
                return Err(Box::new(bad(
                    "quietStartMin must be an integer 0..=1439",
                    "bad_body",
                )));
            }
        },
    };
    let quiet_end_min = match o.get("quietEndMin") {
        None => None,
        Some(v) => match v
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|&n| n < 1_440)
        {
            Some(n) => Some(n),
            None => {
                return Err(Box::new(bad(
                    "quietEndMin must be an integer 0..=1439",
                    "bad_body",
                )));
            }
        },
    };
    let waiting_fade_hours = match o.get("waitingFadeHours") {
        None => None,
        Some(v) => match v
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|&n| (1..=720).contains(&n))
        {
            Some(n) => Some(n),
            None => {
                return Err(Box::new(bad(
                    "waitingFadeHours must be an integer 1..=720",
                    "bad_body",
                )));
            }
        },
    };
    let max_promises = match o.get("maxPromises") {
        None => None,
        Some(v) => match v
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .filter(|&n| (1..=10).contains(&n))
        {
            Some(n) => Some(n),
            None => {
                return Err(Box::new(bad(
                    "maxPromises must be an integer 1..=10",
                    "bad_body",
                )));
            }
        },
    };
    let now = identity::now_ms();
    let include_attention = svc.attention_waiting_room_v1();
    let (s, used) = blocking(move || {
        let mut s = svc.store.settings(&user)?;
        if let Some(p) = paused {
            s.paused = p;
        }
        if let Some(c) = cap {
            s.daily_token_cap = c;
        }
        let allow_quiet = svc.decide_speak_v1();
        if allow_quiet {
            if let Some(qs) = quiet_start {
                s.quiet_start_hour = qs;
            }
            if let Some(qe) = quiet_end {
                s.quiet_end_hour = qe;
            }
        }
        let allow_attention = svc.attention_waiting_room_v1();
        if allow_attention {
            if let Some(n) = max_proactive {
                s.max_proactive_per_day = n;
            }
            if let Some(n) = min_gap_secs {
                s.min_proactive_gap_secs = n;
            }
            if let Some(n) = quiet_start_min {
                s.quiet_start_min = n;
            }
            if let Some(n) = quiet_end_min {
                s.quiet_end_min = n;
            }
            if let Some(n) = waiting_fade_hours {
                s.waiting_fade_hours = n;
            }
            if let Some(n) = max_promises {
                s.max_promises = n;
            }
        }
        svc.store
            .put_settings_with_flags(&user, &s, allow_quiet, allow_attention)?;
        svc.bump_decide_gen();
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
    Ok(ok(settings_json(&s, used, include_attention)))
}

async fn memory_identity_get(svc: Arc<Service>, user: String) -> Answer {
    if !svc.memory_identity_v1() {
        return Err(Box::new(not_found()));
    }
    let view = tokio::task::spawn_blocking(move || {
        crate::agents_memory::build_memory_api_view(&svc, &user)
    })
    .await
    .map_err(|_| Box::new(unavailable()))?
    .map_err(|e| match e {
        crate::agents_memory::MemoryPipelineError::FlagDisabled => Box::new(not_found()),
        _ => Box::new(unavailable()),
    })?;
    Ok(ok(view))
}

async fn identity_sheet_get(svc: Arc<Service>, user: String) -> Answer {
    if !svc.memory_identity_v1() {
        return Err(Box::new(not_found()));
    }
    let view = tokio::task::spawn_blocking(move || {
        crate::agents_memory::build_identity_api_view(&svc, &user)
    })
    .await
    .map_err(|_| Box::new(unavailable()))?
    .map_err(|e| match e {
        crate::agents_memory::MemoryPipelineError::FlagDisabled => Box::new(not_found()),
        _ => Box::new(unavailable()),
    })?;
    Ok(ok(view))
}

async fn identity_trait_decide(
    svc: Arc<Service>,
    user: String,
    id: String,
    approve: bool,
    trigger: &'static str,
) -> Answer {
    if !svc.memory_identity_v1() {
        return Err(Box::new(not_found()));
    }
    // HIGH-3 (M4=B): Only an interactive human owner session (`trigger == "manual"`) may approve
    // or reject learned traits; service and device tokens are refused with 403 Forbidden.
    if trigger != "manual" {
        return Err(Box::new(reply::json(
            StatusCode::FORBIDDEN,
            &json!({
                "error": "Interactive owner session required to decide trait proposals.",
                "code": "interactive_owner_required",
            }),
            true,
        )));
    }
    // LOW-1: Reject malformed/oversized trait IDs BEFORE spawning blocking SQLite work.
    if !server_agents::id_shaped(&id) {
        return Err(Box::new(not_found()));
    }
    let now = identity::now_ms();
    let res = tokio::task::spawn_blocking(move || {
        crate::agents_memory::decide_trait_proposal(&svc, &user, &id, approve, now)
    })
    .await
    .map_err(|_| Box::new(unavailable()))?;
    match res {
        Ok(row) => Ok(ok(json!({
            "ok": true,
            "id": row.id,
            "status": row.status,
            "approvedBy": row.approved_by,
        }))),
        Err(crate::agents_memory::MemoryPipelineError::FlagDisabled)
        | Err(crate::agents_memory::MemoryPipelineError::NotFound) => Err(Box::new(not_found())),
        Err(crate::agents_memory::MemoryPipelineError::AlreadyDecided(status)) => Err(Box::new(
            reply::json(
                StatusCode::CONFLICT,
                &json!({"error": "Trait proposal was already decided.", "status": status}),
                true,
            ),
        )),
        Err(crate::agents_memory::MemoryPipelineError::CapReached) => Err(Box::new(reply::json(
            StatusCode::CONFLICT,
            &json!({"error": "Learned traits cap reached.", "code": "trait_cap_reached"}),
            true,
        ))),
        Err(crate::agents_memory::MemoryPipelineError::LockedCoreTampered) => {
            Err(Box::new(reply::json(
                StatusCode::CONFLICT,
                &json!({
                    "error": "Locked core integrity alert is active; trait decisions are blocked.",
                    "code": "locked_core_tampered",
                }),
                true,
            )))
        }
        Err(crate::agents_memory::MemoryPipelineError::DiaryForbidden) => Err(Box::new(bad(
            "Trait proposal rejected by Diary policy.",
            "diary_forbidden",
        ))),
        Err(crate::agents_memory::MemoryPipelineError::GovernanceDenied(code)) => Err(Box::new(
            reply::json(
                StatusCode::CONFLICT,
                &json!({"error": "Cannot decide trait proposal under current agent policy.", "code": code}),
                true,
            ),
        )),
        Err(_) => Err(Box::new(unavailable())),
    }
}

async fn waiting_room_get(svc: Arc<Service>, user: String) -> Answer {
    if !svc.attention_waiting_room_v1() {
        return Err(Box::new(not_found()));
    }
    let now = identity::now_ms();
    let view = tokio::task::spawn_blocking(move || {
        crate::agents_attention::build_waiting_room_api_view(&svc, &user, now)
    })
    .await
    .map_err(|_| Box::new(unavailable()))?
    .map_err(|_| Box::new(unavailable()))?;
    Ok(ok(view))
}

async fn waiting_room_promote(svc: Arc<Service>, user: String, id: String) -> Answer {
    if !svc.attention_waiting_room_v1() {
        return Err(Box::new(not_found()));
    }
    let now = identity::now_ms();
    match crate::agents_attention::promote_waiting_room_item(&svc, &user, &id, now).await {
        Ok(out) => Ok(ok(json!({
            "ok": true,
            "id": out.item_id,
            "status": "promoted",
            "runId": out.run_id,
            "approvalId": out.approval_id,
            "feedItemId": out.feed_item_id,
        }))),
        Err(crate::agents_attention::WaitingActionError::FlagDisabled)
        | Err(crate::agents_attention::WaitingActionError::NotFound) => {
            Err(Box::new(not_found()))
        }
        Err(crate::agents_attention::WaitingActionError::AlreadyDecided(status)) => Err(Box::new(
            reply::json(
                StatusCode::CONFLICT,
                &json!({"error": "Waiting room item was already decided.", "status": status}),
                true,
            ),
        )),
        Err(crate::agents_attention::WaitingActionError::DiaryForbidden) => Err(Box::new(bad(
            "Waiting room item rejected by Diary policy.",
            "diary_forbidden",
        ))),
        Err(crate::agents_attention::WaitingActionError::GovernanceDenied(code)) => Err(Box::new(
            reply::json(
                StatusCode::CONFLICT,
                &json!({"error": "Cannot promote item under current agent policy.", "code": code}),
                true,
            ),
        )),
        Err(crate::agents_attention::WaitingActionError::Unavailable(_)) => {
            Err(Box::new(unavailable()))
        }
    }
}

async fn waiting_room_dismiss(svc: Arc<Service>, user: String, id: String) -> Answer {
    if !svc.attention_waiting_room_v1() {
        return Err(Box::new(not_found()));
    }
    let now = identity::now_ms();
    let res = tokio::task::spawn_blocking(move || {
        crate::agents_attention::dismiss_waiting_room_item(&svc, &user, &id, now)
    })
    .await
    .map_err(|_| Box::new(unavailable()))?;
    match res {
        Ok(row) => Ok(ok(json!({
            "ok": true,
            "id": row.id,
            "status": "dismissed",
        }))),
        Err(crate::agents_attention::WaitingActionError::FlagDisabled)
        | Err(crate::agents_attention::WaitingActionError::NotFound) => {
            Err(Box::new(not_found()))
        }
        Err(crate::agents_attention::WaitingActionError::AlreadyDecided(status)) => Err(Box::new(
            reply::json(
                StatusCode::CONFLICT,
                &json!({"error": "Waiting room item was already decided.", "status": status}),
                true,
            ),
        )),
        Err(_) => Err(Box::new(unavailable())),
    }
}

async fn waiting_room_defer(svc: Arc<Service>, user: String, id: String, body: Body) -> Answer {
    if !svc.attention_waiting_room_v1() {
        return Err(Box::new(not_found()));
    }
    let extend_hours = match object(body).await {
        Ok(o) => match o.get("extendHours") {
            None => None,
            Some(v) => match v
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|&n| (1..=720).contains(&n))
            {
                Some(h) => Some(h),
                None => {
                    return Err(Box::new(bad(
                        "extendHours must be an integer 1..=720",
                        "bad_body",
                    )));
                }
            },
        },
        Err(_) => None,
    };
    let now = identity::now_ms();
    let res = tokio::task::spawn_blocking(move || {
        crate::agents_attention::defer_waiting_room_item(&svc, &user, &id, extend_hours, now)
    })
    .await
    .map_err(|_| Box::new(unavailable()))?;
    match res {
        Ok(row) => Ok(ok(json!({
            "ok": true,
            "id": row.id,
            "status": "waiting",
            "expiresAt": row.expires_at,
        }))),
        Err(crate::agents_attention::WaitingActionError::FlagDisabled)
        | Err(crate::agents_attention::WaitingActionError::NotFound) => {
            Err(Box::new(not_found()))
        }
        Err(crate::agents_attention::WaitingActionError::AlreadyDecided(status)) => Err(Box::new(
            reply::json(
                StatusCode::CONFLICT,
                &json!({"error": "Waiting room item was already decided.", "status": status}),
                true,
            ),
        )),
        Err(_) => Err(Box::new(unavailable())),
    }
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
            "enabled"
                | "taskToolsEnabled"
                | "maxConcurrentRuns"
                | "globalTokenCapPerDay"
                | "allowedUsers"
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
    let task_tools_enabled = match o.get("taskToolsEnabled") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return bad("taskToolsEnabled must be true or false", "bad_body"),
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
            if let Some(t) = task_tools_enabled {
                a.task_tools_enabled = t;
            }
            if let Some(c) = cap {
                a.global_token_cap = c;
            }
            if let Some(u) = users {
                a.allowed_users = u;
            }
        })?;
        svc.bump_decide_gen();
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

async fn admin_stop(app: &Arc<App>, svc: Arc<Service>, admin: String) -> Response<Body> {
    let owner_loop = app.config.owner_loop.clone();
    match blocking(move || {
        // Spec §6.5 (F3): only write the sticky owner-loop off-flag when NOEVIA_OWNER_LOOP=1,
        // avoiding any side effect when default-off, and log a reason code on write failure.
        if owner_loop.enabled_switch {
            if let Err(e) = owner_loop.set_sticky_off(crate::owner_loop::REASON_OFF) {
                eprintln!("noevia-server: owner_loop.stop_off_write_failed reason=internal: {e}");
            }
        }
        svc.stop_all(&admin)
    })
    .await
    {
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
    let channel = param(&q, "channel")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let before = int(&q, "before")?;
    let n = limit(&q)?;
    let (items, states) = blocking(move || {
        let items = svc.store.feed(&user, channel.as_deref(), before, n)?;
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

/// What the scheduler remembers across a restart: the slot each user was last fired for (so a restart inside the
/// fire minute does not fire it again) and when it last looked (so a slot that came due while the server was down is
/// fired late, once, when it comes back).
/// Bounded cap on due-but-busy scheduled slots waiting to retry (#3970).
pub const MAX_PENDING_SLOTS: usize = 256;

/// One scheduled slot that came due while the agent runner was busy and awaits retry (#3970).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingSlot {
    pub user: String,
    pub id: String,
    pub due_at_ms: i64,
    pub slot: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SchedulerState {
    #[serde(default)]
    pub fired: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub last_tick_ms: Option<i64>,
    #[serde(default)]
    pub pending: Vec<PendingSlot>,
}

/// A slot missed while the server was down is still fired when it comes back within this long (a restart, not a day off).
pub const CATCH_UP_MS: i64 = 6 * 3600 * 1000;

/// Small backward wall-clock steps (e.g. NTP step within 5 minutes) keep a pending slot deferred instead of dropping it.
pub const MAX_BACKWARD_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

fn scheduler_state_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("agents-briefing-fired.json")
}

/// Deduplicates `pending` by `(user, id)` (preserving first-seen order) and enforces `MAX_PENDING_SLOTS`.
/// Returns `(sanitized, duplicate_ids, cap_overflow_ids)`.
pub(crate) fn sanitize_pending_on_load(
    pending: Vec<PendingSlot>,
) -> (Vec<PendingSlot>, Vec<String>, Vec<String>) {
    let mut seen = std::collections::HashSet::with_capacity(pending.len().min(MAX_PENDING_SLOTS));
    let mut out = Vec::with_capacity(pending.len().min(MAX_PENDING_SLOTS));
    let mut dup_ids = Vec::new();
    let mut overflow_ids = Vec::new();
    for p in pending {
        if !seen.insert((p.user.clone(), p.id.clone())) {
            dup_ids.push(p.id);
            continue;
        }
        if out.len() >= MAX_PENDING_SLOTS {
            overflow_ids.push(p.id);
            continue;
        }
        out.push(p);
    }
    (out, dup_ids, overflow_ids)
}

/// Loads saved scheduler state, invoking `warn` when an existing file cannot be read/parsed or has duplicate/overflow
/// pending entries. A missing file (`NotFound`) stays silent.
pub(crate) fn load_scheduler_state_with_warn(
    data_dir: &std::path::Path,
    mut warn: impl FnMut(&str),
) -> SchedulerState {
    let bytes = match std::fs::read(scheduler_state_path(data_dir)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return SchedulerState::default(),
        Err(e) => {
            warn(&format!(
                "noevia-server: agent schedules: scheduler state could not be read ({}); starting fresh",
                e.kind()
            ));
            return SchedulerState::default();
        }
    };
    let mut state: SchedulerState = match serde_json::from_slice(&bytes) {
        Ok(s) => s,
        Err(_) => {
            warn("noevia-server: agent schedules: scheduler state could not be parsed; starting fresh");
            return SchedulerState::default();
        }
    };
    let (sanitized, dup_ids, overflow_ids) = sanitize_pending_on_load(state.pending);
    for id in dup_ids.iter().take(64) {
        warn(&format!(
            "noevia-server: agent schedules: dropping duplicate pending schedule id={id} reason=duplicate_on_load"
        ));
    }
    if dup_ids.len() > 64 {
        warn(&format!(
            "noevia-server: agent schedules: dropped {} additional duplicate pending entries on load",
            dup_ids.len() - 64
        ));
    }
    for id in overflow_ids.iter().take(64) {
        warn(&format!(
            "noevia-server: agent schedules: dropping pending schedule id={id} reason=pending_cap_on_load"
        ));
    }
    if overflow_ids.len() > 64 {
        warn(&format!(
            "noevia-server: agent schedules: dropped {} additional pending entries over MAX_PENDING_SLOTS ({MAX_PENDING_SLOTS}) on load",
            overflow_ids.len() - 64
        ));
    }
    state.pending = sanitized;
    state
}

/// The saved scheduler state; missing or unreadable means a fresh one (the slot dedup then falls back to memory).
/// Warns on parse/read errors of an existing file (NotFound stays silent) and dedupes/caps loaded pending slots.
pub fn load_scheduler_state(data_dir: &std::path::Path) -> SchedulerState {
    load_scheduler_state_with_warn(data_dir, |msg| eprintln!("{msg}"))
}

/// Saves the scheduler state atomically (write beside, then rename).
pub fn save_scheduler_state(
    data_dir: &std::path::Path,
    state: &SchedulerState,
) -> std::io::Result<()> {
    let path = scheduler_state_path(data_dir);
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path)
}

// ── schedules (L38 PR 6; agent_schedules.rs): list, make, edit, pause and delete what runs when ──────────────────

fn problem(p: schedules::Problem) -> Fail {
    use schedules::Problem;
    Box::new(match p {
        Problem::NotFound => not_found(),
        Problem::Invalid { message, code } => bad(&message, code),
        Problem::Conflict { message, code } => reply::json(
            StatusCode::CONFLICT,
            &json!({"error": message, "code": code}),
            true,
        ),
        Problem::Store => unavailable(),
    })
}

/// A phrase that is not a schedule yet (ambiguous, unsupported, too often, unreadable): 422 with what would settle it.
fn unprocessable(e: &agent_schedule::PhraseError) -> Response<Body> {
    reply::json(
        StatusCode::UNPROCESSABLE_ENTITY,
        &schedules::refusal_view(e),
        true,
    )
}

async fn with_dir<T: Send + 'static>(
    app: &Arc<App>,
    f: impl FnOnce(&std::path::Path) -> Result<T, schedules::Problem> + Send + 'static,
) -> Result<T, Fail> {
    let Some(dir) = app.config.data_dir.clone() else {
        return Err(Box::new(unavailable()));
    };
    match tokio::task::spawn_blocking(move || f(&dir)).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(p)) => Err(problem(p)),
        Err(_) => Err(Box::new(unavailable())),
    }
}

fn schedule_id(id: &str) -> Result<String, Fail> {
    if id.is_empty() || id.len() > 40 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Box::new(not_found()));
    }
    Ok(id.to_owned())
}

fn only_keys(o: &Map<String, Value>, allowed: &[&str]) -> Result<(), Fail> {
    if o.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(Box::new(bad(
            "Unknown field in schedule request.",
            "bad_field",
        )));
    }
    Ok(())
}

fn string_field(o: &Map<String, Value>, key: &str) -> Result<Option<String>, Fail> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(Box::new(bad(
            &format!("{key} must be a string"),
            "bad_body",
        ))),
    }
}

fn bool_field(o: &Map<String, Value>, key: &str) -> Result<Option<bool>, Fail> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(Box::new(bad(
            &format!("{key} must be true or false"),
            "bad_body",
        ))),
    }
}

/// The IANA zone the person's schedules are read in (their browser's); required, so a rule is never read in a zone
/// nobody chose.
fn zone_field(o: &Map<String, Value>) -> Result<String, Fail> {
    let zone = string_field(o, "timezone")?.unwrap_or_default();
    if agent_schedule::parse_zone(&zone).is_none() {
        return Err(Box::new(bad(
            "timezone must be an IANA time zone such as America/New_York",
            "bad_timezone",
        )));
    }
    Ok(zone.trim().to_owned())
}

async fn schedules_list(app: &Arc<App>, user: String) -> Answer {
    let now = crate::identity::now_ms();
    let list = with_dir(app, move |d| schedules::list(d, &user, now)).await?;
    Ok(ok(json!({
        "schedules": list.iter().map(|s| schedules::view(s, now)).collect::<Vec<_>>(),
        "now": now,
    })))
}

/// The decision model's reading of a phrase the fixed rules found no schedule in; `None` when no model is loaded or
/// what it said is not a schedule that passes the same checks.
async fn model_proposal(svc: &Arc<Service>, text: &str) -> Option<schedules::Proposal> {
    let request = json!({ "request": text }).to_string();
    let content = svc
        .complete_short(schedules::MODEL_SYSTEM, &request, 200)
        .await?;
    schedules::proposal_from_model(&content)
}

/// One model reading per person at a time: a second asks the rules only (`ModelTurn`, held while the model works).
static MODEL_READING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

/// When each person's last model reading began (a light rate limit: one every `MODEL_GAP`).
static MODEL_LAST: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
> = std::sync::OnceLock::new();
const MODEL_GAP: std::time::Duration = std::time::Duration::from_secs(3);

struct ModelTurn(String);

impl ModelTurn {
    /// The turn, if the request asked for the model (`use_model`), this person has none running and their last one
    /// began at least `MODEL_GAP` ago.
    fn take(use_model: bool, user: &str) -> Option<Self> {
        if !use_model {
            return None;
        }
        let now = std::time::Instant::now();
        let set = MODEL_READING.get_or_init(Default::default);
        let mut held = set.lock().ok()?;
        if held.contains(user) {
            return None;
        }
        let mut last = MODEL_LAST.get_or_init(Default::default).lock().ok()?;
        if last
            .get(user)
            .is_some_and(|at| now.duration_since(*at) < MODEL_GAP)
        {
            return None;
        }
        // Forget the people whose gap is long over, so the map stays small.
        last.retain(|_, at| now.duration_since(*at) < MODEL_GAP);
        last.insert(user.to_owned(), now);
        held.insert(user.to_owned());
        Some(Self(user.to_owned()))
    }
}

impl Drop for ModelTurn {
    fn drop(&mut self) {
        if let Some(Ok(mut held)) = MODEL_READING.get().map(std::sync::Mutex::lock) {
            held.remove(&self.0);
        }
    }
}

/// `POST /api/agents/schedules/parse` `{text, timezone, task?, useModel?}`: what a phrase would schedule, for a person to
/// confirm. Nothing is saved. The fixed rules read it. The decision model is asked only when the request says
/// `useModel: true` (the UI sends it when the person submits, never while they type) and only for a phrase the rules
/// find no schedule in, one person at a time; the answer says which read it (`method`).
async fn schedules_parse(svc: Arc<Service>, user: String, body: Body) -> Answer {
    let o = object(body).await?;
    only_keys(&o, &["text", "timezone", "task", "useModel"])?;
    let use_model = bool_field(&o, "useModel")?.unwrap_or(false);
    let Some(text) = string_field(&o, "text")? else {
        return Err(Box::new(bad("text is required", "bad_body")));
    };
    let zone = zone_field(&o)?;
    let task = string_field(&o, "task")?;
    let proposal = match schedules::propose_by_rules(&text) {
        Ok(p) => p,
        Err(agent_schedule::PhraseError::Unparsed) => match ModelTurn::take(use_model, &user) {
            Some(_turn) => match model_proposal(&svc, &text).await {
                Some(p) => p,
                None => return Ok(unprocessable(&agent_schedule::PhraseError::Unparsed)),
            },
            None => return Ok(unprocessable(&agent_schedule::PhraseError::Unparsed)),
        },
        Err(e) => return Ok(unprocessable(&e)),
    };
    let now = crate::identity::now_ms();
    let parsed =
        schedules::proposal_view(&proposal, task.as_deref(), &zone, now).map_err(problem)?;
    Ok(ok(json!({"ok": true, "parsed": parsed})))
}

/// `POST /api/agents/schedules`: a rule and a zone (what a confirmed parse gives), or a `text` that is read by the fixed
/// rules and only saved with `confirm: true` (without it the answer is the reading, `created: false`).
async fn schedules_create(app: &Arc<App>, user: String, body: Body) -> Answer {
    let o = object(body).await?;
    only_keys(
        &o,
        &[
            "title", "kind", "prompt", "rule", "text", "confirm", "timezone", "enabled",
        ],
    )?;
    let zone = zone_field(&o)?;
    let now = crate::identity::now_ms();
    let enabled = bool_field(&o, "enabled")?.unwrap_or(true);
    let title = string_field(&o, "title")?;
    let prompt = string_field(&o, "prompt")?;
    let rule = string_field(&o, "rule")?;
    let text = string_field(&o, "text")?;
    let input = match (rule, text) {
        (Some(_), Some(_)) => {
            return Err(Box::new(bad(
                "Give a rule or a text, not both.",
                "bad_body",
            )))
        }
        (None, None) => return Err(Box::new(bad("A rule or a text is required.", "bad_body"))),
        (Some(rule), None) => {
            let kind = match string_field(&o, "kind")?.as_deref() {
                None | Some("task") => agent_schedule::Kind::Task,
                Some("brief") => agent_schedule::Kind::Brief,
                Some(_) => return Err(Box::new(bad("kind must be brief or task", "bad_kind"))),
            };
            schedules::Input {
                kind,
                title,
                prompt,
                rule,
                timezone: zone,
                enabled,
                origin: "api",
            }
        }
        (None, Some(text)) => {
            let proposal = match schedules::propose_by_rules(&text) {
                Ok(p) => p,
                Err(e) => return Ok(unprocessable(&e)),
            };
            if bool_field(&o, "confirm")? != Some(true) {
                let parsed = schedules::proposal_view(&proposal, prompt.as_deref(), &zone, now)
                    .map_err(problem)?;
                return Ok(ok(
                    json!({"created": false, "needsConfirmation": true, "parsed": parsed}),
                ));
            }
            schedules::Input {
                kind: proposal.kind,
                title,
                prompt: prompt.or(proposal.task.clone()),
                rule: proposal.rule.as_str().to_owned(),
                timezone: zone,
                enabled,
                origin: "phrase",
            }
        }
    };
    let made = with_dir(app, move |d| schedules::create(d, &user, &input, now)).await?;
    Ok(reply::json(
        StatusCode::CREATED,
        &json!({"created": true, "schedule": schedules::view(&made, now)}),
        true,
    ))
}

/// The agent tool's side of the schedules (`schedule_preview`, `schedule_create`): core asks, over the private store
/// route, with the signed-in account's id. Same rules as the Agents page: an account the administrator has not
/// allowed gets nothing, a phrase the fixed rules cannot read is refused with what would settle it (never guessed),
/// and the answer always carries the parsed result in local time. `create` is only ever called after the approval card.
/// Always 200 with `{ok, ...}`: the tool shows the model a refusal as text, not as a failed call.
pub async fn internal(app: Arc<App>, raw: &[u8]) -> Response<Body> {
    let Ok(Value::Object(o)) = serde_json::from_slice::<Value>(raw) else {
        return bad("invalid JSON", "bad_json");
    };
    let text = |k: &str| {
        o.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let (Some(user), Some(op), Some(when)) = (text("user"), text("op"), text("when")) else {
        return bad("user, op and when are required", "bad_body");
    };
    if when.chars().count() > agent_schedule::MAX_PHRASE {
        return ok(
            json!({"ok": false, "code": "too_long", "error": "That request is too long to read as a schedule."}),
        );
    }
    let Some(svc) = app.agents.clone() else {
        return unavailable();
    };
    let allowed = {
        let (s, u) = (Arc::clone(&svc), user.clone());
        match blocking(move || s.store.admin()).await {
            Ok(a) => a.allows(&u),
            Err(r) => return *r,
        }
    };
    if !allowed {
        return ok(
            json!({"ok": false, "code": "not_allowed", "error": "Agents are not enabled for this account, so nothing can be scheduled."}),
        );
    }
    let now = crate::identity::now_ms();
    let proposal = match schedules::propose_by_rules(&when) {
        Ok(p) => p,
        Err(e) => {
            let mut v = schedules::refusal_view(&e);
            if let Some(m) = v.as_object_mut() {
                m.insert("ok".to_owned(), json!(false));
            }
            return ok(v);
        }
    };
    // The zone is the person's own, named by the tool call (core takes it from the chat). It is never guessed from
    // what they already have: a migrated brief's zone can be the old form's mislabelled UTC, which would put a task
    // hours off. The approval card shows the zone with the rest of the arguments.
    let Some(zone) = text("timeZone") else {
        return ok(
            json!({"ok": false, "code": "timezone_required", "error": "Which time zone? Give an IANA name such as America/New_York."}),
        );
    };
    let task = text("task");
    let parsed = match schedules::proposal_view(&proposal, task.as_deref(), &zone, now) {
        Ok(v) => v,
        Err(schedules::Problem::Invalid { message, code }) => {
            return ok(json!({"ok": false, "code": code, "error": message}))
        }
        Err(_) => return unavailable(),
    };
    if op == "preview" {
        return ok(json!({"ok": true, "created": false, "parsed": parsed}));
    }
    if op != "create" {
        return bad("op must be preview or create", "bad_op");
    }
    let task = task.or_else(|| proposal.task.clone());
    if proposal.kind == agent_schedule::Kind::Task && task.is_none() {
        return ok(
            json!({"ok": false, "code": "task_required", "error": "What should the agent do at that time? Give the task as well as the time."}),
        );
    }
    let made = if proposal.kind == agent_schedule::Kind::Brief {
        // One daily brief per account: asking for it again changes its time instead of failing.
        let (u, rule, zone) = (
            user.clone(),
            proposal.rule.as_str().to_owned(),
            zone.clone(),
        );
        with_dir(&app, move |d| {
            match schedules::list(d, &u, now)?
                .into_iter()
                .find(|s| s.kind == "brief")
            {
                Some(b) => {
                    let patch = schedules::Patch {
                        rule: Some(rule),
                        timezone: Some(zone),
                        enabled: Some(true),
                        ..schedules::Patch::default()
                    };
                    schedules::update(d, &u, &b.id, &patch, now)
                }
                None => schedules::create(
                    d,
                    &u,
                    &schedules::Input {
                        kind: agent_schedule::Kind::Brief,
                        title: None,
                        prompt: None,
                        rule,
                        timezone: zone,
                        enabled: true,
                        origin: "agent",
                    },
                    now,
                ),
            }
        })
        .await
    } else {
        let (u, rule, zone) = (
            user.clone(),
            proposal.rule.as_str().to_owned(),
            zone.clone(),
        );
        with_dir(&app, move |d| {
            schedules::create(
                d,
                &u,
                &schedules::Input {
                    kind: agent_schedule::Kind::Task,
                    title: None,
                    prompt: task,
                    rule,
                    timezone: zone,
                    enabled: true,
                    origin: "agent",
                },
                now,
            )
        })
        .await
    };
    match made {
        Ok(s) => ok(json!({"ok": true, "created": true, "schedule": schedules::view(&s, now)})),
        Err(r) => *r,
    }
}

async fn schedules_update(app: &Arc<App>, user: String, id: String, body: Body) -> Answer {
    let id = schedule_id(&id)?;
    let o = object(body).await?;
    only_keys(&o, &["title", "prompt", "rule", "timezone", "enabled"])?;
    let patch = schedules::Patch {
        title: string_field(&o, "title")?,
        prompt: string_field(&o, "prompt")?,
        rule: string_field(&o, "rule")?,
        timezone: string_field(&o, "timezone")?,
        enabled: bool_field(&o, "enabled")?,
    };
    let now = crate::identity::now_ms();
    let made = with_dir(app, move |d| schedules::update(d, &user, &id, &patch, now)).await?;
    Ok(ok(json!({"schedule": schedules::view(&made, now)})))
}

async fn schedules_set_enabled(
    app: &Arc<App>,
    user: String,
    id: String,
    enabled: bool,
    body: Body,
) -> Answer {
    let id = schedule_id(&id)?;
    object(body).await?;
    let patch = schedules::Patch {
        enabled: Some(enabled),
        ..schedules::Patch::default()
    };
    let now = crate::identity::now_ms();
    let made = with_dir(app, move |d| schedules::update(d, &user, &id, &patch, now)).await?;
    Ok(ok(json!({"schedule": schedules::view(&made, now)})))
}

async fn schedules_delete(app: &Arc<App>, user: String, id: String) -> Answer {
    let id = schedule_id(&id)?;
    let now = crate::identity::now_ms();
    with_dir(app, move |d| schedules::delete(d, &user, &id, now)).await?;
    Ok(ok(json!({"ok": true})))
}

/// `GET /api/agents/briefing/schedule` (kept until the UI uses the schedules): the brief as before, and `saved`
/// (a user with none sees defaults that never run).
async fn briefing_schedule_get(app: &Arc<App>, user: String) -> Answer {
    let now = crate::identity::now_ms();
    let (sched, saved) = with_dir(app, move |d| schedules::legacy_get(d, &user, now)).await?;
    Ok(ok(json!({ "schedule": sched, "saved": saved })))
}

/// `PUT /api/agents/briefing/schedule` (kept until the UI uses the schedules): edits the brief schedule.
async fn briefing_schedule_put(app: &Arc<App>, user: String, body: Body) -> Answer {
    let o = object(body).await?;
    let now = crate::identity::now_ms();
    let next = with_dir(app, move |d| schedules::legacy_put(d, &user, &o, now)).await?;
    match next {
        Ok(next) => Ok(ok(json!({ "schedule": next }))),
        Err((msg, code)) => Err(Box::new(bad(msg, code))),
    }
}

#[cfg(test)]
mod briefing_schedule_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn the_model_is_only_asked_when_the_request_says_so_and_one_person_at_a_time() {
        assert!(
            ModelTurn::take(false, "u-model").is_none(),
            "no flag, no model"
        );
        let first = ModelTurn::take(true, "u-model").expect("first");
        assert!(
            ModelTurn::take(true, "u-model").is_none(),
            "one reading at a time"
        );
        assert!(
            ModelTurn::take(true, "u-other").is_some(),
            "another person is not held up"
        );
        drop(first);
        assert!(
            ModelTurn::take(true, "u-model").is_none(),
            "and not again straight away: one reading every few seconds"
        );
    }

    /// An engine that counts what it is asked and answers a schedule for "odd days".
    struct CountingEngine {
        models: std::sync::atomic::AtomicUsize,
        completions: std::sync::atomic::AtomicUsize,
    }

    impl crate::agents_runner::Engine for CountingEngine {
        fn models(&self) -> crate::agents_runner::BoxFut<'_, Option<Vec<Value>>> {
            self.models
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                Some(vec![
                    json!({"id": "qa-chat-model", "status": {"value": "loaded", "args": ["-c", "8192"]}}),
                ])
            })
        }
        fn complete(
            &self,
            _body: Value,
            _timeout: std::time::Duration,
        ) -> crate::agents_runner::BoxFut<'_, Result<Value, ()>> {
            self.completions
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                Ok(
                    json!({"choices": [{"message": {"content": "{\"rule\": \"0 9 */2 * *\", \"kind\": \"task\", \"task\": \"water the plants\"}"}}]}),
                )
            })
        }
    }

    async fn parse_with_engine(user: &str, body: Value) -> (u16, Value, usize) {
        let d = tempfile::tempdir().expect("dir");
        let store = Arc::new(server_agents::Store::open(d.path()).expect("store"));
        let engine = Arc::new(CountingEngine {
            models: Default::default(),
            completions: Default::default(),
        });
        let svc = crate::agents_runner::Service::new(
            store,
            Some(Arc::clone(&engine) as Arc<dyn crate::agents_runner::Engine>),
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            None,
        );
        let answer = schedules_parse(svc, user.to_owned(), Body::from(body.to_string()))
            .await
            .unwrap_or_else(|r| *r);
        let status = answer.status().as_u16();
        let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            engine.completions.load(std::sync::atomic::Ordering::SeqCst),
        )
    }

    /// The handler's wiring, not just the helper: a phrase the rules cannot read goes to the model only when the request
    /// says `useModel: true`.
    #[tokio::test]
    async fn the_parse_handler_asks_the_model_only_when_the_request_says_so() {
        let (s, v, calls) = parse_with_engine(
            "u-wired-a",
            json!({"text": "water the plants on odd days", "timezone": "UTC"}),
        )
        .await;
        assert_eq!(
            (s, v["code"].as_str(), calls),
            (422, Some("unparsed"), 0),
            "no flag, no model call: {v}"
        );
        let (s, v, calls) = parse_with_engine(
            "u-wired-b",
            json!({"text": "water the plants on odd days", "timezone": "UTC", "useModel": false}),
        )
        .await;
        assert_eq!((s, calls), (422, 0), "{v}");
        let (s, v, calls) = parse_with_engine(
            "u-wired-c",
            json!({"text": "water the plants on odd days", "timezone": "UTC", "useModel": true}),
        )
        .await;
        assert_eq!((s, calls), (200, 1), "{v}");
        assert_eq!(v["parsed"]["method"], "model");
        assert_eq!(v["parsed"]["rule"], "0 9 */2 * *");
        // A phrase the rules read never asks, flag or not.
        let (s, _, calls) = parse_with_engine(
            "u-wired-d",
            json!({"text": "every weekday at 8", "timezone": "UTC", "useModel": true}),
        )
        .await;
        assert_eq!((s, calls), (200, 0));
    }

    #[test]
    fn hidden_and_direction_characters_never_reach_the_stored_text() {
        let dirty = "pay\u{202E}gnp.exe\u{202C}\u{200B}\u{0}\u{7}\tnow\nline two\u{2066}!\u{FEFF}";
        assert_eq!(
            crate::agent_schedules::strip_hidden(dirty),
            "paygnp.exe\tnow\nline two!"
        );
    }
    use crate::agent_schedules::{
        self as sc, parse_briefing_schedule_patch, write_briefing_schedule, BriefingSchedule,
    };

    // These tests write rows the way the old form did (the old file) and tick through the schedules: every row is
    // taken over first, so they also show that a taken-over row fires at the instants it always did.
    fn read_briefing_schedule(dir: &std::path::Path, user: &str) -> BriefingSchedule {
        sc::legacy_get(dir, user, 0).expect("read").0
    }

    fn tick_briefing_schedules_since(
        dir: &std::path::Path,
        since_ms: i64,
        now_ms: i64,
        fired: &mut std::collections::HashMap<String, String>,
        is_paused: impl Fn(&str) -> bool,
        mut enqueue: impl FnMut(&str),
    ) {
        for d in sc::tick_since(dir, since_ms, now_ms, fired, is_paused) {
            enqueue(&d.user);
        }
    }

    fn tick_briefing_schedules(
        dir: &std::path::Path,
        now_ms: i64,
        fired: &mut std::collections::HashMap<String, String>,
        is_paused: impl Fn(&str) -> bool,
        enqueue: impl FnMut(&str),
    ) {
        tick_briefing_schedules_since(dir, now_ms - 60_000, now_ms, fired, is_paused, enqueue);
    }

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
        assert_eq!(
            read_briefing_schedule(tmp.path(), "u2"),
            BriefingSchedule::default()
        );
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
            let map: serde_json::Map<String, Value> =
                serde_json::from_value(bad_json.clone()).unwrap();
            assert!(
                parse_briefing_schedule_patch(&def, &map).is_err(),
                "expected err for {bad_json}"
            );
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
        tick_briefing_schedules(
            tmp.path(),
            ms("2026-01-05T08:00:00Z"),
            &mut last_fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        assert!(enqueued.is_empty(), "must not fire at 08:00Z in winter");

        // Winter Monday 2026-01-05: 13:00Z is 08:00 EST -> fires once
        tick_briefing_schedules(
            tmp.path(),
            ms("2026-01-05T13:00:00Z"),
            &mut last_fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        assert_eq!(
            enqueued.len(),
            1,
            "must fire at 13:00Z in winter (08:00 EST)"
        );

        // Summer Monday 2026-07-06: 08:00Z is 04:00 EDT -> must NOT fire
        tick_briefing_schedules(
            tmp.path(),
            ms("2026-07-06T08:00:00Z"),
            &mut last_fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        assert_eq!(enqueued.len(), 1, "must not fire at 08:00Z in summer");

        // Summer Monday 2026-07-06: 12:00Z is 08:00 EDT -> fires once
        tick_briefing_schedules(
            tmp.path(),
            ms("2026-07-06T12:00:00Z"),
            &mut last_fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        assert_eq!(
            enqueued.len(),
            2,
            "must fire at 12:00Z in summer (08:00 EDT)"
        );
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
        assert_eq!(
            enqueued,
            vec!["u1".to_owned()],
            "DST fall-back must fire only once"
        );
    }

    fn ny_schedule(hour: u8, minute: u8, day: u8) -> BriefingSchedule {
        BriefingSchedule {
            enabled: true,
            hour,
            minute,
            days: vec![day],
            timezone: "America/New_York".to_owned(),
        }
    }

    #[test]
    fn restart_inside_the_fire_minute_does_not_fire_again() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_briefing_schedule(tmp.path(), "u1", &ny_schedule(8, 0, 1)).expect("write");
        let now = ms("2026-01-05T13:00:10Z"); // Monday 08:00:10 EST
        let mut enqueued = Vec::new();
        let mut state = load_scheduler_state(tmp.path());
        tick_briefing_schedules_since(
            tmp.path(),
            now - 60_000,
            now,
            &mut state.fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        state.last_tick_ms = Some(now);
        save_scheduler_state(tmp.path(), &state).expect("save");
        assert_eq!(enqueued.len(), 1);
        // The process is killed and starts again 5 s later: a new state read from disk, the same minute.
        let mut again = load_scheduler_state(tmp.path());
        assert_eq!(again, state, "the state survives a restart");
        let later = now + 5_000;
        tick_briefing_schedules_since(
            tmp.path(),
            again.last_tick_ms.unwrap_or(0),
            later,
            &mut again.fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        assert_eq!(
            enqueued.len(),
            1,
            "a restart inside the fire minute must not fire the slot twice"
        );
    }

    #[test]
    fn slot_missed_while_down_fires_once_when_back() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_briefing_schedule(tmp.path(), "u1", &ny_schedule(8, 0, 1)).expect("write");
        let last_tick = ms("2026-01-05T12:59:40Z"); // 07:59:40 EST, then the server is down
        let back = ms("2026-01-05T13:20:00Z"); // 08:20 EST
        let mut fired = std::collections::HashMap::new();
        let mut enqueued = Vec::new();
        tick_briefing_schedules_since(
            tmp.path(),
            last_tick,
            back,
            &mut fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        assert_eq!(
            enqueued,
            vec!["u1".to_owned()],
            "the 08:00 slot is fired late, once"
        );
        tick_briefing_schedules_since(
            tmp.path(),
            back,
            back + 30_000,
            &mut fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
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
        tick_briefing_schedules_since(
            tmp.path(),
            now - 60_000,
            now,
            &mut fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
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
        tick_briefing_schedules(
            tmp.path(),
            before,
            &mut fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        assert!(enqueued.is_empty(), "not before the gap");
        let after = ms("2026-03-08T07:00:10Z"); // 03:00:10 EDT
        tick_briefing_schedules(
            tmp.path(),
            after,
            &mut fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        assert_eq!(
            enqueued,
            vec!["u1".to_owned()],
            "the skipped 02:30 runs when the clock first reads 03:00"
        );
        tick_briefing_schedules(
            tmp.path(),
            after + 30_000,
            &mut fired,
            |_| false,
            |u| enqueued.push(u.to_owned()),
        );
        assert_eq!(enqueued.len(), 1, "once");
    }

    #[test]
    fn unreadable_scheduler_state_starts_fresh() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut missing_warns: Vec<String> = Vec::new();
        assert_eq!(
            load_scheduler_state_with_warn(tmp.path(), |m| missing_warns.push(m.to_owned())),
            SchedulerState::default()
        );
        assert!(
            missing_warns.is_empty(),
            "NotFound must stay silent, got: {missing_warns:?}"
        );

        std::fs::write(tmp.path().join("agents-briefing-fired.json"), b"{not json").expect("write");
        let mut corrupt_warns: Vec<String> = Vec::new();
        assert_eq!(
            load_scheduler_state_with_warn(tmp.path(), |m| corrupt_warns.push(m.to_owned())),
            SchedulerState::default()
        );
        assert!(
            corrupt_warns
                .iter()
                .any(|m| m.contains("could not be parsed")),
            "corrupt scheduler state must emit a parse warning, got: {corrupt_warns:?}"
        );
    }

    #[test]
    fn load_scheduler_state_dedupes_and_caps_pending_to_max_slots_3970() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut pending = Vec::new();
        for idx in 0..3 {
            pending.push(PendingSlot {
                user: "qa-dup".to_owned(),
                id: "dup-id".to_owned(),
                due_at_ms: 1_700_000_000_000 + idx * 1_000,
                slot: "2026-12-18:08:00".to_owned(),
            });
        }
        for i in 0..260 {
            pending.push(PendingSlot {
                user: "qa-cap".to_owned(),
                id: format!("sched-{i:03}"),
                due_at_ms: 1_700_000_000_000,
                slot: "2026-12-18:08:00".to_owned(),
            });
        }
        let raw = SchedulerState {
            fired: std::collections::HashMap::new(),
            last_tick_ms: Some(1_700_000_000_000),
            pending,
        };
        save_scheduler_state(tmp.path(), &raw).expect("save");

        let mut warns: Vec<String> = Vec::new();
        let loaded = load_scheduler_state_with_warn(tmp.path(), |m| warns.push(m.to_owned()));
        assert_eq!(
            loaded.pending.len(),
            MAX_PENDING_SLOTS,
            "loaded pending list must be capped at MAX_PENDING_SLOTS"
        );
        assert_eq!(
            loaded
                .pending
                .iter()
                .filter(|p| p.user == "qa-dup" && p.id == "dup-id")
                .count(),
            1,
            "duplicate (user, id) entries must be deduped on load"
        );
        assert!(
            warns
                .iter()
                .any(|w| w.contains("id=dup-id") && w.contains("duplicate_on_load")),
            "duplicate trim on load must warn with schedule id: {warns:?}"
        );
        assert!(
            warns
                .iter()
                .any(|w| w.contains("id=sched-255") && w.contains("pending_cap_on_load")),
            "cap overflow on load must warn with overflow schedule id: {warns:?}"
        );
    }

    #[test]
    fn non_allowed_member_gets_403_and_outputs_are_caller_scoped() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = server_agents::Store::open(tmp.path()).expect("open store");
        let admin_cfg = store.admin().expect("admin");
        let allowed = admin_cfg.allows("member-no-agents");
        assert!(!allowed, "member without Agents access is not allowed");
        assert_eq!(
            check_allowed_status("/api/agents/outputs", allowed),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            check_allowed_status("/api/agents/briefing/schedule", allowed),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            check_allowed_status("/api/agents/schedules", allowed),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            check_allowed_status("/api/agents/schedules/parse", allowed),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            check_allowed_status("/api/agents/schedules/s1/pause", allowed),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(check_allowed_status("/api/agents/schedules", true), None);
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
        "projectId": c.project_id,
        "memoryNamespace": c.memory_namespace,
        "personaPrompt": c.persona_prompt,
        "workerLane": c.worker_lane,
    })
}

async fn channels_list(svc: Arc<Service>, user: String) -> Answer {
    let list = blocking(move || svc.store.list_channels(&user)).await?;
    Ok(ok(
        json!({ "channels": list.iter().map(channel_json).collect::<Vec<_>>() }),
    ))
}

async fn channels_create(svc: Arc<Service>, user: String, body: Body) -> Answer {
    let o = object(body).await?;
    let name = o
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !is_valid_channel_slug(&name) {
        return Err(Box::new(bad(
            "channel name must be 1..=40 ASCII letters, digits, hyphens or underscores and not reserved",
            "bad_channel_name",
        )));
    }
    let persona_prompt = match o.get("personaPrompt") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.chars().count() > 4096 {
                return Err(Box::new(bad(
                    "personaPrompt must be at most 4096 characters",
                    "bad_persona_prompt",
                )));
            }
            trimmed.to_owned()
        }
        _ => {
            return Err(Box::new(bad(
                "personaPrompt must be a string",
                "bad_persona_prompt",
            )));
        }
    };
    let now = identity::now_ms();
    let created = blocking(move || {
        svc.store
            .create_channel_with(&user, &name, &persona_prompt, now)
    })
    .await?;
    Ok(reply::json(
        StatusCode::CREATED,
        &json!({ "channel": channel_json(&created) }),
        true,
    ))
}

async fn channels_update(svc: Arc<Service>, user: String, id: String, body: Body) -> Answer {
    let o = object(body).await?;
    let persona_prompt = match o.get("personaPrompt") {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.chars().count() > 4096 {
                return Err(Box::new(bad(
                    "personaPrompt must be at most 4096 characters",
                    "bad_persona_prompt",
                )));
            }
            trimmed.to_owned()
        }
        _ => {
            return Err(Box::new(bad(
                "personaPrompt must be a string",
                "bad_persona_prompt",
            )));
        }
    };
    let updated = blocking(move || {
        svc.store
            .update_channel_persona(&user, &id, &persona_prompt)
    })
    .await?;
    let Some(ch) = updated else {
        return Err(Box::new(not_found()));
    };
    Ok(ok(json!({ "channel": channel_json(&ch) })))
}

pub(crate) async fn channels_delete(
    data_dir: Option<std::path::PathBuf>,
    svc: Arc<Service>,
    user: String,
    id: String,
) -> Answer {
    let u_del = user.clone();
    let id_del = id.clone();
    let store = Arc::clone(&svc.store);
    let now = identity::now_ms();
    let deleted =
        blocking(move || store.delete_channel_returning_name(&u_del, &id_del, now)).await?;
    let Some((ch_name, ended)) = deleted else {
        return Err(Box::new(not_found()));
    };
    for run in &ended {
        svc.channel_run_ended(&user, run);
    }
    if let Some(dir) = data_dir {
        let now = identity::now_ms();
        let u_sched = user;
        let ch_sched = ch_name;
        let id_sched = id.clone();
        match tokio::task::spawn_blocking(move || {
            schedules::delete_for_channel(&dir, &u_sched, &ch_sched, Some(&id_sched), now)
        })
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => {
                eprintln!("[agents] delete_for_channel failed for channel {id}: {err:?}");
            }
            Err(err) => {
                eprintln!("[agents] delete_for_channel task join failed for channel {id}: {err}");
            }
        }
    }
    Ok(ok(json!({ "deleted": true })))
}

fn feed_message_json(m: &server_agents::FeedMessage) -> Value {
    let mut obj = json!({
        "id": m.id,
        "channel": m.channel,
        "role": m.role,
        "body": m.body,
        "action": m.action,
        "runId": m.run_id,
        "targetChannel": m.target_channel,
        "createdAt": m.created_at,
    });
    if let (Some(map), Some(proposal)) = (obj.as_object_mut(), m.meta.get("proposal")) {
        map.insert("proposal".into(), proposal.clone());
    }
    obj
}

/// Extracts every `#channel` candidate slug from an `Everything` reply (never used when already scoped inside a channel).
/// Scanning all `#tokens` ensures non-channel tokens like `#123` do not mask a real `#ops` mention later in the text.
fn extract_channel_mentions(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let prev_ok = i == 0
            || bytes
                .get(i - 1)
                .is_some_and(|p| p.is_ascii_whitespace() || *p == b'(');
        if b == b'#' && prev_ok {
            let start = i + 1;
            let mut end = start;
            while bytes
                .get(end)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_')
            {
                end += 1;
            }
            let len = end - start;
            if (1..=40).contains(&len) {
                if let Some(raw) = text.get(start..end) {
                    let slug = raw.to_ascii_lowercase();
                    if is_valid_channel_slug(&slug) && !out.contains(&slug) {
                        out.push(slug);
                    }
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

/// Normalises conversational schedule-change phrasing (e.g. "Move my brief to weekdays at 7am")
/// into a form `agent_schedules::propose_by_rules` can read as a proposal (always asks first, never writes).
/// Never emits a confirmable proposal when `kind == Task` and there is no task description.
fn parse_reply_schedule(text: &str) -> Option<schedules::Proposal> {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "move my daily brief to ",
        "move my brief to ",
        "move brief to ",
        "reschedule my daily brief to ",
        "reschedule my brief to ",
        "reschedule brief to ",
        "change my daily brief to ",
        "change my brief to ",
        "set my daily brief to ",
        "set my brief to ",
        "brief me ",
    ] {
        if lower.starts_with(prefix) {
            let rest = trimmed.get(prefix.len()..).unwrap_or("").trim();
            if !rest.is_empty() {
                if let Ok(mut p) = schedules::propose_by_rules(rest) {
                    p.kind = agent_schedule::Kind::Brief;
                    p.task = None;
                    return Some(p);
                }
            }
        }
    }
    let parsed = schedules::propose_by_rules(trimmed).ok()?;
    if parsed.kind == agent_schedule::Kind::Task
        && parsed
            .task
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return None;
    }
    Some(parsed)
}

fn format_12h_clock(h: u8, m: u8) -> String {
    let suffix = if h < 12 { "AM" } else { "PM" };
    let h12 = match h % 12 {
        0 => 12,
        n => n,
    };
    format!("{h12}:{m:02} {suffix}")
}

/// Converts `"Weekdays at 07:00"` -> `"Weekdays at 7:00 AM"` for user-facing local-time proposal cards.
fn humanize_schedule_description(desc: &str) -> String {
    if let Some((prefix, clock)) = desc.rsplit_once(" at ") {
        if clock.len() == 5 && clock.as_bytes().get(2) == Some(&b':') {
            if let (Some(hs), Some(ms)) = (clock.get(..2), clock.get(3..5)) {
                if let (Ok(h), Ok(m)) = (hs.parse::<u8>(), ms.parse::<u8>()) {
                    if h < 24 && m < 60 {
                        return format!("{prefix} at {}", format_12h_clock(h, m));
                    }
                }
            }
        }
    }
    desc.to_owned()
}

/// Builds a local-time user-facing confirmation line (e.g. `"Weekdays at 7:00 AM EST: your daily brief. First run ..."`).
fn format_local_proposal_confirmation(
    proposal: &schedules::Proposal,
    parsed: &Value,
    zone: &str,
    channel: Option<&str>,
    now: i64,
) -> String {
    let desc_raw = parsed
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("Scheduled");
    let human_desc = humanize_schedule_description(desc_raw);
    let tz = agent_schedule::parse_zone(zone);
    let next_ms = parsed.get("nextRunAt").and_then(Value::as_i64);
    let tz_label = tz
        .and_then(|z| {
            chrono::DateTime::from_timestamp_millis(next_ms.unwrap_or(now))
                .map(|d| d.with_timezone(&z))
        })
        .map(|d| d.format("%Z").to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| zone.to_owned());
    let first_run = tz
        .zip(next_ms)
        .and_then(|(z, ms)| {
            chrono::DateTime::from_timestamp_millis(ms).map(|d| d.with_timezone(&z))
        })
        .map(|d| d.format("%a %-d %b %Y, %-I:%M %p %Z").to_string());
    let what = match proposal.kind {
        agent_schedule::Kind::Brief => "your daily brief".to_owned(),
        agent_schedule::Kind::Task => {
            let task = parsed
                .get("task")
                .and_then(Value::as_str)
                .unwrap_or("scheduled task");
            format!("\"{task}\"")
        }
    };
    let scope_note = match (proposal.kind, channel) {
        (agent_schedule::Kind::Task, Some(ch)) if !ch.is_empty() => format!(" in #{ch}"),
        _ => String::new(),
    };
    match first_run {
        Some(n) => format!("{human_desc} {tz_label}{scope_note}: {what}. First run {n}."),
        None => format!("{human_desc} {tz_label}{scope_note}: {what}."),
    }
}

fn proposal_id(id: &str) -> Result<String, Fail> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(Box::new(not_found()));
    }
    Ok(id.to_owned())
}

/// Whether an `Everything` reply looks like a mid-run steering redirect rather than a brand-new task.
fn is_explicit_steer(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    [
        "hold off",
        "wait until",
        "focus on",
        "instead",
        "actually",
        "skip ",
        "steer ",
        "switch to ",
        "prioritise ",
        "prioritize ",
        "stop checking",
        "don't ",
        "do not ",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}

async fn feed_messages(svc: Arc<Service>, user: String, q: Vec<(String, String)>) -> Answer {
    let channel = param(&q, "channel")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(ref ch) = channel {
        if !is_valid_channel_slug(ch) {
            return Err(Box::new(bad("Invalid channel name.", "bad_channel")));
        }
        let s_ch = Arc::clone(&svc);
        let u_ch = user.clone();
        let lookup = ch.clone();
        if blocking(move || s_ch.store.channel_by_name(&u_ch, &lookup))
            .await?
            .is_none()
        {
            return Err(Box::new(reply::json(
                StatusCode::NOT_FOUND,
                &json!({"error": "Channel not found.", "code": "channel_not_found"}),
                true,
            )));
        }
    }
    let n = limit(&q)?;
    let list = blocking(move || svc.store.list_feed_messages(&user, channel.as_deref(), n)).await?;
    Ok(ok(json!({
        "messages": list.iter().map(feed_message_json).collect::<Vec<_>>()
    })))
}

/// [`feed_reply_as`] for a person at the keyboard.
#[cfg(test)]
async fn feed_reply(
    data_dir: Option<std::path::PathBuf>,
    svc: Arc<Service>,
    user: String,
    body: Body,
) -> Answer {
    feed_reply_as(data_dir, svc, user, body, "manual", Role::Admin, "high").await
}

/// A reply in the feed; a task it starts is recorded with `trigger` (noevia#4085: only `manual` may load a model).
async fn feed_reply_as(
    data_dir: Option<std::path::PathBuf>,
    svc: Arc<Service>,
    user: String,
    body: Body,
    trigger: &'static str,
    role: Role,
    max_effort: &str,
) -> Answer {
    let o = object(body).await?;
    for k in o.keys() {
        if !matches!(
            k.as_str(),
            "text"
                | "channel"
                | "timezone"
                | "approval"
                | "effort"
                | "harness"
                | "clientSentAt"
                | "clientTimeZone"
        ) {
            return Err(Box::new(bad(
                "Unknown field in reply request.",
                "bad_field",
            )));
        }
    }
    let text = o
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if text.is_empty() || text.chars().count() > 8192 {
        return Err(Box::new(bad(
            "Reply text must be between 1 and 8192 characters.",
            "bad_text",
        )));
    }
    let now = identity::now_ms();
    let tz_raw = o
        .get("timezone")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let ctz_raw = o
        .get("clientTimeZone")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // An invalid `timezone` must not mask a valid `clientTimeZone`; trim valid zones before storing.
    let requested_zone = tz_raw
        .filter(|z| agent_schedule::parse_zone(z).is_some())
        .or_else(|| ctz_raw.filter(|z| agent_schedule::parse_zone(z).is_some()))
        .map(str::to_owned);
    let explicit_invalid_zone = (tz_raw.is_some() || ctz_raw.is_some()) && requested_zone.is_none();
    let zone = if let Some(z) = requested_zone.clone() {
        z
    } else if let Some(dir) = data_dir.clone() {
        let u_tz = user.clone();
        let saved_tz = tokio::task::spawn_blocking(move || {
            schedules::list(&dir, &u_tz, now)
                .ok()
                .and_then(|list| {
                    list.iter()
                        .find(|s| s.kind == "brief")
                        .or_else(|| list.first())
                        .map(|s| s.timezone.clone())
                })
                .filter(|z| agent_schedule::parse_zone(z).is_some())
        })
        .await
        .ok()
        .flatten();
        saved_tz.unwrap_or_else(|| {
            let srv = crate::chat_prepare_shadow::server_time_zone();
            if agent_schedule::parse_zone(&srv).is_some() {
                srv
            } else {
                "UTC".to_owned()
            }
        })
    } else {
        let srv = crate::chat_prepare_shadow::server_time_zone();
        if agent_schedule::parse_zone(&srv).is_some() {
            srv
        } else {
            "UTC".to_owned()
        }
    };
    let harness = match o.get("harness") {
        None | Some(Value::Null) => "auto".to_owned(),
        Some(Value::String(h)) if h == "auto" => "auto".to_owned(),
        _ => {
            return Err(Box::new(bad(
                "Only the automatic local harness is supported.",
                "harness_unsupported",
            )));
        }
    };
    let effort = match o.get("effort") {
        None | Some(Value::Null) => "medium".to_owned(),
        Some(Value::String(e)) if matches!(e.as_str(), "low" | "medium" | "high") => e.clone(),
        _ => {
            return Err(Box::new(bad(
                "Effort must be low, medium or high.",
                "bad_effort",
            )))
        }
    };
    let effort = cap_agent_effort(role, effort, max_effort);
    let approval = match o.get("approval") {
        None | Some(Value::Null) => "ask".to_owned(),
        Some(Value::String(a)) if matches!(a.as_str(), "ask" | "auto") => a.clone(),
        _ => {
            return Err(Box::new(bad(
                "Approval must be ask or auto.",
                "bad_approval",
            )))
        }
    };

    // Rule 1: Replies inside a #channel stay strictly in that channel (400 if invalid/reserved, 404 if unknown or another user's).
    let scope_channel: Option<server_agents::Channel> = match o.get("channel") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(raw_ch)) => {
            let norm = raw_ch.trim().to_ascii_lowercase();
            if !is_valid_channel_slug(&norm) {
                return Err(Box::new(bad("Invalid channel name.", "bad_channel")));
            }
            let s_ch = Arc::clone(&svc);
            let u_ch = user.clone();
            let lookup = norm.clone();
            let Some(found) = blocking(move || s_ch.store.channel_by_name(&u_ch, &lookup)).await?
            else {
                return Err(Box::new(reply::json(
                    StatusCode::NOT_FOUND,
                    &json!({"error": "Channel not found.", "code": "channel_not_found"}),
                    true,
                )));
            };
            Some(found)
        }
        _ => return Err(Box::new(bad("Invalid channel name.", "bad_channel"))),
    };

    let scope_name = scope_channel
        .as_ref()
        .map(|c| c.name.as_str())
        .unwrap_or("");

    // Rule 2: A reply that changes or creates a schedule ALWAYS asks first (never silently saves).
    if let Some(proposal) = parse_reply_schedule(text) {
        if explicit_invalid_zone {
            return Err(Box::new(bad(
                "timezone must be an IANA time zone such as America/New_York",
                "bad_timezone",
            )));
        }
        // Channel isolation: the daily brief is global, so an isolated #channel cannot edit it.
        if scope_channel.is_some() && proposal.kind == agent_schedule::Kind::Brief {
            return Err(Box::new(bad(
                "Your daily brief is global. Switch to Everything to change its schedule.",
                "brief_global_only",
            )));
        }
        let mut parsed = schedules::proposal_view(&proposal, None, &zone, now).map_err(problem)?;
        let local_confirm = format_local_proposal_confirmation(
            &proposal,
            &parsed,
            &zone,
            scope_channel.as_ref().map(|c| c.name.as_str()),
            now,
        );
        if let Some(map) = parsed.as_object_mut() {
            map.insert("localConfirmation".into(), json!(local_confirm));
            map.insert("confirmation".into(), json!(local_confirm));
            map.insert("status".into(), json!("pending"));
            if let Some(ch) = scope_channel.as_ref() {
                map.insert("channel".into(), json!(ch.name));
            }
        }
        let kind_str = match proposal.kind {
            agent_schedule::Kind::Brief => "brief",
            agent_schedule::Kind::Task => "task",
        };
        let task_str = parsed
            .get("task")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let rule_str = proposal.rule.as_str().to_owned();
        let meta = json!({ "proposal": parsed });
        let s_msg = Arc::clone(&svc);
        let u_msg = user.clone();
        let sc = scope_name.to_owned();
        let txt = text.to_owned();
        let reply_txt = local_confirm.clone();
        let target_ch = scope_channel.as_ref().map(|c| c.name.clone());
        let meta_clone = meta.clone();
        let zone_clone = zone.clone();
        let (prop_row, user_msg, mut reply_msg) = blocking(move || {
            let empty = json!({});
            let um = s_msg.store.add_feed_message(
                &u_msg,
                server_agents::NewFeedMessage {
                    channel: &sc,
                    role: "user",
                    body: &txt,
                    action: "",
                    run_id: None,
                    target_channel: target_ch.as_deref(),
                    meta: &empty,
                },
                now,
            )?;
            let rm = s_msg.store.add_feed_message(
                &u_msg,
                server_agents::NewFeedMessage {
                    channel: &sc,
                    role: "agent",
                    body: &reply_txt,
                    action: "schedule_proposal",
                    run_id: None,
                    target_channel: target_ch.as_deref(),
                    meta: &meta_clone,
                },
                now + 1,
            )?;
            let prop = s_msg.store.create_schedule_proposal(
                &u_msg,
                server_agents::NewScheduleProposal {
                    channel: &sc,
                    message_id: &rm.id,
                    kind: kind_str,
                    task: task_str.as_deref(),
                    rule: &rule_str,
                    timezone: &zone_clone,
                },
                now + 1,
            )?;
            Ok((prop, um, rm))
        })
        .await?;
        if let Some(map) = parsed.as_object_mut() {
            map.insert("id".into(), json!(prop_row.id));
            map.insert("status".into(), json!(prop_row.status));
        }
        if let Some(map) = reply_msg
            .meta
            .get_mut("proposal")
            .and_then(Value::as_object_mut)
        {
            map.insert("id".into(), json!(prop_row.id));
            map.insert("status".into(), json!(prop_row.status));
        }
        return Ok(ok(json!({
            "action": "schedule_proposal",
            "needsConfirmation": true,
            "proposalId": prop_row.id,
            "proposal": parsed,
            "channel": scope_channel.as_ref().map(|c| c.name.as_str()),
            "userMessage": feed_message_json(&user_msg),
            "replyMessage": feed_message_json(&reply_msg),
        })));
    }

    // Target channel resolution:
    // - Inside a #channel: ALWAYS locked to `scope_channel` (even if `text` mentions `#other`).
    // - In Everything: scan every `#slug` token and match the first one owned by this user.
    let target_channel: Option<server_agents::Channel> = if scope_channel.is_some() {
        scope_channel.clone()
    } else {
        let candidates = extract_channel_mentions(text);
        if candidates.is_empty() {
            None
        } else {
            let s_ch = Arc::clone(&svc);
            let u_ch = user.clone();
            blocking(move || {
                for slug in candidates {
                    if let Some(found) = s_ch.store.channel_by_name(&u_ch, &slug)? {
                        return Ok(Some(found));
                    }
                }
                Ok(None)
            })
            .await?
        }
    };

    // Rule 3: Mid-run per-channel steering when an active run is running in the target channel/scope.
    // Rule (a): In Everything without an explicit `#channel` mention, `active_run_in_channel(user, None)`
    // matches ONLY unscoped `"tasks"` runs — never isolated `#channel` or `"brief"` runs.
    let active_lookup_channel = target_channel.as_ref().map(|c| c.name.clone());
    let s_act = Arc::clone(&svc);
    let u_act = user.clone();
    let active_run = blocking(move || {
        s_act
            .store
            .active_run_in_channel(&u_act, active_lookup_channel.as_deref())
    })
    .await?;
    if let Some(run) = active_run {
        let should_steer = scope_channel.is_some() || is_explicit_steer(text);
        if should_steer {
            // Always resolve worker_lane from the real Channel record (or `"lane_tasks"` for unscoped tasks).
            let (steer_channel, worker_lane) = match &target_channel {
                Some(ch) => (ch.name.clone(), ch.worker_lane.clone()),
                None => ("tasks".to_owned(), "lane_tasks".to_owned()),
            };
            let s_st = Arc::clone(&svc);
            let u_st = user.clone();
            let sc = scope_name.to_owned();
            let txt = text.to_owned();
            let rid = run.id.clone();
            let target_ch_name = target_channel.as_ref().map(|c| c.name.clone());
            let steer_ch_clone = steer_channel.clone();
            let lane_clone = worker_lane.clone();
            let outcome = blocking(move || {
                let res = s_st.store.queue_channel_steer_if_steerable(
                    &u_st,
                    &steer_ch_clone,
                    &lane_clone,
                    &rid,
                    &txt,
                    now,
                )?;
                match res {
                    server_agents::SteerQueueOutcome::Queued(steer) => {
                        let _ = s_st.store.audit(
                            &u_st,
                            now,
                            &server_agents::Audit {
                                run_id: Some(&rid),
                                actor: &u_st,
                                action: "channel.steer",
                                target: Some(&lane_clone),
                                outcome: "queued",
                                detail_code: None,
                            },
                        );
                        let empty = json!({});
                        let um = s_st.store.add_feed_message(
                            &u_st,
                            server_agents::NewFeedMessage {
                                channel: &sc,
                                role: "user",
                                body: &txt,
                                action: "",
                                run_id: Some(&rid),
                                target_channel: target_ch_name.as_deref(),
                                meta: &empty,
                            },
                            now,
                        )?;
                        let rm = s_st.store.add_feed_message(
                            &u_st,
                            server_agents::NewFeedMessage {
                                channel: &sc,
                                role: "agent",
                                body: "Queued your update for the active run.",
                                action: "steer",
                                run_id: Some(&rid),
                                target_channel: target_ch_name.as_deref(),
                                meta: &empty,
                            },
                            now + 1,
                        )?;
                        Ok(Some((Some(steer), um, rm)))
                    }
                    server_agents::SteerQueueOutcome::PastSteerablePoint => {
                        let _ = s_st.store.audit(
                            &u_st,
                            now,
                            &server_agents::Audit {
                                run_id: Some(&rid),
                                actor: &u_st,
                                action: "channel.steer",
                                target: Some(&lane_clone),
                                outcome: "past_steerable_point",
                                detail_code: None,
                            },
                        );
                        let empty = json!({});
                        let um = s_st.store.add_feed_message(
                            &u_st,
                            server_agents::NewFeedMessage {
                                channel: &sc,
                                role: "user",
                                body: &txt,
                                action: "",
                                run_id: Some(&rid),
                                target_channel: target_ch_name.as_deref(),
                                meta: &empty,
                            },
                            now,
                        )?;
                        let rm = s_st.store.add_feed_message(
                            &u_st,
                            server_agents::NewFeedMessage {
                                channel: &sc,
                                role: "agent",
                                body: "That run is already generating its final response and can no longer be steered. Send a new message to start a follow-up task.",
                                action: "steer_unavailable",
                                run_id: Some(&rid),
                                target_channel: target_ch_name.as_deref(),
                                meta: &empty,
                            },
                            now + 1,
                        )?;
                        Ok(Some((None, um, rm)))
                    }
                    server_agents::SteerQueueOutcome::NotActive => Ok(None),
                }
            })
            .await?;
            if let Some((steer_opt, user_msg, reply_msg)) = outcome {
                return match steer_opt {
                    Some(steer) => Ok(ok(json!({
                        "action": "steer",
                        "steerable": true,
                        "runId": run.id,
                        "steerId": steer.id,
                        "channel": steer_channel,
                        "userMessage": feed_message_json(&user_msg),
                        "replyMessage": feed_message_json(&reply_msg),
                    }))),
                    None => Ok(ok(json!({
                        "action": "steer_unavailable",
                        "steerable": false,
                        "runId": run.id,
                        "channel": steer_channel,
                        "userMessage": feed_message_json(&user_msg),
                        "replyMessage": feed_message_json(&reply_msg),
                    }))),
                };
            }
        }
    }

    // Rule 4: Start a scoped task run (respecting full_auto gate and isolated ChannelContext).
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
    let title: String = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("Task")
        .chars()
        .take(80)
        .collect();
    let spec = TaskSpec {
        reply_scope: Some(scope_name.to_owned()),
        prompt: text.to_owned(),
        harness,
        effort,
        approval,
        client_sent_at: chat_prepare::turn_times::client_sent(&js_json::JValue::Num(
            o.get("clientSentAt").and_then(Value::as_f64).unwrap_or(0.0),
        )),
        time_zone: requested_zone
            .as_deref()
            .filter(|z| chat_prepare::time::zone(z).is_some())
            .map(str::to_owned),
        channel: target_channel.as_ref().map(|c| c.name.clone()),
        channel_context: target_channel
            .as_ref()
            .map(|ch| crate::agents_runner::ChannelContext {
                channel_id: ch.id.clone(),
                project_id: ch.project_id.clone(),
                memory_namespace: ch.memory_namespace.clone(),
                worker_lane: ch.worker_lane.clone(),
                persona_prompt: ch.persona_prompt.clone(),
            }),
    };
    let s_run = Arc::clone(&svc);
    let u_run = user.clone();
    let made = blocking(move || s_run.create_task_triggered(&u_run, &title, spec, trigger)).await?;
    let run_id = match made {
        Ok(id) => id,
        Err(server_agents::Refusal::NotAllowed) => {
            return Err(Box::new(reply::json(
                StatusCode::NOT_FOUND,
                &json!({"error": "not found", "code": "not_found"}),
                true,
            )));
        }
        Err(r) => {
            return Ok(reply::json(
                StatusCode::CONFLICT,
                &json!({"error": refusal_text(r), "code": r.code()}),
                true,
            ));
        }
    };
    let s_msg = Arc::clone(&svc);
    let u_msg = user.clone();
    let sc = scope_name.to_owned();
    let txt = text.to_owned();
    let rid = run_id.clone();
    let target_ch_name = target_channel.as_ref().map(|c| c.name.clone());
    let (user_msg, reply_msg) = blocking(move || {
        let empty = json!({});
        let um = s_msg.store.add_feed_message(
            &u_msg,
            server_agents::NewFeedMessage {
                channel: &sc,
                role: "user",
                body: &txt,
                action: "",
                run_id: Some(&rid),
                target_channel: target_ch_name.as_deref(),
                meta: &empty,
            },
            now,
        )?;
        let rm = s_msg.store.add_feed_message(
            &u_msg,
            server_agents::NewFeedMessage {
                channel: &sc,
                role: "agent",
                body: "Started task.",
                action: "task",
                run_id: Some(&rid),
                target_channel: target_ch_name.as_deref(),
                meta: &empty,
            },
            now + 1,
        )?;
        Ok((um, rm))
    })
    .await?;

    Ok(reply::json(
        StatusCode::ACCEPTED,
        &json!({
            "action": "task",
            "runId": run_id,
            "channel": target_channel.as_ref().map(|c| c.name.as_str()),
            "userMessage": feed_message_json(&user_msg),
            "replyMessage": feed_message_json(&reply_msg),
        }),
        true,
    ))
}

async fn feed_proposal_confirm(
    data_dir: Option<std::path::PathBuf>,
    svc: Arc<Service>,
    user: String,
    id: String,
    body: Body,
) -> Answer {
    let id = proposal_id(&id)?;
    let _ = object(body).await?;
    let Some(dir) = data_dir else {
        return Err(Box::new(unavailable()));
    };
    let s_claim = Arc::clone(&svc);
    let u_claim = user.clone();
    let id_claim = id.clone();
    let row = match blocking(move || {
        s_claim
            .store
            .claim_schedule_proposal_for_confirm(&u_claim, &id_claim)
    })
    .await?
    {
        server_agents::ProposalClaim::Claimed(r) => r,
        server_agents::ProposalClaim::NotFound => {
            return Err(Box::new(reply::json(
                StatusCode::NOT_FOUND,
                &json!({"error": "Schedule proposal not found.", "code": "proposal_not_found"}),
                true,
            )));
        }
        server_agents::ProposalClaim::AlreadyDecided(status) => {
            return Err(Box::new(reply::json(
                StatusCode::CONFLICT,
                &json!({
                    "error": "This schedule proposal has already been decided.",
                    "code": "proposal_already_decided",
                    "status": status
                }),
                true,
            )));
        }
    };

    if row.kind == "brief" && !row.channel.is_empty() {
        let s_rev = Arc::clone(&svc);
        let u_rev = user.clone();
        let id_rev = id.clone();
        let _ = blocking(move || {
            s_rev
                .store
                .revert_schedule_proposal_confirm(&u_rev, &id_rev)
        })
        .await;
        return Err(Box::new(bad(
            "Your daily brief is global. Switch to Everything to change its schedule.",
            "brief_global_only",
        )));
    }
    let mut bound_channel_id: Option<String> = None;
    if row.kind == "task" && !row.channel.is_empty() {
        let s_ch = Arc::clone(&svc);
        let u_ch = user.clone();
        let ch_name = row.channel.clone();
        let found = blocking(move || s_ch.store.channel_by_name(&u_ch, &ch_name)).await?;
        let Some(ch) = found else {
            let s_rev = Arc::clone(&svc);
            let u_rev = user.clone();
            let id_rev = id.clone();
            let _ = blocking(move || {
                s_rev
                    .store
                    .revert_schedule_proposal_confirm(&u_rev, &id_rev)
            })
            .await;
            return Err(Box::new(reply::json(
                StatusCode::NOT_FOUND,
                &json!({"error": "Channel not found.", "code": "channel_not_found"}),
                true,
            )));
        };
        bound_channel_id = Some(ch.id);
    }

    let now = identity::now_ms();
    let u_sched = user.clone();
    let kind = row.kind.clone();
    let task = row.task.clone();
    let rule = row.rule.clone();
    let zone = row.timezone.clone();
    let bound_channel = if row.channel.is_empty() {
        None
    } else {
        Some(row.channel.clone())
    };
    let saved = tokio::task::spawn_blocking(move || {
        if kind == "brief" {
            // Upsert the user's single daily brief (never 409 brief_exists).
            match schedules::list(&dir, &u_sched, now)?
                .into_iter()
                .find(|s| s.kind == "brief")
            {
                Some(existing) => {
                    let patch = schedules::Patch {
                        rule: Some(rule),
                        timezone: Some(zone),
                        enabled: Some(true),
                        ..schedules::Patch::default()
                    };
                    schedules::update(&dir, &u_sched, &existing.id, &patch, now)
                }
                None => schedules::create(
                    &dir,
                    &u_sched,
                    &schedules::Input {
                        kind: agent_schedule::Kind::Brief,
                        title: None,
                        prompt: None,
                        rule,
                        timezone: zone,
                        enabled: true,
                        origin: "agent",
                    },
                    now,
                ),
            }
        } else {
            // Omit title so server derives it cleanly via title_from (no 400 on >80-char prompts).
            schedules::create_in_channel(
                &dir,
                &u_sched,
                &schedules::Input {
                    kind: agent_schedule::Kind::Task,
                    title: None,
                    prompt: task,
                    rule,
                    timezone: zone,
                    enabled: true,
                    origin: "agent",
                },
                bound_channel,
                bound_channel_id,
                now,
            )
        }
    })
    .await;

    let saved = match saved {
        Ok(Ok(s)) => s,
        Ok(Err(p)) => {
            let s_rev = Arc::clone(&svc);
            let u_rev = user.clone();
            let id_rev = id.clone();
            let _ = blocking(move || {
                s_rev
                    .store
                    .revert_schedule_proposal_confirm(&u_rev, &id_rev)
            })
            .await;
            return Err(problem(p));
        }
        Err(_) => {
            let s_rev = Arc::clone(&svc);
            let u_rev = user.clone();
            let id_rev = id.clone();
            let _ = blocking(move || {
                s_rev
                    .store
                    .revert_schedule_proposal_confirm(&u_rev, &id_rev)
            })
            .await;
            return Err(Box::new(unavailable()));
        }
    };

    let s_fin = Arc::clone(&svc);
    let u_fin = user.clone();
    let id_fin = id.clone();
    let sid = saved.id.clone();
    blocking(move || {
        let _ = s_fin
            .store
            .finalize_schedule_proposal_confirm(&u_fin, &id_fin, &sid, now)?;
        let _ = s_fin.store.audit(
            &u_fin,
            now,
            &server_agents::Audit {
                run_id: None,
                actor: &u_fin,
                action: "schedule.proposal.confirm",
                target: Some(&sid),
                outcome: "confirmed",
                detail_code: None,
            },
        );
        Ok(())
    })
    .await?;

    Ok(ok(json!({
        "ok": true,
        "proposalId": id,
        "status": "confirmed",
        "schedule": schedules::view(&saved, now),
    })))
}

async fn feed_proposal_cancel(svc: Arc<Service>, user: String, id: String, body: Body) -> Answer {
    let id = proposal_id(&id)?;
    let _ = object(body).await?;
    let now = identity::now_ms();
    let s_can = Arc::clone(&svc);
    let u_can = user.clone();
    let id_can = id.clone();
    match blocking(move || s_can.store.cancel_schedule_proposal(&u_can, &id_can, now)).await? {
        server_agents::ProposalTransition::Decided(row) => {
            let s_aud = Arc::clone(&svc);
            let u_aud = user.clone();
            let pid = row.id.clone();
            let _ = blocking(move || {
                let _ = s_aud.store.audit(
                    &u_aud,
                    now,
                    &server_agents::Audit {
                        run_id: None,
                        actor: &u_aud,
                        action: "schedule.proposal.cancel",
                        target: Some(&pid),
                        outcome: "cancelled",
                        detail_code: None,
                    },
                );
                Ok(())
            })
            .await;
            Ok(ok(json!({
                "ok": true,
                "proposalId": row.id,
                "status": "cancelled",
            })))
        }
        server_agents::ProposalTransition::NotFound => Err(Box::new(reply::json(
            StatusCode::NOT_FOUND,
            &json!({"error": "Schedule proposal not found.", "code": "proposal_not_found"}),
            true,
        ))),
        server_agents::ProposalTransition::AlreadyDecided(status) => Err(Box::new(reply::json(
            StatusCode::CONFLICT,
            &json!({
                "error": "This schedule proposal has already been decided.",
                "code": "proposal_already_decided",
                "status": status
            }),
            true,
        ))),
    }
}

#[cfg(test)]
mod channels_authz_tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    use super::*;

    #[test]
    fn non_allowed_member_gets_403_and_cannot_access_other_users_channels() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = server_agents::Store::open(tmp.path()).expect("open");
        let allowed = store.admin().expect("admin").allows("member-no-agents");
        assert!(!allowed);
        assert_eq!(
            check_channels_allowed("/api/channels", allowed),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            check_channels_allowed("/api/channels/ch_1", allowed),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(check_channels_allowed("/api/channels", true), None);

        let ch = store
            .create_channel("user-a", "alerts", 1_700_000_000_000)
            .expect("create");
        assert!(store.list_channels("user-b").expect("list b").is_empty());
        assert!(!store.delete_channel("user-b", &ch.id).expect("del b"));
        assert_eq!(store.list_channels("user-a").expect("list a").len(), 1);
    }

    async fn decode(ans: Answer) -> (u16, Value) {
        let resp = ans.unwrap_or_else(|r| *r);
        let status = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn channel_routes_enforce_authz_validation_conflict_and_scoping() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(server_agents::Store::open(tmp.path()).expect("store"));
        store
            .update_admin(|a| {
                a.enabled = true;
                a.allowed_users.push("user-a".to_owned());
                a.allowed_users.push("user-b".to_owned());
            })
            .expect("admin");
        let svc = crate::agents_runner::Service::new(
            Arc::clone(&store),
            None,
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            Some(tmp.path().join("agents.lock")),
        );

        // 1. Reserved slugs and >4096 personaPrompt rejected on POST /api/channels
        for reserved in ["brief", "tasks", "all", "everything", "BRIEF"] {
            let (st, v) = decode(
                channels_create(
                    Arc::clone(&svc),
                    "user-a".into(),
                    Body::from(json!({"name": reserved}).to_string()),
                )
                .await,
            )
            .await;
            assert_eq!(st, 400, "reserved slug {reserved} must fail 400: {v}");
            assert_eq!(v["code"], "bad_channel_name");
        }
        let too_long = "a".repeat(4097);
        let (st, v) = decode(
            channels_create(
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({"name": "ops", "personaPrompt": too_long}).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 400,
            "oversize personaPrompt on POST must return 400: {v}"
        );
        assert_eq!(v["code"], "bad_persona_prompt");

        // 2. Create #ops + #finance for user-a, duplicate returns 409 conflict
        let (st, v) = decode(
            channels_create(
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({"name": "ops", "personaPrompt": "Storage health."}).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 201, "{v}");
        let ops_id = v["channel"]["id"].as_str().expect("ops id").to_owned();

        let (st, v) = decode(
            channels_create(
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({"name": "ops"}).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 409, "duplicate channel must return 409 conflict: {v}");
        assert_eq!(v["code"], "conflict");

        let (st, _) = decode(
            channels_create(
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({"name": "finance"}).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 201);

        // 3. PATCH across users returns 404; >4096 returns 400; owner update returns 200
        let (st, _) = decode(
            channels_update(
                Arc::clone(&svc),
                "user-b".into(),
                ops_id.clone(),
                Body::from(json!({"personaPrompt": "Hijack"}).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 404, "PATCH across users must return 404");

        let (st, v) = decode(
            channels_update(
                Arc::clone(&svc),
                "user-a".into(),
                ops_id.clone(),
                Body::from(json!({"personaPrompt": too_long}).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 400,
            "oversize personaPrompt on PATCH must return 400: {v}"
        );
        assert_eq!(v["code"], "bad_persona_prompt");

        let (st, v) = decode(
            channels_update(
                Arc::clone(&svc),
                "user-a".into(),
                ops_id.clone(),
                Body::from(json!({"personaPrompt": "Backups and SMART only."}).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["channel"]["personaPrompt"], "Backups and SMART only.");

        // 4. POST /api/agents/runs channel checks: other user's channel -> 404, missing -> 404, bad/reserved -> 400
        let (st, v) = decode(
            create(
                Arc::clone(&svc),
                "user-b".into(),
                Body::from(
                    json!({"kind": "task", "prompt": "Sneak", "channel": "ops"}).to_string(),
                ),
                "manual",
                Role::Admin,
                "high",
            )
            .await,
        )
        .await;
        assert_eq!(st, 404, "another user's channel must return 404: {v}");
        assert_eq!(v["code"], "channel_not_found");

        let (st, v) = decode(
            create(
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(
                    json!({"kind": "task", "prompt": "Missing", "channel": "does-not-exist"})
                        .to_string(),
                ),
                "manual",
                Role::Admin,
                "high",
            )
            .await,
        )
        .await;
        assert_eq!(st, 404, "missing channel must return 404: {v}");
        assert_eq!(v["code"], "channel_not_found");

        let (st, v) = decode(
            create(
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(
                    json!({"kind": "task", "prompt": "Bad", "channel": "bad slug!"}).to_string(),
                ),
                "manual",
                Role::Admin,
                "high",
            )
            .await,
        )
        .await;
        assert_eq!(st, 400, "invalid channel name must return 400: {v}");
        assert_eq!(v["code"], "bad_channel");

        let (st, v) = decode(
            create(
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(
                    json!({"kind": "task", "prompt": "Reserved", "channel": "brief"}).to_string(),
                ),
                "manual",
                Role::Admin,
                "high",
            )
            .await,
        )
        .await;
        assert_eq!(st, 400, "reserved channel slug must return 400: {v}");
        assert_eq!(v["code"], "bad_channel");

        // Valid POST /api/agents/runs into own #ops channel binds camelCase channelContext
        let (st, v) = decode(
            create(
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(
                    json!({"kind": "task", "prompt": "Check ops disks", "channel": "OPS"})
                        .to_string(),
                ),
                "manual",
                Role::Admin,
                "high",
            )
            .await,
        )
        .await;
        assert_eq!(st, 202, "own channel task must be accepted: {v}");
        let run_id = v["runId"].as_str().expect("runId").to_owned();
        let spec_json: Value = serde_json::from_slice(
            &std::fs::read(
                tmp.path()
                    .join("agents-runs")
                    .join(&run_id)
                    .join("task.json"),
            )
            .expect("task.json"),
        )
        .expect("json");
        assert_eq!(spec_json["channel"], "ops");
        assert_eq!(spec_json["channelContext"]["channelId"], ops_id);
        assert_eq!(
            spec_json["channelContext"]["personaPrompt"],
            "Backups and SMART only."
        );
        let _ = store.finish("user-a", &run_id, "done", None, 1_700_000_005_000);

        // Seed runs for user-a (#finance) and user-b (#ops) to verify GET /runs?channel= filters both user and channel
        store
            .create_channel_with("user-b", "ops", "User B ops.", 1_700_000_005_600)
            .unwrap();
        let (fin_id, _) = store
            .create_run_with(
                "user-a",
                "task",
                "manual",
                "finance",
                "Finance run",
                1_700_000_006_000,
                true,
                false,
            )
            .unwrap()
            .unwrap();
        let _ = store.finish("user-a", &fin_id, "done", None, 1_700_000_006_500);
        let (ub_id, _) = store
            .create_run_with(
                "user-b",
                "task",
                "manual",
                "ops",
                "User B ops run",
                1_700_000_007_000,
                true,
                false,
            )
            .unwrap()
            .unwrap();
        let _ = store.finish("user-b", &ub_id, "done", None, 1_700_000_007_500);

        // 5. GET /api/agents/runs?channel=OPS filters strictly across both users and channels (case-insensitive)
        let (st, v) = decode(
            runs(
                Arc::clone(&svc),
                "user-a".into(),
                vec![
                    ("channel".into(), " OPS ".into()),
                    ("archived".into(), "all".into()),
                ],
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        let list = v["runs"].as_array().expect("runs array");
        assert_eq!(
            list.len(),
            1,
            "user-a ?channel=OPS must see only its own ops run: {v}"
        );
        assert_eq!(list[0]["id"], run_id);

        let (st, v) = decode(
            runs(
                Arc::clone(&svc),
                "user-b".into(),
                vec![
                    ("channel".into(), "ops".into()),
                    ("archived".into(), "all".into()),
                ],
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        let list_b = v["runs"].as_array().expect("runs array b");
        assert_eq!(
            list_b.len(),
            1,
            "user-b ?channel=ops must see only user-b's ops run: {v}"
        );
        assert_eq!(list_b[0]["id"], ub_id);
    }

    #[test]
    fn reply_schedule_parser_reads_conversational_reschedule_and_extracts_mentions() {
        let p1 = parse_reply_schedule("Move my brief to weekdays at 7am")
            .expect("parse brief reschedule");
        assert_eq!(p1.kind, agent_schedule::Kind::Brief);
        assert_eq!(p1.rule.as_str(), "0 7 * * 1-5");

        let p2 = parse_reply_schedule("weekdays at 8am, check synthetic backups")
            .expect("parse recurring task");
        assert_eq!(p2.kind, agent_schedule::Kind::Task);
        assert_eq!(p2.rule.as_str(), "0 8 * * 1-5");

        // Bare time phrase with no task must NOT emit a confirmable schedule proposal.
        assert!(
            parse_reply_schedule("weekdays at 8am").is_none(),
            "taskless schedule phrase must not emit a confirmable proposal"
        );
        assert!(
            parse_reply_schedule("Check storage SMART status").is_none(),
            "ordinary tasks are not schedules"
        );
        assert_eq!(
            extract_channel_mentions("Please check #ops status"),
            vec!["ops".to_owned()]
        );
        assert_eq!(
            extract_channel_mentions("Check issue #123 in #ops right now"),
            vec!["123".to_owned(), "ops".to_owned()]
        );
        assert!(extract_channel_mentions("No channel here").is_empty());
        assert!(is_explicit_steer("Hold off until the model finishes"));
        assert!(!is_explicit_steer("Summarise the latest logs"));
    }

    /// noevia#4085: a task a reply starts carries the caller's trigger, so only a person's may load a model.
    #[tokio::test]
    async fn a_task_started_by_a_reply_carries_the_callers_trigger() {
        for trigger in ["manual", "service"] {
            let tmp = tempfile::tempdir().expect("dir");
            let store = Arc::new(server_agents::Store::open(tmp.path()).expect("store"));
            store
                .put_admin(&server_agents::Admin {
                    enabled: true,
                    global_token_cap: 300_000,
                    allowed_users: vec!["user-a".to_owned()],
                    task_tools_enabled: false,
                })
                .expect("admin");
            let svc = crate::agents_runner::Service::new(
                Arc::clone(&store),
                None,
                crate::agents_runner::Timing::default(),
                Arc::new(|| 0),
                None,
            );
            let body = Body::from(json!({ "text": "check the disks" }).to_string());
            let answered = feed_reply_as(
                Some(tmp.path().to_path_buf()),
                svc,
                "user-a".into(),
                body,
                trigger,
                Role::Admin,
                "high",
            )
            .await;
            assert!(answered.is_ok_and(|r| r.status().is_success()), "{trigger}");
            let runs = store.runs("user-a", None, None, 10).expect("runs");
            assert_eq!(runs.len(), 1, "{trigger}");
            assert_eq!(runs[0].trigger, trigger);
        }
    }

    /// An engine that never answers: a run stays where it asks for the loaded models, before it
    /// writes a state or a `model.complete`.
    struct HoldingEngine {
        asked: tokio::sync::Notify,
    }

    impl crate::agents_runner::Engine for HoldingEngine {
        fn models(&self) -> crate::agents_runner::BoxFut<'_, Option<Vec<Value>>> {
            self.asked.notify_one();
            Box::pin(std::future::pending())
        }
        fn complete(
            &self,
            _body: Value,
            _timeout: std::time::Duration,
        ) -> crate::agents_runner::BoxFut<'_, Result<Value, ()>> {
            Box::pin(std::future::pending())
        }
    }

    #[tokio::test]
    async fn feed_reply_enforces_always_ask_schedules_channel_isolation_and_steering() {
        let tmp = tempfile::tempdir().expect("dir");
        let dir = Some(tmp.path().to_path_buf());
        let store = Arc::new(server_agents::Store::open(tmp.path()).expect("store"));
        store
            .put_admin(&server_agents::Admin {
                enabled: true,
                global_token_cap: 300_000,
                allowed_users: vec!["user-a".to_owned(), "user-b".to_owned()],
                task_tools_enabled: false,
            })
            .expect("admin");
        let ops = store
            .create_channel_with(
                "user-a",
                "ops",
                "Storage and uptime only.",
                1_700_000_000_000,
            )
            .expect("ops");
        let fin = store
            .create_channel_with("user-a", "finance", "Budgets only.", 1_700_000_000_001)
            .expect("finance");
        let _ops_b = store
            .create_channel_with("user-b", "ops", "User B ops.", 1_700_000_000_002)
            .expect("user-b ops");
        let engine = Arc::new(HoldingEngine {
            asked: tokio::sync::Notify::new(),
        });
        let svc = crate::agents_runner::Service::new(
            Arc::clone(&store),
            Some(Arc::clone(&engine) as Arc<dyn crate::agents_runner::Engine>),
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            None,
        );

        // Rule (b): Seed an EXISTING brief schedule first; verify feed_reply leaves it UNCHANGED,
        // formats local time (not UTC), and Confirm upserts it (never 409 brief_exists) + blocks replay (409).
        schedules::create(
            tmp.path(),
            "user-a",
            &schedules::Input {
                kind: agent_schedule::Kind::Brief,
                title: None,
                prompt: None,
                rule: "0 9 * * *".to_owned(),
                timezone: "America/New_York".to_owned(),
                enabled: true,
                origin: "api",
            },
            1_700_000_000_000,
        )
        .expect("seed existing brief");

        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "Move my brief to weekdays at 7am", "timezone": "America/New_York" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["action"], "schedule_proposal");
        assert_eq!(v["needsConfirmation"], true);
        assert_eq!(v["proposal"]["rule"], "0 7 * * 1-5");
        assert_eq!(v["proposal"]["timezone"], "America/New_York");
        assert_eq!(v["proposal"]["status"], "pending");
        let conf_str = v["proposal"]["localConfirmation"].as_str().unwrap();
        assert!(
            conf_str.contains("7:00 AM"),
            "proposal must show friendly local time: {conf_str}"
        );
        assert!(
            !conf_str.contains("(UTC)"),
            "America/New_York proposal must not show (UTC): {conf_str}"
        );
        let prop_id = v["proposalId"].as_str().unwrap().to_owned();
        // Existing brief MUST remain untouched before confirm!
        let before = schedules::get(tmp.path(), "user-a", schedules::BRIEF_ID, 1_700_000_000_010)
            .expect("brief");
        assert_eq!(
            before.rule, "0 9 * * *",
            "feed_reply must NEVER mutate existing brief before confirm"
        );

        // Cross-user confirm/cancel MUST return 404 and leave proposal pending
        let (st, _) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-b".into(),
                prop_id.clone(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 404, "user-b must not confirm user-a proposal");
        let (st, _) = decode(
            feed_proposal_cancel(
                Arc::clone(&svc),
                "user-b".into(),
                prop_id.clone(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 404, "user-b must not cancel user-a proposal");

        // Confirm by owner upserts the existing brief (NO 409 brief_exists!)
        let (st, v) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                prop_id.clone(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "brief confirm must upsert existing brief: {v}");
        assert_eq!(v["status"], "confirmed");
        let after = schedules::get(tmp.path(), "user-a", schedules::BRIEF_ID, 1_700_000_000_020)
            .expect("updated brief");
        assert_eq!(after.rule, "0 7 * * 1-5");
        assert_eq!(after.timezone, "America/New_York");

        // Replay confirm or cancel MUST return 409
        let (st, v) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                prop_id.clone(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 409, "replayed confirm must return 409: {v}");
        let (st, v) = decode(
            feed_proposal_cancel(
                Arc::clone(&svc),
                "user-a".into(),
                prop_id.clone(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 409, "cancel after confirm must return 409: {v}");

        // Channel isolation for schedules: brief edit inside #ops refused (400), task schedule inside #ops binds to #ops (and handles >80 char prompt!)
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "Move my brief to weekdays at 8am", "channel": "ops", "timezone": "America/New_York" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 400,
            "brief schedule change inside isolated #ops must be refused: {v}"
        );
        assert_eq!(v["code"], "brief_global_only");

        let long_task = "weekdays at 8am, verify all synthetic backup snapshots across primary and secondary storage pools and write a detailed health summary for ops review";
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(
                    json!({ "text": long_task, "channel": "ops", "timezone": "America/New_York" })
                        .to_string(),
                ),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        let task_prop_id = v["proposalId"].as_str().unwrap().to_owned();
        let (st, v) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                task_prop_id.clone(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 200,
            "long task proposal confirm must succeed via title_from: {v}"
        );
        assert_eq!(
            v["schedule"]["channel"], "ops",
            "schedule created inside #ops must bind to #ops"
        );

        // Cancel lifecycle persists and blocks replay
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "every Monday at 9am, check synthetic certs", "timezone": "America/New_York" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        let cancel_prop_id = v["proposalId"].as_str().unwrap().to_owned();
        let (st, v) = decode(
            feed_proposal_cancel(
                Arc::clone(&svc),
                "user-a".into(),
                cancel_prop_id.clone(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["status"], "cancelled");
        let (st, _) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                cancel_prop_id,
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 409, "confirm after cancel must return 409");

        // Rule (a): #finance active, #ops idle: a reply in #ops mentioning #finance with a steer cue MUST NOT steer #finance!
        // Because maxConcurrentRuns=1, attempting a new #ops task returns 409 busy (never 200 steer on #finance!).
        let (fin_run_id, _) = store
            .create_run_with(
                "user-a",
                "task",
                "manual",
                "finance",
                "Active finance run",
                1_700_000_000_100,
                true,
                false,
            )
            .unwrap()
            .unwrap();
        store
            .set_state("user-a", &fin_run_id, "running", None, 1_700_000_000_105)
            .unwrap();
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "Actually focus on #finance quarterly numbers", "channel": "ops" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 409, "reply in idle #ops must attempt a new task (409 busy), NEVER steer active #finance: {v}");
        assert_eq!(v["code"], "busy");
        assert!(
            store
                .list_channel_steers("user-a", "finance", None)
                .unwrap()
                .is_empty(),
            "#ops reply must NEVER steer #finance"
        );
        store
            .finish("user-a", &fin_run_id, "done", None, 1_700_000_000_110)
            .unwrap();

        // Now start a task in #ops (even mentioning #finance in text -> strictly stays in #ops)
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(
                    json!({ "text": "Check #finance notes from ops", "channel": "ops" })
                        .to_string(),
                ),
            )
            .await,
        )
        .await;
        assert_eq!(st, 202, "{v}");
        assert_eq!(v["action"], "task");
        assert_eq!(v["channel"], "ops");
        // From here on the run is held in the engine and writes nothing more. The limit only ends a
        // broken test.
        tokio::time::timeout(std::time::Duration::from_secs(30), engine.asked.notified())
            .await
            .expect("the run must ask the engine");

        // Mark #ops run as running (before model.complete tool.started -> active & steerable, not supersedable)
        let ops_active_id = v["runId"].as_str().unwrap().to_owned();
        store
            .set_state("user-a", &ops_active_id, "running", None, 1_700_000_000_150)
            .unwrap();

        // Rule (a): Now #ops has an active run. An Everything reply WITHOUT #ops mention (even with "actually")
        // MUST NOT steer #ops (attempts unscoped task -> 409 busy, zero steers on #ops)!
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "Actually summarize unread notes" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 409,
            "Everything reply without #ops mention must NOT steer #ops: {v}"
        );
        assert_eq!(v["code"], "busy");
        assert!(
            store
                .list_channel_steers("user-a", "ops", None)
                .unwrap()
                .is_empty(),
            "unmentioned Everything reply must not steer #ops"
        );

        // Rule (a) + Nit 1: Explicit #ops mention in Everything (even after non-channel #123!) DOES steer #ops with real worker_lane!
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(
                    json!({ "text": "Check issue #123 in #ops actually focus on NVMe first" })
                        .to_string(),
                ),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["action"], "steer");
        assert_eq!(v["steerable"], true);
        assert_eq!(v["channel"], "ops");
        let ops_steers = store
            .list_channel_steers("user-a", "ops", Some(&ops_active_id))
            .unwrap();
        assert_eq!(ops_steers.len(), 1);
        assert_eq!(
            ops_steers[0].worker_lane, ops.worker_lane,
            "must use real Channel worker_lane"
        );
        assert!(store
            .list_channel_steers("user-a", "finance", None)
            .unwrap()
            .is_empty());

        // Finding #1 honesty: once model.complete tool.started is logged, steering returns steer_unavailable (no fake queued!)
        store
            .set_state("user-a", &ops_active_id, "running", None, 1_700_000_000_200)
            .unwrap();
        store
            .append_event(
                "user-a",
                &ops_active_id,
                1_700_000_000_210,
                server_agents::NewEvent {
                    event: "tool.started",
                    step: None,
                    tool: Some("model.complete"),
                    arg: Some("m1"),
                    ok: None,
                },
            )
            .unwrap();
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(
                    json!({ "text": "Actually check RAM too", "channel": "ops" }).to_string(),
                ),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["action"], "steer_unavailable");
        assert_eq!(v["steerable"], false);
        assert_eq!(
            store
                .list_channel_steers("user-a", "ops", Some(&ops_active_id))
                .unwrap()
                .len(),
            1,
            "must NOT queue unreachable steer"
        );

        // Rule (d): user-b with own #ops channel calling feed_messages sees ZERO of user-a's messages
        let (st, v_b) = decode(
            feed_messages(
                Arc::clone(&svc),
                "user-b".into(),
                vec![("channel".into(), "ops".into())],
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v_b}");
        assert!(
            v_b["messages"].as_array().unwrap().is_empty(),
            "user-b #ops must not see user-a #ops messages"
        );
        let (st, v_b_ev) =
            decode(feed_messages(Arc::clone(&svc), "user-b".into(), vec![]).await).await;
        assert_eq!(st, 200, "{v_b_ev}");
        assert!(
            v_b_ev["messages"].as_array().unwrap().is_empty(),
            "user-b Everything must not see user-a messages"
        );

        // Cross-user channel isolation & reserved-slug rejection
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-b".into(),
                Body::from(
                    json!({ "text": "Sneak into finance", "channel": "finance" }).to_string(),
                ),
            )
            .await,
        )
        .await;
        assert_eq!(st, 404, "another user's channel must return 404: {v}");
        assert_eq!(v["code"], "channel_not_found");

        let (st, v) = decode(
            feed_reply(
                dir,
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "Try reserved", "channel": "brief" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 400, "reserved channel must return 400: {v}");
        assert_eq!(v["code"], "bad_channel");
        let _ = fin;
    }

    /// noevia#4085: deleting a channel ends its queued run and leaves every other run alone.
    #[tokio::test]
    async fn deleting_a_channel_cancels_and_archives_its_runs() {
        let tmp = tempfile::tempdir().expect("dir");
        let store = Arc::new(server_agents::Store::open(tmp.path()).expect("store"));
        let svc = crate::agents_runner::Service::new(
            Arc::clone(&store),
            None,
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            None,
        );
        let ops = store
            .create_channel_with("user-a", "ops", "User A ops.", 1_700_000_000_000)
            .expect("ops a");
        store
            .create_channel_with("user-b", "ops", "User B ops.", 1_700_000_000_001)
            .unwrap();
        let queue = |user: &str, channel: &str| {
            store
                .create_run(user, "task", "manual", channel, "QA run", 1_700_000_000_100)
                .expect("store")
                .expect("admitted")
        };
        let mine = queue("user-a", "ops");
        // One run at a time per deployment: end each before the next is queued, then reopen it.
        store
            .finish("user-a", &mine, "done", None, 1_700_000_000_150)
            .expect("finish");
        let other_user = queue("user-b", "ops");
        store
            .finish("user-b", &other_user, "done", None, 1_700_000_000_160)
            .expect("finish");
        let queued = queue("user-a", "ops");

        let (st, v) = decode(
            channels_delete(
                Some(tmp.path().to_path_buf()),
                Arc::clone(&svc),
                "user-a".into(),
                ops.id.clone(),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");

        let run = store.run("user-a", &queued).expect("run").expect("kept");
        assert_eq!(
            (run.state.as_str(), run.error_code.as_deref(), run.archived),
            ("cancelled", Some("channel-deleted"), true)
        );
        assert!(store.active_runs(None).expect("active").is_empty());
        for (user, id) in [("user-a", &mine), ("user-b", &other_user)] {
            let ended = store.run(user, id).expect("run").expect("kept");
            assert_eq!(
                (ended.state.as_str(), ended.archived),
                ("done", false),
                "{user}"
            );
        }
    }

    #[tokio::test]
    async fn channel_delete_cleans_schedules_confirm_ignores_tampered_body_and_dst_fires_at_local_time(
    ) {
        let tmp = tempfile::tempdir().expect("dir");
        let dir = Some(tmp.path().to_path_buf());
        let store = Arc::new(server_agents::Store::open(tmp.path()).expect("store"));
        store
            .put_admin(&server_agents::Admin {
                enabled: true,
                global_token_cap: 300_000,
                allowed_users: vec!["user-a".to_owned(), "user-b".to_owned()],
                task_tools_enabled: false,
            })
            .expect("admin");
        let ops_a = store
            .create_channel_with("user-a", "ops", "User A ops.", 1_700_000_000_000)
            .expect("ops a");
        let ops_b = store
            .create_channel_with("user-b", "ops", "User B ops.", 1_700_000_000_001)
            .unwrap();
        let svc = crate::agents_runner::Service::new(
            Arc::clone(&store),
            None,
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            None,
        );

        // 1. Timezone validation: explicit invalid zone returns 400 bad_timezone; invalid timezone does NOT mask valid clientTimeZone; padded zone is trimmed.
        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "Move my brief to weekdays at 7am", "timezone": "Mars/Olympus" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 400,
            "explicit invalid timezone on schedule proposal must return 400: {v}"
        );
        assert_eq!(v["code"], "bad_timezone");

        let (st, v) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(
                    json!({
                        "text": "Move my brief to weekdays at 7am",
                        "timezone": "Mars/Olympus",
                        "clientTimeZone": "  America/New_York  "
                    })
                    .to_string(),
                ),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 200,
            "invalid timezone must not mask valid clientTimeZone: {v}"
        );
        assert_eq!(
            v["proposal"]["timezone"], "America/New_York",
            "stored timezone must be trimmed"
        );
        let brief_prop_id = v["proposalId"].as_str().unwrap().to_owned();

        // 2. Confirm with TAMPERED body fields: server MUST execute the STORED proposal, ignoring client fields!
        let (st, v) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                brief_prop_id,
                Body::from(
                    json!({
                        "kind": "task",
                        "rule": "*/5 * * * *",
                        "timezone": "UTC",
                        "prompt": "tampered prompt"
                    })
                    .to_string(),
                ),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(
            v["schedule"]["kind"], "brief",
            "tampered kind must be ignored"
        );
        assert_eq!(
            v["schedule"]["rule"], "0 7 * * 1-5",
            "tampered rule must be ignored"
        );
        assert_eq!(
            v["schedule"]["timezone"], "America/New_York",
            "tampered timezone must be ignored"
        );

        // 3. DST end-to-end: 0 7 * * 1-5 in America/New_York fires at 12:00Z in EST (winter) and 11:00Z in EDT (summer)!
        let ms = |iso: &str| {
            chrono::DateTime::parse_from_rfc3339(iso)
                .unwrap()
                .timestamp_millis()
        };
        let mut fired = std::collections::HashMap::new();
        // Winter EST (Wed 2026-12-16): 7:00 AM EST == 12:00Z (not 11:00Z)
        let est_early = schedules::try_tick_since(
            tmp.path(),
            ms("2026-12-16T10:59:00Z"),
            ms("2026-12-16T11:01:00Z"),
            &mut fired,
            |_| false,
        )
        .unwrap();
        assert!(est_early.is_empty(), "7am EST must not fire at 11:00Z");
        let est_due = schedules::try_tick_since(
            tmp.path(),
            ms("2026-12-16T11:59:00Z"),
            ms("2026-12-16T12:01:00Z"),
            &mut fired,
            |_| false,
        )
        .unwrap();
        assert_eq!(est_due.len(), 1, "7am EST must fire at 12:00Z");
        assert_eq!(est_due[0].kind, "brief");
        // Summer EDT (Wed 2026-07-15): 7:00 AM EDT == 11:00Z (not 12:00Z)
        let edt_due = schedules::try_tick_since(
            tmp.path(),
            ms("2026-07-15T10:59:00Z"),
            ms("2026-07-15T11:01:00Z"),
            &mut fired,
            |_| false,
        )
        .unwrap();
        assert_eq!(edt_due.len(), 1, "7am EDT must fire at 11:00Z");
        assert_eq!(edt_due[0].kind, "brief");

        // 4. Deleting #ops removes user-a's #ops schedules (leaving user-a's brief and user-b's #ops schedules untouched!)
        let (st, va) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "weekdays at 8am, check ops pool", "channel": "ops", "timezone": "America/New_York" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{va}");
        let (st, va_c) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                va["proposalId"].as_str().unwrap().into(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{va_c}");
        assert_eq!(va_c["schedule"]["channel"], "ops");
        assert_eq!(va_c["schedule"]["channelId"], ops_a.id);

        // Seed user-b's #ops schedule too
        let (st, vb) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-b".into(),
                Body::from(json!({ "text": "weekdays at 8am, check user-b ops", "channel": "ops", "timezone": "America/New_York" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{vb}");
        let (st, vb_c) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-b".into(),
                vb["proposalId"].as_str().unwrap().into(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{vb_c}");
        assert_eq!(vb_c["schedule"]["channelId"], ops_b.id);

        // Also seed user-a's #finance channel schedule and an unscoped "tasks" schedule to ensure
        // deleting #ops removes ONLY #ops (killing a mutant that wipes all non-brief schedules for user-a).
        let fin_a = store
            .create_channel_with("user-a", "finance", "Track invoices", 1_700_000_000_003)
            .unwrap();
        let (st, vfin) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "weekdays at 9am, check invoices", "channel": "finance", "timezone": "America/New_York" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{vfin}");
        let (st, vfin_c) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                vfin["proposalId"].as_str().unwrap().into(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{vfin_c}");
        assert_eq!(vfin_c["schedule"]["channel"], "finance");
        assert_eq!(vfin_c["schedule"]["channelId"], fin_a.id);

        let (st, vgen) = decode(
            feed_reply(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                Body::from(json!({ "text": "every day at 10am, run general cleanup", "timezone": "America/New_York" }).to_string()),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{vgen}");
        let (st, vgen_c) = decode(
            feed_proposal_confirm(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                vgen["proposalId"].as_str().unwrap().into(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{vgen_c}");
        assert!(
            vgen_c["schedule"].get("channel").is_none() || vgen_c["schedule"]["channel"].is_null()
        );

        // Delete user-a's #ops channel via channels_delete
        let (st, vd) = decode(
            channels_delete(
                dir.clone(),
                Arc::clone(&svc),
                "user-a".into(),
                ops_a.id.clone(),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{vd}");
        let a_scheds = schedules::list(tmp.path(), "user-a", 1_700_000_000_100).unwrap();
        assert_eq!(
            a_scheds.len(),
            3,
            "user-a must keep brief, #finance, and unscoped task after deleting #ops: {a_scheds:?}"
        );
        assert!(
            a_scheds.iter().any(|s| s.kind == "brief"),
            "user-a global brief must remain"
        );
        assert!(
            a_scheds
                .iter()
                .any(|s| s.channel.as_deref() == Some("finance")
                    && s.channel_id.as_deref() == Some(fin_a.id.as_str())),
            "user-a #finance schedule must remain untouched"
        );
        assert!(
            a_scheds
                .iter()
                .any(|s| s.kind == "task" && s.channel.is_none()),
            "user-a unscoped task schedule must remain untouched"
        );
        assert!(
            !a_scheds.iter().any(|s| s.channel.as_deref() == Some("ops")
                || s.channel_id.as_deref() == Some(ops_a.id.as_str())),
            "user-a #ops schedule must be removed"
        );
        let b_scheds = schedules::list(tmp.path(), "user-b", 1_700_000_000_100).unwrap();
        assert_eq!(
            b_scheds.len(),
            1,
            "user-b's #ops schedule must remain untouched"
        );
        assert_eq!(b_scheds[0].channel.as_deref(), Some("ops"));
    }

    #[tokio::test]
    async fn d6_outputs_steer_and_redaction_enforce_ownership_traversal_no_inline_html_cutoff_and_diary(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(server_agents::Store::open(tmp.path()).unwrap());
        let _ = store.update_admin(|a| {
            a.enabled = true;
            a.allowed_users.push("user-a".to_owned());
            a.allowed_users.push("user-b".to_owned());
        });
        let ops_a = store
            .create_channel_with("user-a", "ops", "Ops only", 1_700_000_000_000)
            .unwrap();
        let svc = Service::new(
            Arc::clone(&store),
            None,
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            Some(tmp.path().join("agents.lock")),
        );

        let (run_id, _) = store
            .create_run_with(
                "user-a",
                "task",
                "manual",
                "ops",
                "Inspect NVMe pool",
                1_700_000_000_010,
                false,
                false,
            )
            .unwrap()
            .unwrap();
        svc.save_task_spec(
            &run_id,
            &crate::agents_runner::TaskSpec {
                reply_scope: None,
                prompt: "Inspect NVMe pool".to_owned(),
                harness: "auto".to_owned(),
                effort: "medium".to_owned(),
                approval: "ask".to_owned(),
                client_sent_at: None,
                time_zone: None,
                channel: Some("ops".to_owned()),
                channel_context: Some(crate::agents_runner::ChannelContext {
                    channel_id: ops_a.id.clone(),
                    project_id: ops_a.project_id.clone(),
                    memory_namespace: ops_a.memory_namespace.clone(),
                    worker_lane: ops_a.worker_lane.clone(),
                    persona_prompt: ops_a.persona_prompt.clone(),
                }),
            },
        );
        store
            .set_state("user-a", &run_id, "running", None, 1_700_000_000_020)
            .unwrap();
        svc.save_run_output(
            &run_id,
            "report.md",
            "NVMe Report",
            "# NVMe Report\n\nAll drives healthy.\n",
            1_700_000_000_030,
        )
        .expect("persist report.md");

        // Record a secret-bearing tool call AND a Diary-touching tool call
        store
            .append_event(
                "user-a",
                &run_id,
                1_700_000_000_040,
                server_agents::NewEvent {
                    event: "tool.started",
                    step: None,
                    tool: Some("http.get"),
                    arg: Some("{\"url\":\"https://api.example.com/v1/items?token=raw_bearer_secret_42\",\"api_key\":\"sk-proj-secret123456\",\"token\":\"ghp_abc1234567890\"}"),
                    ok: None,
                },
            )
            .unwrap();
        store
            .append_event(
                "user-a",
                &run_id,
                1_700_000_000_045,
                server_agents::NewEvent {
                    event: "tool.completed",
                    step: None,
                    tool: Some("http.get"),
                    arg: None,
                    ok: Some(true),
                },
            )
            .unwrap();
        store
            .append_event(
                "user-a",
                &run_id,
                1_700_000_000_050,
                server_agents::NewEvent {
                    event: "tool.started",
                    step: None,
                    tool: Some("diary.read"),
                    arg: Some("/var/lib/noevia-diary/entries/2026-12-15.md private thought"),
                    ok: None,
                },
            )
            .unwrap();
        store
            .append_event(
                "user-a",
                &run_id,
                1_700_000_000_055,
                server_agents::NewEvent {
                    event: "tool.completed",
                    step: None,
                    tool: Some("diary.read"),
                    arg: Some("private reflection text"),
                    ok: Some(true),
                },
            )
            .unwrap();

        // 1. Cross-user 404 on ALL new routes + detail
        let (st, _) = decode(run(Arc::clone(&svc), "user-b".into(), run_id.clone()).await).await;
        assert_eq!(st, 404, "cross-user GET /runs/{{id}} must return 404");
        let (st, _) =
            decode(run_outputs_list(Arc::clone(&svc), "user-b".into(), run_id.clone()).await).await;
        assert_eq!(
            st, 404,
            "cross-user GET /runs/{{id}}/outputs must return 404"
        );
        let (st, _) = decode(
            run_output_download(
                Arc::clone(&svc),
                "user-b".into(),
                run_id.clone(),
                "report.md".into(),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 404,
            "cross-user GET /runs/{{id}}/outputs/report.md must return 404"
        );
        let (st, _) = decode(
            run_output_download(
                Arc::clone(&svc),
                "user-b".into(),
                run_id.clone(),
                "../task.json".into(),
            )
            .await,
        )
        .await;
        assert_eq!(st, 404, "cross-user traversal probe must STILL return 404");
        let (st, _) = decode(
            run_steer(
                Arc::clone(&svc),
                "user-b".into(),
                run_id.clone(),
                Body::from(r#"{"text":"hijack"}"#),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 404,
            "cross-user POST /runs/{{id}}/steer must return 404"
        );
        // Cross-user steer with EMPTY body {} MUST return 404 (ownership before body validation), never 400.
        let (st, _) = decode(
            run_steer(
                Arc::clone(&svc),
                "user-b".into(),
                run_id.clone(),
                Body::from("{}"),
            )
            .await,
        )
        .await;
        assert_eq!(
            st, 404,
            "cross-user POST /runs/{{id}}/steer with empty body must return 404, not 400"
        );

        // 2. Owner path traversal & non-allowlisted / HTML / SVG names -> 400 bad_output_name
        for bad_name in [
            "../task.json",
            "..%2Ftask.json",
            "index.html",
            "xss.svg",
            "notes.md",
        ] {
            let (st, v) = decode(
                run_output_download(
                    Arc::clone(&svc),
                    "user-a".into(),
                    run_id.clone(),
                    bad_name.into(),
                )
                .await,
            )
            .await;
            assert_eq!(
                st, 400,
                "owner bad output name {bad_name} must be rejected: {v}"
            );
            assert_eq!(v["code"], "bad_output_name");
        }

        // 3. Owner download headers: attachment, nosniff, sandbox CSP, never inline HTML/SVG
        let dl_resp = run_output_download(
            Arc::clone(&svc),
            "user-a".into(),
            run_id.clone(),
            "report.md".into(),
        )
        .await
        .unwrap();
        assert_eq!(dl_resp.status(), StatusCode::OK);
        let ct = dl_resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(ct, "text/markdown; charset=utf-8");
        assert!(!ct.contains("html") && !ct.contains("svg"));
        let disp = dl_resp
            .headers()
            .get(axum::http::header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(disp, "attachment; filename=\"report.md\"");
        let nosniff = dl_resp
            .headers()
            .get(axum::http::header::X_CONTENT_TYPE_OPTIONS)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(nosniff, "nosniff");
        let csp = dl_resp
            .headers()
            .get(axum::http::header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(csp.contains("sandbox"));
        let cc = dl_resp
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(cc, "no-store");

        // 4. Owner GET /runs/{{id}}: redaction + Diary (hidden) + outputs + steerable=true
        let (st, detail) =
            decode(run(Arc::clone(&svc), "user-a".into(), run_id.clone()).await).await;
        assert_eq!(st, 200, "{detail}");
        let raw_detail = detail.to_string();
        for forbidden in [
            "raw_bearer_secret_42",
            "sk-proj-secret123456",
            "ghp_abc1234567890",
            "/var/lib/noevia-diary",
            "private thought",
            "private reflection",
        ] {
            assert!(
                !raw_detail.contains(forbidden),
                "detail leaked sensitive text {forbidden}: {raw_detail}"
            );
        }
        let first_tool_arg = detail["tools"][0]["arg"].as_str().unwrap_or("");
        assert!(
            first_tool_arg.contains(r#""[2 hidden fields]":"[hidden]""#),
            "non-allowlisted keys must collapse into [N hidden fields]: {first_tool_arg}"
        );
        assert!(
            !first_tool_arg.contains("api_key") && !first_tool_arg.contains("token"),
            "non-allowlisted key names must not appear: {first_tool_arg}"
        );
        assert!(
            first_tool_arg.contains(r#""url":"https://api.example.com/v1/items""#),
            "allowlisted URL must keep safe path only: {first_tool_arg}"
        );
        assert!(
            raw_detail.contains("Diary (hidden)"),
            "Diary touch must render Diary (hidden): {raw_detail}"
        );
        assert_eq!(detail["steerable"], true);
        assert_eq!(detail["outputs"].as_array().unwrap().len(), 1);
        assert_eq!(detail["outputs"][0]["name"], "report.md");

        // 5. Steer route: succeeds while steerable using real worker_lane, refuses honestly past cutoff
        let (st, vs1) = decode(
            run_steer(
                Arc::clone(&svc),
                "user-a".into(),
                run_id.clone(),
                Body::from(r#"{"text":"Check drive 0 first"}"#),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{vs1}");
        assert_eq!(vs1["steerable"], true);
        let stored = store
            .list_channel_steers("user-a", "ops", Some(&run_id))
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].worker_lane, ops_a.worker_lane);

        // Close steer window atomically (simulate runner starting model.complete)
        let taken = store
            .take_pending_channel_steers_and_close_window(
                "user-a",
                "ops",
                &ops_a.worker_lane,
                &run_id,
                "synth-model",
                1_700_000_000_060,
            )
            .unwrap();
        assert_eq!(taken.len(), 1);

        let (st, vs2) = decode(
            run_steer(
                Arc::clone(&svc),
                "user-a".into(),
                run_id.clone(),
                Body::from(r#"{"text":"Too late"}"#),
            )
            .await,
        )
        .await;
        assert_eq!(st, 200, "{vs2}");
        assert_eq!(vs2["steerable"], false);
        assert_eq!(vs2["reason"], "past_steerable_point");
        assert_eq!(
            store
                .list_channel_steers("user-a", "ops", Some(&run_id))
                .unwrap()
                .len(),
            1,
            "refused steer must not be queued"
        );

        let (st, detail_after) =
            decode(run(Arc::clone(&svc), "user-a".into(), run_id.clone()).await).await;
        assert_eq!(st, 200);
        assert_eq!(detail_after["steerable"], false);

        // 6. Owner steer > MAX_STEER_CHARS (2048) returns 400 bad_text
        let too_long =
            serde_json::json!({ "text": "x".repeat(crate::agents_runner::MAX_STEER_CHARS + 1) })
                .to_string();
        let (st, v_long) = decode(
            run_steer(
                Arc::clone(&svc),
                "user-a".into(),
                run_id.clone(),
                Body::from(too_long),
            )
            .await,
        )
        .await;
        assert_eq!(st, 400, "steer over 2048 chars must return 400: {v_long}");
        assert_eq!(v_long["code"], "bad_text");

        // 7. Direct steer wrote channel.steer audit entries for both queued and past_steerable_point
        let entries = store.audit_entries("user-a", None, 50).unwrap();
        let steer_audits: Vec<_> = entries
            .iter()
            .filter(|e| e.action == "channel.steer" && e.run_id.as_deref() == Some(run_id.as_str()))
            .collect();
        assert!(
            steer_audits.iter().any(|e| e.outcome == "queued"
                && e.target.as_deref() == Some(ops_a.worker_lane.as_str())),
            "missing channel.steer queued audit entry: {steer_audits:?}"
        );
        assert!(
            steer_audits
                .iter()
                .any(|e| e.outcome == "past_steerable_point"
                    && e.target.as_deref() == Some(ops_a.worker_lane.as_str())),
            "missing channel.steer past_steerable_point audit entry: {steer_audits:?}"
        );

        // 8. list_attachments_meta skips symlinks (LOW 8)
        #[cfg(unix)]
        {
            let att_dir = svc.attachments_dir(&run_id);
            std::fs::create_dir_all(&att_dir).unwrap();
            std::fs::write(att_dir.join("real.txt"), b"hello").unwrap();
            let task_path = svc
                .attachments_dir(&run_id)
                .parent()
                .unwrap()
                .join("task.json");
            std::fs::write(&task_path, br#"{"secret":true}"#).unwrap();
            std::os::unix::fs::symlink(&task_path, att_dir.join("link.txt")).unwrap();
            let listed = list_attachments_meta(&svc, &run_id);
            assert_eq!(
                listed.len(),
                1,
                "list_attachments_meta must skip symlinks: {listed:?}"
            );
            assert_eq!(listed[0]["name"], "real.txt");
            assert_eq!(listed[0]["bytes"], 5);
        }
    }

    #[test]
    fn d6_tool_arg_redaction_matches_shared_vectors() {
        let raw_json =
            include_str!("../../../../core/contracts/tool-arg-redaction.v1.vectors.json");
        let doc: Value = serde_json::from_str(raw_json).expect("valid shared vector json");
        let vectors = doc["vectors"].as_array().expect("vectors array");
        assert!(vectors.len() >= 20, "expected >= 20 shared vectors");
        for v in vectors {
            let id = v["id"].as_str().unwrap();
            let tool_owned: Option<String> =
                if let Some(rep) = v.get("toolRepeat").and_then(Value::as_object) {
                    let prefix = rep["prefix"].as_str().unwrap();
                    let fill_char = rep["fillChar"].as_str().unwrap();
                    let fill_count = usize::try_from(rep["fillCount"].as_u64().unwrap()).unwrap();
                    let suffix = rep["suffix"].as_str().unwrap();
                    Some(format!("{prefix}{}{suffix}", fill_char.repeat(fill_count)))
                } else {
                    v.get("tool").and_then(Value::as_str).map(str::to_owned)
                };
            let tool = tool_owned.as_deref();
            let arg_owned: Option<String> =
                if let Some(rep) = v.get("argRepeat").and_then(Value::as_object) {
                    let prefix = rep["prefix"].as_str().unwrap();
                    let fill_char = rep["fillChar"].as_str().unwrap();
                    let fill_count = usize::try_from(rep["fillCount"].as_u64().unwrap()).unwrap();
                    let suffix = rep["suffix"].as_str().unwrap();
                    Some(format!("{prefix}{}{suffix}", fill_char.repeat(fill_count)))
                } else {
                    v.get("arg").and_then(Value::as_str).map(str::to_owned)
                };
            let (got_tool, got_arg, got_diary) = redact_tool_entry(tool, arg_owned.as_deref());
            assert_eq!(
                got_tool.as_deref(),
                v["expectedTool"].as_str(),
                "[{id}] tool mismatch"
            );
            assert_eq!(
                got_arg.as_deref(),
                v["expectedArg"].as_str(),
                "[{id}] arg mismatch"
            );
            assert_eq!(
                got_diary,
                v["expectedDiaryHidden"].as_bool().unwrap(),
                "[{id}] diaryHidden mismatch"
            );
            if let Some(forbidden) = v.get("mustNotContain").and_then(Value::as_array) {
                for f in forbidden {
                    let needle = f.as_str().unwrap();
                    assert!(
                        !got_tool.as_deref().unwrap_or("").contains(needle),
                        "[{id}] tool leaked {needle}: {got_tool:?}"
                    );
                    assert!(
                        !got_arg.as_deref().unwrap_or("").contains(needle),
                        "[{id}] arg leaked {needle}: {got_arg:?}"
                    );
                }
            }
            // Fixed-point idempotency check: f(f(x)) == f(x)
            let (again_tool, again_arg, again_diary) =
                redact_tool_entry(got_tool.as_deref(), got_arg.as_deref());
            assert_eq!(again_tool, got_tool, "[{id}] fixed-point tool mismatch");
            assert_eq!(again_arg, got_arg, "[{id}] fixed-point arg mismatch");
            assert_eq!(
                again_diary, got_diary,
                "[{id}] fixed-point diaryHidden mismatch"
            );
        }
    }

    #[test]
    fn d6_tools_pairing_hides_and_closes_when_either_started_or_completed_touches_diary() {
        let evs = vec![
            server_agents::Event {
                seq: 1,
                at: 100,
                event: "tool.started".to_owned(),
                step: None,
                tool: Some("fs.read".to_owned()),
                arg: Some(r#"{"path":"/tmp/ok.txt"}"#.to_owned()),
                ok: None,
            },
            server_agents::Event {
                seq: 2,
                at: 105,
                event: "tool.completed".to_owned(),
                step: None,
                tool: Some("fs.read".to_owned()),
                arg: Some(r#"{"path":"/var/lib/noevia-diary/entries/1.md"}"#.to_owned()),
                ok: Some(true),
            },
            server_agents::Event {
                seq: 3,
                at: 200,
                event: "tool.started".to_owned(),
                step: None,
                tool: Some("fs.read".to_owned()),
                arg: Some(r#"{"path":"/var/lib/noevia-diary/entries/2.md"}"#.to_owned()),
                ok: None,
            },
            server_agents::Event {
                seq: 4,
                at: 205,
                event: "tool.completed".to_owned(),
                step: None,
                tool: Some("fs.read".to_owned()),
                arg: Some(r#"{"status":"ok"}"#.to_owned()),
                ok: Some(true),
            },
        ];
        let rows = tools(&evs);
        assert_eq!(rows.len(), 2, "both pairs must close into 2 rows: {rows:?}");
        for row in &rows {
            assert_eq!(row["tool"], "Diary (hidden)");
            assert_eq!(row["arg"], "Diary (hidden)");
            assert_eq!(row["diaryHidden"], true);
            assert_eq!(row["ok"], true, "completed event must close started row");
        }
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
    let (Some(key), Some(proxy_url)) =
        (load_browser_egress_grant_key(), browser_egress_proxy_url())
    else {
        return;
    };
    let now_u64 = u64::try_from(identity::now_ms()).unwrap_or(1_700_000_000_000);
    let Some(revoke_tok) = mint_browser_egress_revoke(&key, task_id, now_u64) else {
        return;
    };
    let url = format!("{proxy_url}/v1/revoke");
    if let Ok(client) = crate::egress::Client::builder()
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
        .create_with_token(
            &user,
            run_id,
            url,
            Some(task_id),
            egress_tok.as_deref(),
            now,
        )
        .map_err(map_browser_err)?;
    Ok(reply::json(
        StatusCode::CREATED,
        &json!({ "session": sess }),
        true,
    ))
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
    use noevia_browser_sidecar::{
        validate_url, SessionError, SessionManager, UrlError, IDLE_TTL_MS,
    };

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
        assert_eq!(
            check_allowed_status("/api/agents/browser/sessions", true),
            None
        );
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

        let s1 = mgr
            .create("user-a", None, Some("https://example.com/"), t0)
            .ok();
        let s1_id = s1.map(|s| s.id).unwrap_or_default();
        assert!(mgr.create("user-a", None, None, t0 + 1000).is_ok());
        // Session cap = 2
        assert_eq!(
            mgr.create("user-a", None, None, t0 + 2000),
            Err(SessionError::CapReached)
        );

        // Cross-user stream/action/delete -> 403 Forbidden
        assert_eq!(
            mgr.get_for_user("user-b", &s1_id, t0 + 3000),
            Err(SessionError::Forbidden)
        );
        assert_eq!(
            mgr.action("user-b", &s1_id, "click", None, t0 + 3000),
            Err(SessionError::Forbidden)
        );
        assert_eq!(
            mgr.delete("user-b", &s1_id, t0 + 3000),
            Err(SessionError::Forbidden)
        );

        // DELETE teardown
        assert_eq!(mgr.delete("user-a", &s1_id, t0 + 4000), Ok(()));
        assert_eq!(
            mgr.get_for_user("user-a", &s1_id, t0 + 4000),
            Err(SessionError::NotFound)
        );

        // Idle TTL expires remaining session
        assert!(mgr
            .list_for_user("user-a", t0 + 4000 + IDLE_TTL_MS + 1)
            .is_empty());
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

    #[tokio::test]
    #[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
    async fn waiting_room_routes_flag_off_404_cross_user_404_promote_dismiss_defer_and_zero_ddl_settings() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(server_agents::Store::open(dir.path()).unwrap());
        store
            .update_admin(|a| {
                a.enabled = true;
                a.task_tools_enabled = true;
                a.allowed_users = vec!["qa-a".to_owned(), "qa-b".to_owned()];
            })
            .unwrap();
        let svc = Service::new(
            Arc::clone(&store),
            None,
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            None,
        );
        let harness = Arc::new(crate::brain_harness::BrainHarnessState::new(true));
        svc.set_tick_harness(Arc::clone(&harness));

        // 1. Flag OFF: waiting-room routes return 404 and settings PUT performs ZERO DDL!
        assert_eq!(
            waiting_room_get(Arc::clone(&svc), "qa-a".to_owned())
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            waiting_room_promote(Arc::clone(&svc), "qa-a".to_owned(), "x".to_owned())
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        let put_off = settings_put(
            Arc::clone(&svc),
            "qa-a".to_owned(),
            Body::from(json!({"paused": true, "maxProactivePerDay": 5, "quietStartMin": 1320}).to_string()),
        )
        .await
        .unwrap();
        assert_eq!(put_off.status(), StatusCode::OK);
        assert!(
            !store.has_attention_budget_columns().unwrap(),
            "flag OFF PUT /api/agents/settings must run ZERO attention-budget DDL"
        );
        assert!(!store.has_waiting_room_tables().unwrap());

        // 2. Flag ON: settings PUT persists attention budget; waiting-room CRUD & cross-user 404 work!
        svc.set_attention_waiting_room_v1(true);
        let put_on = settings_put(
            Arc::clone(&svc),
            "qa-a".to_owned(),
            Body::from(json!({"paused": false, "maxProactivePerDay": 2, "quietStartMin": 1350, "quietEndMin": 480}).to_string()),
        )
        .await
        .unwrap();
        assert_eq!(put_on.status(), StatusCode::OK);
        assert!(store.has_attention_budget_columns().unwrap());
        assert_eq!(store.settings("qa-a").unwrap().max_proactive_per_day, 2);

        let now = identity::now_ms();
        let item_id = store
            .insert_waiting_room_item(&server_agents::waiting_room::NewWaitingRoomItem {
                user_id: "qa-a",
                channel: "tasks",
                kind: "want",
                family: "wiki_garden",
                target_id: "w1",
                signature: "w1",
                title: "Synthetic waiting item",
                summary: "Parked for route test.",
                load_weight_milli: 400,
                priority: 50,
                status: "waiting",
                deferred_reason: Some("interruption_budget"),
                source_run_id: None,
                approval_id: None,
                action_payload_json: None,
                created_at: now,
                expires_at: now + 72 * 3_600_000,
            })
            .unwrap();

        let get_ok = waiting_room_get(Arc::clone(&svc), "qa-a".to_owned()).await.unwrap();
        assert_eq!(get_ok.status(), StatusCode::OK);

        // Cross-user promote/dismiss/defer -> 404 Not Found!
        assert_eq!(
            waiting_room_promote(Arc::clone(&svc), "qa-b".to_owned(), item_id.clone())
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            waiting_room_dismiss(Arc::clone(&svc), "qa-b".to_owned(), item_id.clone())
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            waiting_room_defer(
                Arc::clone(&svc),
                "qa-b".to_owned(),
                item_id.clone(),
                Body::from("{}")
            )
            .await
            .unwrap_err()
            .status(),
            StatusCode::NOT_FOUND
        );

        // Owner defer -> 200 OK; owner promote -> 200 OK & posts feed; second promote -> 409 Conflict!
        let defer_ok = waiting_room_defer(
            Arc::clone(&svc),
            "qa-a".to_owned(),
            item_id.clone(),
            Body::from(json!({"extendHours": 48}).to_string()),
        )
        .await
        .unwrap();
        assert_eq!(defer_ok.status(), StatusCode::OK);

        let promote_ok = waiting_room_promote(Arc::clone(&svc), "qa-a".to_owned(), item_id.clone())
            .await
            .unwrap();
        assert_eq!(promote_ok.status(), StatusCode::OK);
        assert_eq!(store.feed_since("qa-a", 0).unwrap().len(), 1);

        assert_eq!(
            waiting_room_promote(Arc::clone(&svc), "qa-a".to_owned(), item_id)
                .await
                .unwrap_err()
                .status(),
            StatusCode::CONFLICT
        );
    }

    #[tokio::test]
    #[allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )]
    async fn memory_identity_routes_default_off_404_and_flag_on_trait_approval() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(server_agents::Store::open(dir.path()).unwrap());
        store
            .update_admin(|a| {
                a.enabled = true;
                a.task_tools_enabled = true;
                a.allowed_users = vec!["qa-a".to_owned(), "qa-b".to_owned()];
            })
            .unwrap();
        let svc = Service::new(
            Arc::clone(&store),
            None,
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            None,
        );
        let harness = Arc::new(crate::brain_harness::BrainHarnessState::new(true));
        svc.set_tick_harness(Arc::clone(&harness));

        let tid1 = "00000000000000000000000000000001".to_owned();
        let tid2 = "00000000000000000000000000000002".to_owned();

        // 1. Flag OFF: /memory, /identity, approve, reject all return 404 with ZERO DDL!
        assert_eq!(
            memory_identity_get(Arc::clone(&svc), "qa-a".to_owned())
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            identity_sheet_get(Arc::clone(&svc), "qa-a".to_owned())
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), tid1.clone(), true, "manual")
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert!(!store.has_memory_identity_tables().unwrap());

        // 2. Flag ON: GET /memory & /identity return 200; HIGH-3 service/device tokens get 403;
        //    LOW-1 malformed IDs get 404 before SQLite!
        svc.set_memory_identity_v1(true);
        assert_eq!(
            memory_identity_get(Arc::clone(&svc), "qa-a".to_owned())
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            identity_sheet_get(Arc::clone(&svc), "qa-a".to_owned())
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let t0 = 1_766_500_000_000_i64;
        for (tid, text) in [(&tid1, "Prefer crisp morning summaries."), (&tid2, "Batch routine notes.")] {
            store
                .commit_night_consolidation_tx(
                    "qa-a",
                    &server_agents::NightConsolidationCommit {
                        short: vec![],
                        long: vec![],
                        liminal: vec![],
                        beliefs: vec![],
                        new_trait_proposal: Some(server_agents::StoredLearnedTraitRow {
                            id: tid.clone(),
                            text: text.to_owned(),
                            evidence_nights: 4,
                            source_dates: vec!["2026-12-16".to_owned()],
                            provenance: "local".to_owned(),
                            status: "pending".to_owned(),
                            added_at_ms: t0,
                            decided_at_ms: None,
                            approved_by: None,
                        }),
                        cursor_journal_date: Some("2026-12-18".to_owned()),
                        evicted_total: 0,
                        tos_provenance_blocked: 0,
                        diff_md: "## Night Consolidation\n".to_owned(),
                        locked_core_sha256: "c".repeat(64),
                        now_ms: t0,
                    },
                )
                .unwrap();
        }

        // HIGH-3: service & device triggers MUST return 403 Forbidden!
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), tid1.clone(), true, "service")
                .await
                .unwrap_err()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), tid1.clone(), false, "device")
                .await
                .unwrap_err()
                .status(),
            StatusCode::FORBIDDEN
        );

        // LOW-1: Seed a non-32-hex ID directly into SQLite to prove `id_shaped` rejects it with 404 BEFORE DB lookup!
        store
            .commit_night_consolidation_tx(
                "qa-a",
                &server_agents::NightConsolidationCommit {
                    short: vec![],
                    long: vec![],
                    liminal: vec![],
                    beliefs: vec![],
                    new_trait_proposal: Some(server_agents::StoredLearnedTraitRow {
                        id: "not-a-valid-32-hex-id".to_owned(),
                        text: "Malformed ID seeded directly in DB.".to_owned(),
                        evidence_nights: 4,
                        source_dates: vec!["2026-12-18".to_owned()],
                        provenance: "local".to_owned(),
                        status: "pending".to_owned(),
                        added_at_ms: t0,
                        decided_at_ms: None,
                        approved_by: None,
                    }),
                    cursor_journal_date: Some("2026-12-18".to_owned()),
                    evicted_total: 0,
                    tos_provenance_blocked: 0,
                    diff_md: String::new(),
                    locked_core_sha256: "c".repeat(64),
                    now_ms: t0,
                },
            )
            .unwrap();
        assert_eq!(
            identity_trait_decide(
                Arc::clone(&svc),
                "qa-a".to_owned(),
                "not-a-valid-32-hex-id".to_owned(),
                true,
                "manual"
            )
            .await
            .unwrap_err()
            .status(),
            StatusCode::NOT_FOUND
        );

        // LOW-1: non-32-hex IDs rejected with 404 BEFORE SQLite!
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), "tr-1".to_owned(), true, "manual")
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), "x".repeat(256), true, "manual")
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );

        // Cross-user gets 404; manual owner approve gets 200; duplicate approve gets 409; manual reject gets 200!
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-b".to_owned(), tid1.clone(), true, "manual")
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), tid1.clone(), true, "manual")
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), tid1, true, "manual")
                .await
                .unwrap_err()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), tid2.clone(), false, "manual")
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), tid2, false, "manual")
                .await
                .unwrap_err()
                .status(),
            StatusCode::CONFLICT
        );

        // HIGH-2: Active locked-core integrity alert blocks trait decision with 409 Conflict!
        let tid3 = "00000000000000000000000000000003".to_owned();
        store
            .commit_night_consolidation_tx(
                "qa-a",
                &server_agents::NightConsolidationCommit {
                    short: vec![],
                    long: vec![],
                    liminal: vec![],
                    beliefs: vec![],
                    new_trait_proposal: Some(server_agents::StoredLearnedTraitRow {
                        id: tid3.clone(),
                        text: "Third trait blocked by tamper alert.".to_owned(),
                        evidence_nights: 4,
                        source_dates: vec!["2026-12-18".to_owned()],
                        provenance: "local".to_owned(),
                        status: "pending".to_owned(),
                        added_at_ms: t0,
                        decided_at_ms: None,
                        approved_by: None,
                    }),
                    cursor_journal_date: Some("2026-12-18".to_owned()),
                    evicted_total: 0,
                    tos_provenance_blocked: 0,
                    diff_md: String::new(),
                    locked_core_sha256: "c".repeat(64),
                    now_ms: t0,
                },
            )
            .unwrap();
        store
            .record_locked_core_integrity_alert("qa-a", "Tampered locked core", t0 + 5_000)
            .unwrap();
        assert_eq!(
            identity_trait_decide(Arc::clone(&svc), "qa-a".to_owned(), tid3, true, "manual")
                .await
                .unwrap_err()
                .status(),
            StatusCode::CONFLICT
        );
    }

}

#[cfg(test)]
mod step_events_tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    use super::*;

    async fn decode_answer(ans: Answer) -> (u16, Value) {
        let resp = ans.unwrap_or_else(|r| *r);
        let status = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    struct YieldOnceForStepEventsEngine {
        attempt: std::sync::atomic::AtomicUsize,
        first_entered: Arc<tokio::sync::Notify>,
    }

    impl crate::agents_runner::Engine for YieldOnceForStepEventsEngine {
        fn models(&self) -> crate::agents_runner::BoxFut<'_, Option<Vec<Value>>> {
            Box::pin(async {
                Some(vec![
                    json!({"id": "synth-model-secret-id", "status": {"value": "loaded"}}),
                ])
            })
        }

        fn complete(
            &self,
            _body: Value,
            _timeout: std::time::Duration,
        ) -> crate::agents_runner::BoxFut<'_, Result<Value, ()>> {
            let n = self.attempt.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let entered = Arc::clone(&self.first_entered);
            Box::pin(async move {
                if n == 0 {
                    entered.notify_one();
                    std::future::pending::<()>().await;
                }
                Ok(json!({
                    "choices": [{"message": {"content": "CANARY_MODEL_SECRET_TEXT_DO_NOT_LEAK"}}],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 8}
                }))
            })
        }
    }

    #[tokio::test]
    async fn step_events_yield_once_emits_lifecycle_without_text_and_is_owner_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(server_agents::Store::open(dir.path()).expect("store"));
        let _ = store.update_admin(|a| {
            a.enabled = true;
            a.allowed_users.push("alice".to_owned());
            a.allowed_users.push("bob".to_owned());
        });
        let held_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let held_fn = {
            let c = Arc::clone(&held_count);
            Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst))
        };
        let first_entered = Arc::new(tokio::sync::Notify::new());
        let eng = Arc::new(YieldOnceForStepEventsEngine {
            attempt: std::sync::atomic::AtomicUsize::new(0),
            first_entered: Arc::clone(&first_entered),
        });
        let svc = crate::agents_runner::Service::new(
            Arc::clone(&store),
            Some(eng),
            crate::agents_runner::Timing {
                quiet: std::time::Duration::from_millis(20),
                poll: std::time::Duration::from_millis(10),
                poll_max: std::time::Duration::from_millis(20),
                no_model_notice: std::time::Duration::from_secs(5),
                no_model_max: std::time::Duration::from_secs(10),
                max_wait: std::time::Duration::from_secs(10),
            },
            held_fn,
            Some(dir.path().join("agents.lock")),
        );
        let spec = TaskSpec {
            reply_scope: None,
            prompt: "CANARY_PROMPT_SECRET_TEXT_DO_NOT_LEAK".to_owned(),
            harness: "auto".to_owned(),
            effort: "low".to_owned(),
            approval: "ask".to_owned(),
            client_sent_at: None,
            time_zone: None,
            channel: Some("tasks".to_owned()),
            channel_context: None,
        };
        let entered_fut = first_entered.notified();
        let run_id = svc
            .create_task("alice", "Step events yield test", spec)
            .expect("create_task")
            .expect("run_id");
        tokio::time::timeout(std::time::Duration::from_secs(5), entered_fut)
            .await
            .expect("attempt 1 must enter engine.complete");

        // Simulate a waiting interactive chat so the run yields once.
        held_count.store(1, std::sync::atomic::Ordering::SeqCst);
        svc.note_interactive(identity::now_ms());
        let mut saw_yield = false;
        for _ in 0..100 {
            if store
                .events("alice", &run_id)
                .expect("events")
                .iter()
                .any(|e| e.event == "step.yielded")
            {
                saw_yield = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(saw_yield, "run must emit step.yielded when chat waits");

        // Keep chat active briefly so yield duration is clearly measurable.
        tokio::time::sleep(std::time::Duration::from_millis(35)).await;
        held_count.store(0, std::sync::atomic::Ordering::SeqCst);

        let mut finished = false;
        for _ in 0..200 {
            if store
                .run("alice", &run_id)
                .expect("run")
                .is_some_and(|r| !r.active())
            {
                finished = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        assert!(finished, "run must complete after chat finishes");

        let (st_owner, body) =
            decode_answer(run(Arc::clone(&svc), "alice".into(), run_id.clone()).await).await;
        assert_eq!(st_owner, 200, "{body}");
        assert_eq!(body["state"], "done");
        assert!(body["steps"].is_array(), "existing steps field preserved");
        assert!(body["tools"].is_array(), "existing tools field preserved");

        let step_evs = body["stepEvents"].as_array().expect("stepEvents array");
        let yielded: Vec<&Value> = step_evs
            .iter()
            .filter(|e| e["event"] == "step.yielded")
            .collect();
        assert_eq!(
            yielded.len(),
            1,
            "run that yields once must expose exactly one step.yielded: {step_evs:?}"
        );
        assert_eq!(yielded[0]["step"], "write");
        assert_eq!(yielded[0]["reason"], "user_waiting");
        assert!(yielded[0]["at"].as_i64().is_some_and(|t| t > 0));
        let y_dur = yielded[0]["durationMs"].as_u64().expect("yield durationMs");
        assert!(
            y_dur >= 10,
            "expected measurable wait duration, got {y_dur}"
        );

        let resumed: Vec<&Value> = step_evs
            .iter()
            .filter(|e| e["event"] == "step.resumed")
            .collect();
        assert_eq!(
            resumed.len(),
            1,
            "expected exactly one step.resumed: {step_evs:?}"
        );
        assert_eq!(resumed[0]["step"], "write");
        assert_eq!(resumed[0]["reason"], "user_waiting");
        assert!(resumed[0]["at"].as_i64().unwrap_or(0) >= yielded[0]["at"].as_i64().unwrap_or(0));
        assert_eq!(resumed[0]["durationMs"].as_u64(), Some(y_dur));

        assert!(step_evs.iter().any(|e| e["event"] == "step.started"));
        let fin_evs: Vec<&Value> = step_evs
            .iter()
            .filter(|e| e["event"] == "step.finished")
            .collect();
        assert!(
            !fin_evs.is_empty()
                && fin_evs
                    .iter()
                    .all(|e| e["ok"] == true && e["at"].as_i64().is_some_and(|t| t > 0)),
            "expected step.finished events with timestamps and ok=true: {step_evs:?}"
        );

        let serialized = serde_json::to_string(&body["stepEvents"]).expect("serialize stepEvents");
        assert!(!serialized.contains("CANARY_MODEL_SECRET_TEXT_DO_NOT_LEAK"));
        assert!(!serialized.contains("CANARY_PROMPT_SECRET_TEXT_DO_NOT_LEAK"));
        assert!(!serialized.contains("synth-model-secret-id"));
        assert!(!serialized.contains("noevia-diary"));

        // Non-owner cannot read the run or its step events.
        let (st_other, _) = decode_answer(run(Arc::clone(&svc), "bob".into(), run_id).await).await;
        assert_eq!(st_other, 404, "non-owner must receive 404");
    }

    #[test]
    fn step_events_allowlist_fifo_pairing_and_diary_redaction() {
        let evs = vec![
            server_agents::Event {
                seq: 1,
                at: 100,
                event: "step.started".to_owned(),
                step: Some("budgets".to_owned()),
                tool: None,
                arg: None,
                ok: None,
            },
            server_agents::Event {
                seq: 2,
                at: 120,
                event: "step.completed".to_owned(),
                step: Some("budgets".to_owned()),
                tool: None,
                arg: None,
                ok: None,
            },
            server_agents::Event {
                seq: 3,
                at: 130,
                event: "step.started".to_owned(),
                step: Some("wait".to_owned()),
                tool: None,
                arg: None,
                ok: None,
            },
            server_agents::Event {
                seq: 4,
                at: 140,
                event: "step.completed".to_owned(),
                step: Some("wait".to_owned()),
                tool: None,
                arg: Some("private-model-id".to_owned()),
                ok: None,
            },
            server_agents::Event {
                seq: 5,
                at: 150,
                event: "step.started".to_owned(),
                step: Some("write".to_owned()),
                tool: None,
                arg: None,
                ok: None,
            },
            // Legacy yield row without arg.
            server_agents::Event {
                seq: 6,
                at: 200,
                event: "step.yielded".to_owned(),
                step: Some("write".to_owned()),
                tool: None,
                arg: None,
                ok: None,
            },
            server_agents::Event {
                seq: 7,
                at: 260,
                event: "step.resumed".to_owned(),
                step: Some("write".to_owned()),
                tool: None,
                arg: Some("user_waiting:60".to_owned()),
                ok: None,
            },
            // Second yield left unresumed: durationMs must stay null.
            server_agents::Event {
                seq: 8,
                at: 300,
                event: "step.yielded".to_owned(),
                step: Some("write".to_owned()),
                tool: None,
                arg: Some("user_waiting".to_owned()),
                ok: None,
            },
            // Unknown/Diary-tainted step name must be dropped completely.
            server_agents::Event {
                seq: 9,
                at: 310,
                event: "step.started".to_owned(),
                step: Some("/var/lib/noevia-diary/secret".to_owned()),
                tool: None,
                arg: Some("SECRET".to_owned()),
                ok: None,
            },
            // Internal steer events must be excluded.
            server_agents::Event {
                seq: 10,
                at: 320,
                event: "step.steered".to_owned(),
                step: Some("write".to_owned()),
                tool: None,
                arg: Some("steer-secret-id".to_owned()),
                ok: None,
            },
            // Failed step normalizes to step.finished with ok=false and allowlisted code.
            server_agents::Event {
                seq: 11,
                at: 350,
                event: "step.failed".to_owned(),
                step: Some("write".to_owned()),
                tool: None,
                arg: Some("time".to_owned()),
                ok: Some(false),
            },
        ];
        let projected = step_events(&evs);
        let serialized = serde_json::to_string(&projected).expect("serialize");
        assert!(!serialized.contains("private-model-id"));
        assert!(!serialized.contains("noevia-diary"));
        assert!(!serialized.contains("steer-secret-id"));
        assert!(!serialized.contains("SECRET"));

        assert_eq!(projected[1]["event"], "step.finished");
        assert_eq!(projected[1]["durationMs"], 20);
        assert_eq!(projected[1]["ok"], true);
        assert_eq!(projected[3]["step"], "wait");
        assert!(projected[3]["reason"].is_null());

        assert_eq!(projected[5]["event"], "step.yielded");
        assert_eq!(projected[5]["reason"], "user_waiting");
        assert_eq!(projected[5]["durationMs"], 60);
        assert_eq!(projected[6]["event"], "step.resumed");
        assert_eq!(projected[6]["durationMs"], 60);

        assert_eq!(projected[7]["event"], "step.yielded");
        assert_eq!(projected[7]["reason"], "user_waiting");
        assert!(projected[7]["durationMs"].is_null());

        assert_eq!(projected[8]["event"], "step.finished");
        assert_eq!(projected[8]["ok"], false);
        assert_eq!(projected[8]["reason"], "time");
        assert_eq!(projected.len(), 9);
    }
}
