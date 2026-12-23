//! Admin-only `/api/flows/*`: the native workflows, their runs and each run's steps (flows.rs).
//! Signed in with CSRF and Origin on every change, like the other admin routes; every change is
//! logged with `[audit]`. With `NOEVIA_FEATURE_NATIVE_WORKFLOWS` off they answer 404.
//!
//! The one exception is `POST /api/flows/hooks/{id}`, a workflow's webhook: no session, the
//! workflow's own secret as `Authorization: Bearer nwh_…`, rate limited, at most 16 KiB.

use crate::flows::{next_after, HookRefusal, NoDraft, Refusal, Service};
use crate::hermes_diary_bridge::TaintScopeMode;
use crate::identity::{self, creds_of, now_ms};
use crate::App;
use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use serde::Deserialize;
use serde_json::{json, Value};
use server_workflows::definition::Definition;
use server_workflows::draft;
use server_workflows::store::{self, Workflow};
use std::collections::HashMap;
use std::sync::Arc;

const MAX_BODY: usize = 128 * 1024;
const MAX_HOOK_BODY: usize = 16 * 1024;
const HOOK_BODY_TIME: std::time::Duration = std::time::Duration::from_secs(10);
/// A timetable and a required input do not go together: there is nobody to ask.
const NEEDS_DEFAULTS: &str =
    "A timetable has nobody to ask: give every input a default value first.";

/// The paths as routes.toml names them.
const PATTERNS: [&str; 13] = [
    "/api/flows",
    "/api/flows/draft",
    "/api/flows/dry-run",
    "/api/flows/review",
    "/api/flows/runs",
    "/api/flows/runs/{runId}",
    "/api/flows/runs/{runId}/cancel",
    "/api/flows/{id}",
    "/api/flows/{id}/enabled",
    "/api/flows/{id}/run",
    "/api/flows/{id}/schedule",
    "/api/flows/{id}/hook",
    "/api/flows/hooks/{id}",
];

