//! Admin-only `/api/flows/*`: the native workflows, their runs and each run's steps (flows.rs).
//! Signed in with CSRF and Origin on every change, like the other admin routes; every change is
//! logged with `[audit]`. With `NOEVIA_FEATURE_NATIVE_WORKFLOWS` off they answer 404.

use crate::flows::{Refusal, Service};
use crate::identity::{self, creds_of, now_ms};
use crate::App;
use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use serde::Deserialize;
use serde_json::{json, Value};
use server_workflows::definition::Definition;
use server_workflows::store::{self, Workflow};
use std::collections::HashMap;
use std::sync::Arc;

const MAX_BODY: usize = 128 * 1024;

/// The paths as routes.toml names them.
const PATTERNS: [&str; 7] = [
    "/api/flows",
    "/api/flows/runs",
    "/api/flows/runs/{runId}",
    "/api/flows/runs/{runId}/cancel",
    "/api/flows/{id}",
    "/api/flows/{id}/enabled",
    "/api/flows/{id}/run",
];

pub fn owns(pattern: &str) -> bool {
    PATTERNS.contains(&pattern)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target<'a> {
    All,
    Runs,
    OneRun(&'a str),
    CancelRun(&'a str),
    One(&'a str),
    Enabled(&'a str),
    Run(&'a str),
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
        ["runs"] => Some(Target::Runs),
        ["runs", run] if id_shaped(run) => Some(Target::OneRun(run)),
        ["runs", run, "cancel"] if id_shaped(run) => Some(Target::CancelRun(run)),
        [id] if id_shaped(id) => Some(Target::One(id)),
        [id, "enabled"] if id_shaped(id) => Some(Target::Enabled(id)),
        [id, "run"] if id_shaped(id) => Some(Target::Run(id)),
        _ => None,
    }
}

#[derive(Deserialize)]
struct Saved {
    definition: Value,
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

/// A definition that parses and passes every check.
fn definition_of(body: &[u8]) -> Result<Definition, Box<Response<Body>>> {
    let refuse = |message: &str| Box::new(err(StatusCode::BAD_REQUEST, message));
    let saved: Saved =
        serde_json::from_slice(body).map_err(|_| refuse("Send a workflow definition."))?;
    let definition: Definition = serde_json::from_value(saved.definition)
        .map_err(|_| refuse("The workflow has a missing or unknown setting."))?;
    definition.check().map_err(|e| refuse(&e.0))?;
    Ok(definition)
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
        "createdAt": workflow.created_at,
        "updatedAt": workflow.updated_at,
        "lastRun": last,
    })
}

pub async fn serve(
    app: &Arc<App>,
    _conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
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
    handle(svc, &user, &parts.method, target, &query, &body)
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
        (&Method::POST, Target::All) => {
            let definition = match definition_of(body) {
                Ok(d) => d,
                Err(r) => return *r,
            };
            match svc.store.create(user, &definition, None, now_ms()) {
                Ok(id) => {
                    audit("create", &id);
                    json_resp(StatusCode::CREATED, &json!({ "id": id }))
                }
                Err(e) => unavailable(e),
            }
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
            let definition = match definition_of(body) {
                Ok(d) => d,
                Err(r) => return *r,
            };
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
            changed(
                svc.store.set_enabled(user, id, wanted.enabled, now_ms()),
                json!({ "id": id, "enabled": wanted.enabled }),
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
            match svc.start(
                user,
                workflow,
                "manual",
                &request.input,
                request.timezone.as_deref(),
            ) {
                Ok(run_id) => json_resp(StatusCode::ACCEPTED, &json!({ "runId": run_id })),
                Err(Refusal::NotFound) => not_found(),
                Err(Refusal::Busy) => {
                    err(StatusCode::CONFLICT, "This workflow is already running.")
                }
                Err(Refusal::Starting) => err(StatusCode::SERVICE_UNAVAILABLE, STARTING),
                Err(Refusal::Invalid(message)) => err(StatusCode::BAD_REQUEST, &message),
                Err(Refusal::Store) => unavailable(store::Error::Unavailable),
            }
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