pub fn owns(pattern: &str) -> bool {
    PATTERNS.contains(&pattern)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target<'a> {
    All,
    Draft,
    DryRun,
    Review,
    Runs,
    OneRun(&'a str),
    CancelRun(&'a str),
    One(&'a str),
    Enabled(&'a str),
    Run(&'a str),
    Schedule(&'a str),
    Hook(&'a str),
}

fn id_shaped(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn target(path: &str) -> Option<Target<'_>> {
    if path == "/api/flows" {
        return Some(Target::All);
    }
    let rest = path.strip_prefix("/api/flows/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["draft"] => Some(Target::Draft),
        ["dry-run"] => Some(Target::DryRun),
        ["review"] => Some(Target::Review),
        ["runs"] => Some(Target::Runs),
        ["runs", run] if id_shaped(run) => Some(Target::OneRun(run)),
        ["runs", run, "cancel"] if id_shaped(run) => Some(Target::CancelRun(run)),
        [id] if id_shaped(id) => Some(Target::One(id)),
        [id, "enabled"] if id_shaped(id) => Some(Target::Enabled(id)),
        [id, "run"] if id_shaped(id) => Some(Target::Run(id)),
        [id, "schedule"] if id_shaped(id) => Some(Target::Schedule(id)),
        [id, "hook"] if id_shaped(id) => Some(Target::Hook(id)),
        _ => None,
    }
}

#[derive(Deserialize)]
struct Saved {
    definition: Value,
    /// A review of an edit names the stored workflow it is for.
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    schedule: Option<Timetable>,
    /// From the draft or the review that showed this definition.
    #[serde(default)]
    digest: String,
}

#[derive(Deserialize)]
struct Timetable {
    cron: String,
    timezone: String,
}

#[derive(Deserialize)]
struct Enabled {
    enabled: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RunRequest {
    input: HashMap<String, String>,
    timezone: Option<String>,
}

#[derive(Deserialize)]
struct DraftRequest {
    description: String,
    timezone: Option<String>,
}

#[derive(Deserialize)]
struct DryRunRequest {
    definition: Value,
    #[serde(default)]
    input: HashMap<String, String>,
    timezone: Option<String>,
}

#[derive(Deserialize)]
struct ScheduleRequest {
    cron: Option<String>,
    timezone: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct HookRequest {
    input: HashMap<String, String>,
}

/// The workflow a webhook address names.
pub(crate) fn hook_id(path: &str) -> Option<&str> {
    path.strip_prefix("/api/flows/hooks/")
        .filter(|id| id_shaped(id))
}

fn json_resp(status: StatusCode, body: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body.to_string()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn err(status: StatusCode, message: &str) -> Response<Body> {
    json_resp(status, &json!({ "error": message }))
}

/// A request that cannot be drafted as asked; `reason` is what the client words it by.
fn refused(reason: &str, message: &str) -> Response<Body> {
    json_resp(
        StatusCode::UNPROCESSABLE_ENTITY,
        &json!({ "error": message, "reason": reason }),
    )
}

fn not_found() -> Response<Body> {
    err(StatusCode::NOT_FOUND, "not found")
}

const STARTING: &str = "Workflows are starting. Try again in a moment.";

fn unavailable(e: store::Error) -> Response<Body> {
    match e {
        store::Error::Full => err(
            StatusCode::CONFLICT,
            "You already have the most workflows Noevia keeps. Delete one first.",
        ),
        _ => err(
            StatusCode::SERVICE_UNAVAILABLE,
            "Workflows could not be saved or read.",
        ),
    }
}

const UNREVIEWED: &str = "Check where it sends things, then save it again.";

/// A definition that parses and passes every check, with what came with it.
fn definition_of(body: &[u8]) -> Result<(Definition, Saved), Box<Response<Body>>> {
    let refuse = |message: &str| Box::new(err(StatusCode::BAD_REQUEST, message));
    let mut saved: Saved =
        serde_json::from_slice(body).map_err(|_| refuse("Send a workflow definition."))?;
    let definition: Definition = serde_json::from_value(saved.definition.take())
        .map_err(|_| refuse("The workflow has a missing or unknown setting."))?;
    definition.check().map_err(|e| refuse(&e.0))?;
    Ok((definition, saved))
}

/// A timetable that can be kept: the cron as written back, its zone and its first time.
fn timetable(cron: &str, zone: &str) -> Result<(String, String, i64), Box<Response<Body>>> {
    let refuse = |message: String| Box::new(err(StatusCode::BAD_REQUEST, &message));
    let rule = agent_schedule::Cron::parse(cron)
        .map_err(|e| refuse(format!("That schedule does not work: {e}.")))?;
    if agent_schedule::parse_zone(zone).is_none() {
        return Err(refuse("That time zone is not known.".into()));
    }
    let next = next_after(rule.as_str(), zone, now_ms())
        .ok_or_else(|| refuse("That schedule never comes up.".into()))?;
    Ok((rule.as_str().to_owned(), zone.to_owned(), next))
}

fn view(svc: &Service, user: &str, workflow: &Workflow) -> Value {
    let last = svc
        .store
        .runs(user, Some(&workflow.id), 1)
        .ok()
        .and_then(|runs| runs.into_iter().next());
    let steps: Vec<Value> = workflow
        .definition
        .steps
        .iter()
        .map(|s| json!({"id": s.id, "name": s.name, "kind": s.action.kind()}))
        .collect();
    json!({
        "id": workflow.id,
        "name": workflow.definition.name,
        "description": workflow.definition.description,
        "enabled": workflow.enabled,
        "inputs": workflow.definition.inputs,
        "steps": steps,
        "templateId": workflow.template_id,
        "schedule": workflow.schedule,
        "hasHook": workflow.has_hook,
        "createdAt": workflow.created_at,
        "updatedAt": workflow.updated_at,
        "lastRun": last,
    })
}

pub async fn serve(
    app: &Arc<App>,
    conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    if let Some(id) = hook_id(&path) {
        let Some(svc) = app.flows.clone() else {
            return not_found();
        };
        return hook(app, svc, conn.peer.ip(), &parts, body, id).await;
    }
    let creds = creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let (gatepath, now) = (path.clone(), now_ms());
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
    let Some(svc) = app.flows.as_ref() else {
        return err(StatusCode::NOT_FOUND, "Workflows are not switched on.");
    };
    let Ok(body) = to_bytes(body, MAX_BODY).await else {
        return err(StatusCode::BAD_REQUEST, "body too large");
    };
    let user = id.user.id.to_string();
    // Takes over (and tidies the old front's runs) as soon as that front has stopped.
    svc.leads();
    let Some(target) = target(&path) else {
        return not_found();
    };
    let query: HashMap<String, String> = parts
        .uri
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default();
    if matches!(target, Target::Draft | Target::DryRun) {
        if parts.method != Method::POST {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        return write_or_try(svc, &user, target, &body).await;
    }
    if matches!(target, Target::Run(_)) && parts.method == Method::POST {
        if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &user).await {
            return refused;
        }
    }
    handle(svc, &user, &parts.method, target, &query, &body)
}

/// The two calls that wait on the model. Neither saves anything; the words sent are not logged.
pub(crate) async fn write_or_try(
    svc: &Arc<Service>,
    user: &str,
    target: Target<'_>,
    body: &[u8],
) -> Response<Body> {
    let result = if target == Target::Draft {
        let Ok(request) = serde_json::from_slice::<DraftRequest>(body) else {
            return err(StatusCode::BAD_REQUEST, "Say what it should do.");
        };
        eprintln!("[audit] flows.draft user_id={user}");
        svc.draft(user, &request.description, request.timezone.as_deref())
            .await
    } else {
        let Ok(request) = serde_json::from_slice::<DryRunRequest>(body) else {
            return err(StatusCode::BAD_REQUEST, "Send a workflow definition.");
        };
        let Ok(definition) = serde_json::from_value::<Definition>(request.definition) else {
            return err(
                StatusCode::BAD_REQUEST,
                "The workflow has a missing or unknown setting.",
            );
        };
        eprintln!("[audit] flows.dryrun user_id={user}");
        svc.dry_run(
            user,
            &definition,
            &request.input,
            request.timezone.as_deref(),
        )
        .await
    };
    match result {
        Ok(view) => json_resp(StatusCode::OK, &view),
        Err(NoDraft::Busy) => err(
            StatusCode::CONFLICT,
            "Noevia is already writing or trying a workflow. Wait for it to finish.",
        ),
        Err(NoDraft::Invalid(message)) => err(StatusCode::BAD_REQUEST, &message),
        Err(NoDraft::Unavailable(message)) => err(StatusCode::SERVICE_UNAVAILABLE, &message),
        Err(NoDraft::Unusable(message)) => err(StatusCode::UNPROCESSABLE_ENTITY, &message),
        Err(NoDraft::Refused(why)) => refused(why.code(), why.sentence()),
        Err(NoDraft::Cannot(reason)) => {
            refused("cannot", &format!("Noevia cannot do that yet. {reason}"))
        }
    }
}

/// The webhook. Nothing of the body is read before the secret has been accepted.
pub(crate) async fn hook(
    app: &Arc<App>,
    svc: Arc<Service>,
    peer: std::net::IpAddr,
    parts: &axum::http::request::Parts,
    body: Body,
    id: &str,
) -> Response<Body> {
    if parts.method != Method::POST {
        return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    let secret = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_owned();
    let (checker, wanted) = (Arc::clone(&svc), id.to_owned());
    let Some(slot) = svc.hook_slot().await else {
        return too_many();
    };
    let checked = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        checker.check_hook(&wanted, &secret, now_ms())
    })
    .await;
    let user = match checked {
        Ok(Ok(user)) => {
            crate::egress::set_current_tenant(&user);
            // With per-token locks it starts, as a timetable does, and its local steps go on. The run counts
            // as nobody's (flows.rs `start`): while any account has a lock, its outside calls are refused.
            if app.hermes_diary_bridge.scope_mode() == TaintScopeMode::Account {
                if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &user).await {
                    return refused;
                }
            }
            user
        }
        Ok(Err(HookRefusal::Unknown)) => return not_found(),
        Ok(Err(HookRefusal::TooMany)) => return too_many(),
        _ => return unavailable(store::Error::Unavailable),
    };
    // A caller with the secret still may not hold the connection open with a body that never ends.
    let body = match tokio::time::timeout(HOOK_BODY_TIME, to_bytes(body, MAX_HOOK_BODY)).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => return err(StatusCode::PAYLOAD_TOO_LARGE, "body too large"),
        Err(_) => return err(StatusCode::REQUEST_TIMEOUT, "The body took too long."),
    };
    let request: HookRequest = if body.is_empty() {
        HookRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(_) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "Send nothing, or {\"input\": {\"name\": \"text\"}}.",
                )
            }
        }
    };
    let source = hook_source(peer, &parts.headers, app.config.trust_proxy);
    let id = id.to_owned();
    // SQLite, off the async threads; `start` still finds the runtime from here.
    crate::egress::spawn_blocking_in_context(move || {
        start_from_hook(&svc, &user, &id, &request, &source)
    })
    .await
    .unwrap_or_else(|_| unavailable(store::Error::Unavailable))
}

/// The address a webhook call came from, as the audit line records it.
fn hook_source(peer: std::net::IpAddr, headers: &HeaderMap, trust_proxy: bool) -> String {
    let forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .collect::<Vec<_>>()
        .join(", ");
    server_account::util::client_address(
        peer,
        (!forwarded.is_empty()).then_some(forwarded.as_str()),
        trust_proxy,
    )
}

fn hook_audit(user: &str, id: &str, source: &str) -> String {
    format!("[audit] flows.hook user_id={user} id={id} source={source}")
}

fn start_from_hook(
    svc: &Arc<Service>,
    user: &str,
    id: &str,
    request: &HookRequest,
    source: &str,
) -> Response<Body> {
    let workflow = match svc.store.get(user, id) {
        Ok(Some(w)) => w,
        Ok(None) => return not_found(),
        Err(e) => return unavailable(e),
    };
    if !workflow.enabled {
        return err(StatusCode::CONFLICT, "This workflow is switched off.");
    }
    // Who it sends to was approved by a person; a caller with the secret does not change it.
    let addresses = draft::address_inputs(&workflow.definition);
    if request
        .input
        .keys()
        .any(|name| addresses.contains(&name.as_str()))
    {
        return err(
            StatusCode::BAD_REQUEST,
            "A webhook cannot choose where the workflow sends. Set the address as the input's default.",
        );
    }
    eprintln!("{}", hook_audit(user, id, source));
    let zone = workflow.schedule.as_ref().map(|s| s.timezone.clone());
    started(svc.start(
        user,
        workflow,
        crate::flows::BY_WEBHOOK,
        &request.input,
        zone.as_deref(),
    ))
}

fn too_many() -> Response<Body> {
    let mut reply = err(
        StatusCode::TOO_MANY_REQUESTS,
        "Too many calls. Wait a minute.",
    );
    reply
        .headers_mut()
        .insert(header::RETRY_AFTER, header::HeaderValue::from_static("60"));
    reply
}

fn missing_default(definition: &Definition) -> bool {
    definition
        .inputs
        .iter()
        .any(|i| i.default.trim().is_empty())
}

fn started(result: Result<String, Refusal>) -> Response<Body> {
    match result {
        Ok(run_id) => json_resp(StatusCode::ACCEPTED, &json!({ "runId": run_id })),
        Err(Refusal::NotFound) => not_found(),
        Err(Refusal::Busy) => err(StatusCode::CONFLICT, "This workflow is already running."),
        Err(Refusal::Starting) => err(StatusCode::SERVICE_UNAVAILABLE, STARTING),
        Err(Refusal::Invalid(message)) => err(StatusCode::BAD_REQUEST, &message),
        Err(Refusal::Store) => unavailable(store::Error::Unavailable),
    }
}

pub(crate) fn handle(
    svc: &Arc<Service>,
    user: &str,
    method: &Method,
    target: Target<'_>,
    query: &HashMap<String, String>,
    body: &[u8],
) -> Response<Body> {
    let audit = |action: &str, id: &str| {
        eprintln!("[audit] flows.{action} user_id={user} id={id}");
    };
    let found = |id: &str| match svc.store.get(user, id) {
        Ok(Some(w)) => Ok(w),
        Ok(None) => Err(Box::new(not_found())),
        Err(e) => Err(Box::new(unavailable(e))),
    };
    let changed = |result: store::Result<bool>, ok: Value| match result {
        Ok(true) => json_resp(StatusCode::OK, &ok),
        Ok(false) => not_found(),
        Err(e) => unavailable(e),
    };
    match (method, target) {
        (&Method::GET, Target::All) => match svc.store.list(user) {
            Ok(list) => {
                let flows: Vec<Value> = list.iter().map(|w| view(svc, user, w)).collect();
                json_resp(StatusCode::OK, &json!({ "flows": flows }))
            }
            Err(e) => unavailable(e),
        },
        (&Method::POST, Target::Review) => {
            let (definition, asked) = match definition_of(body) {
                Ok(d) => d,
                Err(r) => return *r,
            };
            let (flow, schedule) = match asked.id.as_deref() {
                Some(id) if id_shaped(id) => match found(id) {
                    Ok(w) => (
                        Some(id),
                        w.schedule
                            .map(|s| (s.cron, s.timezone, s.next_run_at.unwrap_or(0))),
                    ),
                    Err(r) => return *r,
                },
                Some(_) => return not_found(),
                None => match asked.schedule {
                    None => (None, None),
                    Some(_) if missing_default(&definition) => {
                        return err(StatusCode::BAD_REQUEST, NEEDS_DEFAULTS)
                    }
                    Some(t) => match timetable(&t.cron, &t.timezone) {
                        Ok(t) => (None, Some(t)),
                        Err(r) => return *r,
                    },
                },
            };
            let digest = svc.digest(
                user,
                flow,
                &definition,
                schedule.as_ref().map(|(c, z, _)| (c.as_str(), z.as_str())),
            );
            let schedule = schedule.map(
                |(cron, zone, next)| json!({"cron": cron, "timezone": zone, "nextRunAt": next}),
            );
            json_resp(
                StatusCode::OK,
                &json!({
                    "outbound": draft::outbound(&definition),
                    "definition": definition,
                    "schedule": schedule,
                    "digest": digest,
                }),
            )
        }
        (&Method::POST, Target::All) => {
            let (definition, saved) = match definition_of(body) {
                Ok(d) => d,
                Err(r) => return *r,
            };
            let asked = saved
                .schedule
                .as_ref()
                .map(|t| (t.cron.as_str(), t.timezone.as_str()));
            if !svc.digest_ok(&saved.digest, user, None, &definition, asked) {
                return err(StatusCode::CONFLICT, UNREVIEWED);
            }
            let schedule = match asked.map(|(c, z)| timetable(c, z)).transpose() {
                Ok(s) => s,
                Err(r) => return *r,
            };
            let id = match svc.store.create(user, &definition, None, now_ms()) {
                Ok(id) => id,
                Err(e) => return unavailable(e),
            };
            audit("create", &id);
            if let Some((cron, zone, next)) = &schedule {
                audit("schedule", &id);
                // Both or neither: it was approved as a workflow that runs on this timetable.
                if let Err(e) =
                    svc.store
                        .set_schedule(user, &id, Some((cron, zone, *next)), now_ms())
                {
                    let _ = svc.store.delete(user, &id);
                    return unavailable(e);
                }
            }
            json_resp(StatusCode::CREATED, &json!({ "id": id }))
        }
        (&Method::GET, Target::One(id)) => match found(id) {
            Ok(w) => {
                let mut out = view(svc, user, &w);
                if let Some(map) = out.as_object_mut() {
                    map.insert("definition".into(), json!(w.definition));
                }
                json_resp(StatusCode::OK, &out)
            }
            Err(r) => *r,
        },
        (&Method::PUT, Target::One(id)) => {
            let (definition, saved) = match definition_of(body) {
                Ok(d) => d,
                Err(r) => return *r,
            };
            // An edit is reviewed like a new workflow, for this workflow and the timetable it has
            // now (it is set on its own): a review of another one, or from before the timetable
            // changed, does not carry it.
            let current = match found(id) {
                Ok(w) => w.schedule,
                Err(r) => return *r,
            };
            let now = current
                .as_ref()
                .map(|s| (s.cron.as_str(), s.timezone.as_str()));
            if !svc.digest_ok(&saved.digest, user, Some(id), &definition, now) {
                return err(StatusCode::CONFLICT, UNREVIEWED);
            }
            if missing_default(&definition)
                && matches!(svc.store.get(user, id), Ok(Some(w)) if w.schedule.is_some())
            {
                return err(StatusCode::BAD_REQUEST, NEEDS_DEFAULTS);
            }
            audit("update", id);
            changed(
                svc.store.update(user, id, &definition, now_ms()),
                json!({ "id": id }),
            )
        }
        (&Method::DELETE, Target::One(id)) => {
            if svc.runs_elsewhere(user, id) {
                return err(StatusCode::SERVICE_UNAVAILABLE, STARTING);
            }
            audit("delete", id);
            svc.cancel_workflow(user, id);
            changed(svc.store.delete(user, id), json!({ "deleted": true }))
        }
        (&Method::POST, Target::Enabled(id)) => {
            let Ok(wanted) = serde_json::from_slice::<Enabled>(body) else {
                return err(StatusCode::BAD_REQUEST, "enabled boolean required");
            };
            audit(if wanted.enabled { "enable" } else { "disable" }, id);
            let mut removed = false;
            // Switching on again starts from now; times that passed while off are not made up.
            if wanted.enabled {
                let workflow = match found(id) {
                    Ok(w) => w,
                    Err(r) => return *r,
                };
                if let Some(s) = workflow.schedule {
                    // Nobody is there to fill a blank input, so such a timetable is dropped.
                    let next = (!missing_default(&workflow.definition))
                        .then(|| next_after(&s.cron, &s.timezone, now_ms()))
                        .flatten();
                    let kept = next.map(|at| (s.cron.as_str(), s.timezone.as_str(), at));
                    // Said in the answer, so a timetable never disappears without a word.
                    removed = kept.is_none();
                    if let Err(e) = svc.store.set_schedule(user, id, kept, now_ms()) {
                        return unavailable(e);
                    }
                }
            }
            changed(
                svc.store.set_enabled(user, id, wanted.enabled, now_ms()),
                json!({ "id": id, "enabled": wanted.enabled, "scheduleRemoved": removed }),
            )
        }
        (&Method::POST, Target::Run(id)) => {
            let request: RunRequest = if body.is_empty() {
                RunRequest::default()
            } else {
                match serde_json::from_slice(body) {
                    Ok(r) => r,
                    Err(_) => return err(StatusCode::BAD_REQUEST, "invalid JSON body"),
                }
            };
            let workflow = match found(id) {
                Ok(w) => w,
                Err(r) => return *r,
            };
            audit("run", id);
            started(svc.start(
                user,
                workflow,
                "manual",
                &request.input,
                request.timezone.as_deref(),
            ))
        }
        (&Method::PUT, Target::Schedule(id)) => {
            let Ok(request) = serde_json::from_slice::<ScheduleRequest>(body) else {
                return err(StatusCode::BAD_REQUEST, "invalid JSON body");
            };
            let workflow = match found(id) {
                Ok(w) => w,
                Err(r) => return *r,
            };
            let Some(cron) = request.cron else {
                audit("unschedule", id);
                return changed(
                    svc.store.set_schedule(user, id, None, now_ms()),
                    json!({ "schedule": null }),
                );
            };
            if missing_default(&workflow.definition) {
                return err(StatusCode::BAD_REQUEST, NEEDS_DEFAULTS);
            }
            let zone = request.timezone.unwrap_or_else(|| "UTC".into());
            let (cron, zone, next) = match timetable(&cron, &zone) {
                Ok(t) => t,
                Err(r) => return *r,
            };
            audit("schedule", id);
            changed(
                svc.store
                    .set_schedule(user, id, Some((&cron, &zone, next)), now_ms()),
                json!({ "schedule": {"cron": cron, "timezone": zone, "nextRunAt": next} }),
            )
        }
        (&Method::POST, Target::Hook(id)) => {
            let secret = store::new_secret();
            audit("hook_new", id);
            match svc
                .store
                .set_hook(user, id, Some(&server_auth::js::digest(&secret)), now_ms())
            {
                // The only time the secret is ever sent.
                Ok(true) => json_resp(
                    StatusCode::CREATED,
                    &json!({ "secret": secret, "path": format!("/api/flows/hooks/{id}") }),
                ),
                Ok(false) => not_found(),
                Err(e) => unavailable(e),
            }
        }
        (&Method::DELETE, Target::Hook(id)) => {
            audit("hook_remove", id);
            changed(
                svc.store.set_hook(user, id, None, now_ms()),
                json!({ "removed": true }),
            )
        }
        (&Method::GET, Target::Runs) => {
            let workflow = query.get("flowId").map(String::as_str);
            if workflow.is_some_and(|w| !id_shaped(w)) {
                return err(StatusCode::BAD_REQUEST, "invalid flowId");
            }
            let limit = query
                .get("limit")
                .and_then(|l| l.parse::<i64>().ok())
                .map_or(25, |l| l.clamp(1, 100));
            match svc.store.runs(user, workflow, limit) {
                Ok(runs) => json_resp(StatusCode::OK, &json!({ "runs": runs })),
                Err(e) => unavailable(e),
            }
        }
        (&Method::GET, Target::OneRun(run)) => match svc.store.run(user, run) {
            Ok(Some((run, steps))) => {
                json_resp(StatusCode::OK, &json!({ "run": run, "steps": steps }))
            }
            Ok(None) => not_found(),
            Err(e) => unavailable(e),
        },
        (&Method::POST, Target::CancelRun(run)) => {
            if !svc.leads() {
                return err(StatusCode::SERVICE_UNAVAILABLE, STARTING);
            }
            audit("cancel", run);
            if svc.cancel(user, run) {
                json_resp(StatusCode::OK, &json!({ "cancelling": true }))
            } else {
                err(StatusCode::CONFLICT, "That run is not going any more.")
            }
        }
        _ => err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_well_shaped_paths_resolve() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(target("/api/flows"), Some(Target::All));
        assert_eq!(target("/api/flows/runs"), Some(Target::Runs));
        assert_eq!(target("/api/flows/draft"), Some(Target::Draft));
        assert_eq!(target("/api/flows/dry-run"), Some(Target::DryRun));
        assert_eq!(
            target(&format!("/api/flows/{id}/run")),
            Some(Target::Run(id))
        );
        assert_eq!(
            target(&format!("/api/flows/runs/{id}/cancel")),
            Some(Target::CancelRun(id))
        );
        for bad in [
            "/api/flows/",
            "/api/flows/abc",
            "/api/flows/../x",
            "/api/flowsx",
        ] {
            assert_eq!(target(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn the_audit_line_names_the_caller_and_believes_a_proxy_only_when_told_to() {
        let peer = std::net::IpAddr::from([198, 51, 100, 9]);
        let mut headers = HeaderMap::new();
        headers.append(
            "x-forwarded-for",
            header::HeaderValue::from_static("203.0.113.7"),
        );
        assert_eq!(hook_source(peer, &headers, false), "198.51.100.9");
        assert_eq!(hook_source(peer, &headers, true), "203.0.113.7");
        assert_eq!(hook_source(peer, &HeaderMap::new(), true), "198.51.100.9");
        assert_eq!(
            hook_audit("u", "w", "203.0.113.7"),
            "[audit] flows.hook user_id=u id=w source=203.0.113.7"
        );
    }
}
