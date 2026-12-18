//! Coworkers and Spaces, slice 1 (sbstndalton/noevia#2446, capability `rust-specialists`): the
//! account's specialists, Spaces and Space pages. Rust alone reads and writes them
//! (crates/server-specialists); Node never sees these paths.
//!
//! | Path | Methods |
//! |---|---|
//! | `/api/specialists` | GET, POST |
//! | `/api/specialists/{id}` | GET, PATCH, DELETE |
//! | `/api/specialists/{id}/events` | GET (slice 5: the conversation as AG-UI events, replay form) |
//! | `/api/spaces` | GET, POST |
//! | `/api/spaces/{id}` | GET, PATCH, DELETE |
//! | `/api/spaces/{id}/pages` | GET, POST |
//! | `/api/spaces/{id}/pages/{pageId}` | GET, PUT, DELETE |
//!
//! Order: the session gate (401; CSRF 403 on writes), the method (405 with `Allow`), the ids (a
//! path segment that is not a lowercase UUID is 404 before any store is opened), then the store.
//! Another account's ids are 404, never 403: every store is the signed-in account's own directory.
//! Errors are `{error, code}`; a stale write is 409 with the current `revision` (lists) or
//! `version` (pages) beside them.

use crate::{identity, project_routes, reply, App};
use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, Response, StatusCode};
use js_json::JValue;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use server_specialists::{Error, Store};
use std::sync::Arc;

pub const SPECIALISTS: &str = "/api/specialists";
pub const SPECIALIST: &str = "/api/specialists/{id}";
pub const SPACES: &str = "/api/spaces";
pub const SPACE: &str = "/api/spaces/{id}";
pub const PAGES: &str = "/api/spaces/{id}/pages";
pub const PAGE: &str = "/api/spaces/{id}/pages/{pageId}";
pub const EVENTS: &str = "/api/specialists/{id}/events";
pub const RUNS: &str = "/api/specialists/{id}/runs";
pub const RUN: &str = "/api/specialists/{id}/runs/{runId}";
pub const RUN_EVENTS: &str = "/api/specialists/{id}/runs/{runId}/events";
pub const RUN_CANCEL: &str = "/api/specialists/{id}/runs/{runId}/cancel";
pub const RUN_INTERRUPT: &str = "/api/specialists/{id}/runs/{runId}/interrupt";
pub const RUNS_ROUTES: &[&str] = &[RUNS, RUN, RUN_EVENTS, RUN_CANCEL, RUN_INTERRUPT];
pub const ROUTES: &[&str] = &[
    SPECIALISTS,
    SPECIALIST,
    EVENTS,
    RUNS,
    RUN,
    RUN_EVENTS,
    RUN_CANCEL,
    RUN_INTERRUPT,
    SPACES,
    SPACE,
    PAGES,
    PAGE,
];

/// Single owner check for whether the specialist runs API routes are mounted/served.
pub fn serves_runs() -> bool {
    RUNS_ROUTES.iter().all(|r| ROUTES.contains(r))
}

/// Bodies other than a page's: a few small fields.
const SMALL_BODY: usize = 64 * 1024;
/// A page's content may be 512 KiB; JSON escaping can nearly double it.
const PAGE_BODY: usize = 1024 * 1024 + 64 * 1024;

#[derive(Debug, PartialEq)]
enum Target {
    Specialists,
    Specialist(String),
    Events(String),
    Runs(String),
    Run(String, String),
    RunEvents(String, String),
    RunCancel(String, String),
    RunInterrupt(String, String),
    Spaces,
    Space(String),
    Pages(String),
    Page(String, String),
}

impl Target {
    fn allowed(&self) -> &'static [Method] {
        match self {
            Target::Specialists | Target::Runs(_) | Target::Spaces | Target::Pages(_) => {
                &[Method::GET, Method::POST]
            }
            Target::Events(_) | Target::Run(..) | Target::RunEvents(..) => &[Method::GET],
            Target::RunCancel(..) | Target::RunInterrupt(..) => &[Method::POST],
            Target::Specialist(_) | Target::Space(_) => {
                &[Method::GET, Method::PATCH, Method::DELETE]
            }
            Target::Page(..) => &[Method::GET, Method::PUT, Method::DELETE],
        }
    }
}

/// The target of a path, or `None` for one that names nothing: a trailing slash, an extra segment.
/// The ids are not checked here.
fn target(path: &str) -> Option<Target> {
    let rest = path.strip_prefix("/api/")?;
    let seg: Vec<&str> = rest.split('/').collect();
    if seg.iter().any(|s| s.is_empty()) {
        return None;
    }
    match seg.as_slice() {
        ["specialists"] => Some(Target::Specialists),
        ["specialists", id] => Some(Target::Specialist((*id).to_owned())),
        ["specialists", id, "events"] => Some(Target::Events((*id).to_owned())),
        ["specialists", id, "runs"] => Some(Target::Runs((*id).to_owned())),
        ["specialists", id, "runs", run_id] => {
            Some(Target::Run((*id).to_owned(), (*run_id).to_owned()))
        }
        ["specialists", id, "runs", run_id, "events"] => {
            Some(Target::RunEvents((*id).to_owned(), (*run_id).to_owned()))
        }
        ["specialists", id, "runs", run_id, "cancel"] => {
            Some(Target::RunCancel((*id).to_owned(), (*run_id).to_owned()))
        }
        ["specialists", id, "runs", run_id, "interrupt"] => {
            Some(Target::RunInterrupt((*id).to_owned(), (*run_id).to_owned()))
        }
        ["spaces"] => Some(Target::Spaces),
        ["spaces", id] => Some(Target::Space((*id).to_owned())),
        ["spaces", id, "pages"] => Some(Target::Pages((*id).to_owned())),
        ["spaces", id, "pages", page] => Some(Target::Page((*id).to_owned(), (*page).to_owned())),
        _ => None,
    }
}

fn ids_ok(t: &Target) -> bool {
    match t {
        Target::Specialists | Target::Spaces => true,
        Target::Specialist(a)
        | Target::Events(a)
        | Target::Runs(a)
        | Target::Space(a)
        | Target::Pages(a) => server_specialists::is_id(a),
        Target::Run(a, b)
        | Target::RunEvents(a, b)
        | Target::RunCancel(a, b)
        | Target::RunInterrupt(a, b)
        | Target::Page(a, b) => server_specialists::is_id(a) && server_specialists::is_id(b),
    }
}

fn failure(status: StatusCode, message: &str, code: &str) -> Response<Body> {
    reply::json(status, &json!({"error": message, "code": code}), true)
}

fn not_found() -> Response<Body> {
    failure(StatusCode::NOT_FOUND, "Not found", "not_found")
}

fn invalid(message: &str) -> Response<Body> {
    failure(StatusCode::BAD_REQUEST, message, "invalid_request")
}

fn method_not_allowed(allowed: &[Method]) -> Response<Body> {
    let mut res = failure(
        StatusCode::METHOD_NOT_ALLOWED,
        "method not allowed",
        "method_not_allowed",
    );
    let allow = allowed
        .iter()
        .map(Method::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if let Ok(v) = HeaderValue::from_str(&allow) {
        res.headers_mut().insert(header::ALLOW, v);
    }
    res
}

/// The store error as the answer. A stale write carries what the client needs to resolve it.
fn answer(e: &Error) -> Response<Body> {
    if matches!(e, Error::Fenced) {
        // core reads the fence's refusal as 409 `{fenced: true}` (write_fence.rs): not run.
        let mut res = Response::new(Body::from(r#"{"fenced":true}"#));
        *res.status_mut() = StatusCode::CONFLICT;
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        return res;
    }
    let mut body = serde_json::Map::new();
    body.insert("error".into(), json!(e.to_string()));
    body.insert("code".into(), json!(e.code()));
    let status = match e {
        Error::NotFound => StatusCode::NOT_FOUND,
        Error::Invalid(_) => StatusCode::BAD_REQUEST,
        Error::Limit { .. } | Error::SpaceNotEmpty | Error::Fenced => StatusCode::CONFLICT,
        Error::PageTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        Error::Stale { revision, version } => {
            if let Some(r) = revision {
                body.insert("revision".into(), json!(r));
            }
            if let Some(v) = version {
                body.insert("version".into(), json!(v));
            }
            StatusCode::CONFLICT
        }
        // noevia-rs#566 review: a bounded wait for a lock held by another save ran out; nothing done.
        Error::Busy => {
            let mut res = reply::json(StatusCode::SERVICE_UNAVAILABLE, &Value::Object(body), true);
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
            return res;
        }
        Error::Corrupt(_) | Error::Io(_) => {
            return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true)
        }
    };
    reply::json(status, &Value::Object(body), true)
}

fn ok(status: StatusCode, body: &Value) -> Response<Body> {
    reply::json(status, body, true)
}

fn page_json(row: &server_specialists::PageRow) -> Value {
    serde_json::to_value(row).unwrap_or(Value::Null)
}

async fn read_body(body: Body, max: usize) -> Result<Vec<u8>, Box<Response<Body>>> {
    match tokio::time::timeout(
        std::time::Duration::from_secs(10),
        axum::body::to_bytes(body, max),
    )
    .await
    {
        Ok(Ok(bytes)) => Ok(bytes.to_vec()),
        Ok(Err(e)) => {
            if e.into_inner().is::<http_body_util::LengthLimitError>() {
                Err(Box::new(failure(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Request exceeds size limit",
                    if max == PAGE_BODY {
                        "page_too_large"
                    } else {
                        "invalid_request"
                    },
                )))
            } else {
                Err(Box::new(invalid("invalid JSON")))
            }
        }
        Err(_) => Err(Box::new(invalid("invalid JSON"))),
    }
}

async fn json_body<T: DeserializeOwned>(body: Body, max: usize) -> Result<T, Box<Response<Body>>> {
    let bytes = read_body(body, max).await?;
    serde_json::from_slice(&bytes).map_err(|e| Box::new(invalid(&format!("invalid request: {e}"))))
}

fn query(parts: &axum::http::request::Parts) -> Vec<(String, String)> {
    url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes())
        .into_owned()
        .collect()
}

fn q_get<'a>(q: &'a [(String, String)], key: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// A `revision` from the query or a JSON body (a DELETE may carry either).
fn revision_of(q: &[(String, String)], body: &Value) -> Option<u64> {
    body.get("revision")
        .and_then(Value::as_u64)
        .or_else(|| q_get(q, "revision").and_then(|v| v.parse().ok()))
}

/// `withPages` from the query or a JSON body.
fn with_pages(q: &[(String, String)], body: &Value) -> bool {
    body.get("withPages")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || q_get(q, "withPages").is_some_and(|v| v == "true" || v == "1")
}

pub async fn serve(
    app: &Arc<App>,
    _conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let Some(data_dir) = app.config.data_dir.clone() else {
        return identity::Rejection::Unavailable.into_response();
    };
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let (gate_path, gate_creds) = (path.clone(), creds.clone());
    let id = match tokio::task::spawn_blocking(move || {
        layer.gate_blocking(&gate_creds, &gate_path, now)
    })
    .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    let Some(target) = target(&path) else {
        return not_found();
    };
    if !target.allowed().contains(&parts.method) {
        return method_not_allowed(target.allowed());
    }
    if !ids_ok(&target) {
        return not_found();
    }
    if let Err(response) = project_routes::ensure_account(
        app,
        &data_dir,
        &creds,
        &path,
        now,
        &id.user.id,
        id.account_role == server_auth::Role::Admin,
    )
    .await
    {
        return *response;
    }
    let Ok(dir) = server_projects::store::user_dir(&data_dir, &id.user.id) else {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true);
    };
    let store = Store::new(dir).with_backing(server_specialists::Backing {
        data_dir: data_dir.clone(),
        user_id: id.user.id.clone(),
    });
    let q = query(&parts);
    let method = parts.method;
    // A client that goes away cannot cancel a write half-way: the blocking task runs to its end.
    let last_event_id = parts
        .headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let result = match (target, method) {
        (Target::Events(spec_id), _) => events(store, spec_id, q_get(&q, "after")).await,
        (Target::Runs(spec_id), Method::GET) => list_runs(app, store, &id.user.id, spec_id).await,
        (Target::Runs(spec_id), _) => start_run(app, store, &id, spec_id, body).await,
        (Target::Run(spec_id, run_id), _) => {
            get_run(app, store, &id.user.id, spec_id, run_id).await
        }
        (Target::RunEvents(spec_id, run_id), _) => {
            let after = last_event_id.as_deref().or_else(|| q_get(&q, "after"));
            run_events(app, store, &id.user.id, spec_id, run_id, after).await
        }
        (Target::RunCancel(spec_id, run_id), _) => {
            cancel_run(app, store, &id.user.id, spec_id, run_id).await
        }
        (Target::RunInterrupt(spec_id, run_id), _) => {
            interrupt_run(app, store, &id.user.id, spec_id, run_id, body).await
        }
        (Target::Specialists, Method::GET) => {
            run(store, |s| {
                let l = s.list_specialists()?;
                Ok((
                    StatusCode::OK,
                    json!({"revision": l.revision, "specialists": l.specialists}),
                ))
            })
            .await
        }
        (Target::Specialists, _) => match json_body(body, SMALL_BODY).await {
            Ok(new) => {
                let new: server_specialists::NewSpecialist = new;
                let store = match with_toolboxes(app, store, new.toolboxes.as_deref()).await {
                    Ok(s) => s,
                    Err(r) => return *r,
                };
                run(store, move |s| {
                    let (revision, made) = s.create_specialist(new)?;
                    Ok((
                        StatusCode::CREATED,
                        json!({"revision": revision, "specialist": made}),
                    ))
                })
                .await
            }
            Err(r) => *r,
        },
        (Target::Specialist(id), Method::GET) => {
            run(store, move |s| {
                let (revision, v) = s.get_specialist(&id)?;
                Ok((
                    StatusCode::OK,
                    json!({"revision": revision, "specialist": v}),
                ))
            })
            .await
        }
        (Target::Specialist(id), Method::PATCH) => match json_body(body, SMALL_BODY).await {
            Ok(patch) => {
                let patch: server_specialists::SpecialistPatch = patch;
                let store = match with_toolboxes(app, store, patch.toolboxes.as_deref()).await {
                    Ok(s) => s,
                    Err(r) => return *r,
                };
                run(store, move |s| {
                    let (revision, v) = s.update_specialist(&id, patch)?;
                    Ok((
                        StatusCode::OK,
                        json!({"revision": revision, "specialist": v}),
                    ))
                })
                .await
            }
            Err(r) => *r,
        },
        (Target::Specialist(id), _) => {
            let body = optional_body(body).await;
            let Some(rev) = revision_of(&q, &body) else {
                return invalid("revision is required");
            };
            run(store, move |s| {
                let revision = s.delete_specialist(&id, rev)?;
                Ok((StatusCode::OK, json!({"ok": true, "revision": revision})))
            })
            .await
        }
        (Target::Spaces, Method::GET) => {
            run(store, |s| {
                let l = s.list_spaces()?;
                Ok((
                    StatusCode::OK,
                    json!({"revision": l.revision, "spaces": l.spaces}),
                ))
            })
            .await
        }
        (Target::Spaces, _) => match json_body(body, SMALL_BODY).await {
            Ok(new) => {
                run(store, move |s| {
                    let (revision, v) = s.create_space(new)?;
                    Ok((
                        StatusCode::CREATED,
                        json!({"revision": revision, "space": v}),
                    ))
                })
                .await
            }
            Err(r) => *r,
        },
        (Target::Space(id), Method::GET) => {
            run(store, move |s| {
                let (revision, v) = s.get_space(&id)?;
                Ok((StatusCode::OK, json!({"revision": revision, "space": v})))
            })
            .await
        }
        (Target::Space(id), Method::PATCH) => match json_body(body, SMALL_BODY).await {
            Ok(patch) => {
                run(store, move |s| {
                    let (revision, v) = s.update_space(&id, patch)?;
                    Ok((StatusCode::OK, json!({"revision": revision, "space": v})))
                })
                .await
            }
            Err(r) => *r,
        },
        (Target::Space(id), _) => {
            let body = optional_body(body).await;
            let Some(rev) = revision_of(&q, &body) else {
                return invalid("revision is required");
            };
            let with = with_pages(&q, &body);
            run(store, move |s| {
                let revision = s.delete_space(&id, rev, with)?;
                Ok((StatusCode::OK, json!({"ok": true, "revision": revision})))
            })
            .await
        }
        (Target::Pages(space), Method::GET) => {
            let limit = match q_get(&q, "limit") {
                None => None,
                Some(v) => match v.parse::<usize>() {
                    Ok(n) => Some(n),
                    Err(_) => return invalid("limit must be a number"),
                },
            };
            let offset = match q_get(&q, "offset") {
                None => 0,
                Some(v) => match v.parse::<usize>() {
                    Ok(n) => n,
                    Err(_) => return invalid("offset must be a number"),
                },
            };
            let needle = q_get(&q, "q").map(str::to_owned);
            let after = q_get(&q, "cursor").map(str::to_owned);
            run(store, move |s| {
                let l = s.list_pages(&space, needle.as_deref(), limit, offset, after.as_deref())?;
                let pages: Vec<Value> = l.pages.iter().map(page_json).collect();
                let mut answer = serde_json::Map::new();
                answer.insert("pages".into(), json!(pages));
                answer.insert("truncated".into(), json!(l.truncated));
                answer.insert("total".into(), json!(l.total));
                // sbstndalton/noevia#2453: `?cursor=` goes on past what this answer looked at.
                if let Some(cursor) = l.cursor {
                    answer.insert("cursor".into(), json!(cursor));
                }
                Ok((StatusCode::OK, Value::Object(answer)))
            })
            .await
        }
        (Target::Pages(space), _) => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct New {
                title: String,
                content: String,
            }
            match json_body::<New>(body, PAGE_BODY).await {
                Ok(new) => {
                    run(store, move |s| {
                        let w = s.create_page(&space, &new.title, &new.content, "you")?;
                        Ok((StatusCode::CREATED, json!({"page": page_json(&w.page)})))
                    })
                    .await
                }
                Err(r) => *r,
            }
        }
        (Target::Page(space, page), Method::GET) => {
            run(store, move |s| {
                let (row, content) = s.get_page(&space, &page)?;
                Ok((
                    StatusCode::OK,
                    json!({"page": page_json(&row), "content": content}),
                ))
            })
            .await
        }
        (Target::Page(space, page), Method::PUT) => {
            match json_body::<server_specialists::PagePut>(body, PAGE_BODY).await {
                Ok(put) => {
                    run(store, move |s| {
                        let w = s.put_page(&space, &page, put, "you")?;
                        let status = if w.created {
                            StatusCode::CREATED
                        } else {
                            StatusCode::OK
                        };
                        Ok((
                            status,
                            json!({"page": page_json(&w.page), "changed": w.changed}),
                        ))
                    })
                    .await
                }
                Err(r) => *r,
            }
        }
        (Target::Page(space, page), _) => {
            run(store, move |s| {
                s.delete_page(&space, &page)?;
                Ok((StatusCode::OK, json!({"ok": true})))
            })
            .await
        }
    };
    result
}

/// A DELETE's optional JSON body: `{}` when it has none or it is not an object.
async fn optional_body(body: Body) -> Value {
    match read_body(body, SMALL_BODY).await {
        Ok(bytes) if !bytes.is_empty() => serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// The store told which toolboxes the account may give a coworker, when a request names any: the
/// catalogue's boxes except the connectors (a connector's on/off is Settings', as in core's
/// `sanitizeToolboxes`). A catalogue that is not ready is a 503 asking to retry, never a guess.
async fn with_toolboxes(
    app: &Arc<App>,
    store: Store,
    wanted: Option<&[String]>,
) -> Result<Store, Box<Response<Body>>> {
    if wanted.is_none_or(<[String]>::is_empty) {
        return Ok(store);
    }
    let Some(ids) = known_toolboxes(app).await else {
        let mut res = failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "The tool list is being prepared. Try again in a moment.",
            "tools_unavailable",
        );
        res.headers_mut()
            .insert("retry-after", HeaderValue::from_static("2"));
        return Err(Box::new(res));
    };
    Ok(store.with_known_toolboxes(ids))
}

#[cfg(feature = "rust-storage-reads")]
async fn known_toolboxes(app: &Arc<App>) -> Option<Vec<String>> {
    let catalogue = crate::mcp_discovery::read(app).await?;
    Some(
        catalogue
            .boxes
            .iter()
            .filter(|b| !catalogue.connector_boxes.contains(&b.id))
            .map(|b| b.id.clone())
            .collect(),
    )
}

/// A build without tool discovery cannot vouch for any toolbox.
#[cfg(not(feature = "rust-storage-reads"))]
async fn known_toolboxes(_app: &Arc<App>) -> Option<Vec<String>> {
    None
}

/// `POST /v1/specialists/page-save { user, projectId, chatId, spaceId?, title, content }` on the
/// internal store (behind the store secret, loopback only): the coworker conversation's
/// `space_page_save` tool, called by Node's chat loop. A thin wrapper: the grants, the limits and
/// the same-draft rule are all in `server_specialists::tools`. `user` is the account the chat loop
/// already authenticated; the ids are checked against that account's own record, so another
/// account's ids resolve to nothing (404).
///
/// noevia-rs#566: a save carrying `writeFence` (core's lease for the call's write fence, write_fence.rs) is
/// written only if core still holds that fence open when asked right before the write; else 409 `{fenced: true}`.
/// noevia#3114: a save is a write, and core sends every one with its lease: one without `writeFence` is refused
/// (409 `{fenced: true, error: "missing writeFence"}`), nothing written.
pub async fn page_save_internal(
    app: Option<Arc<App>>,
    data_dir: std::path::PathBuf,
    raw: &[u8],
) -> Response<Body> {
    page_save_with(
        page_saves(),
        data_dir,
        raw,
        |lease| crate::write_fence::WriteFence::of_core(app.clone(), lease),
        Lease::Required,
    )
    .await
}

/// Whether a page save must carry `writeFence` (noevia#3114).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lease {
    /// The internal route (core's sends): a save without one is refused.
    Required,
    /// This front's own executor (tool_runner.rs), which composes the call's fence itself, and the tests.
    Optional,
}

/// noevia#3114: the answer to a save without `writeFence` on the internal route (core reads it as not run).
fn missing_lease() -> Response<Body> {
    let mut res = Response::new(Body::from(
        serde_json::json!({"fenced": true, "error": crate::write_fence::MISSING}).to_string(),
    ));
    *res.status_mut() = StatusCode::CONFLICT;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    res
}

/// The longest a page save waits under the writer lock for core's fence answer (its own check gives up at 5 s).
const UNDER_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(6);

/// Page saves in flight at once, over all accounts and for one account. Sealed: no request or setting raises them.
const PAGE_SAVES: usize = 32;
const PAGE_SAVES_PER_ACCOUNT: usize = 4;

/// noevia-rs#566 review: the page saves admitted to the blocking pool. A save may wait there for its account's
/// lock, its file's lock and core's fence answer, so it takes a place here first, without waiting: none free for
/// its account or at all is 503 at once, nothing queued. One account can fill only its own places, so its slow
/// saves never hold up another account's.
#[derive(Debug)]
pub struct PageSaveAdmission {
    all: usize,
    per_account: usize,
    held: std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, usize>>,
}

/// One admitted save's place, given back when the blocking work ends (dropped there, not with the request).
#[derive(Debug)]
struct PageSavePlace {
    of: Arc<PageSaveAdmission>,
    account: std::path::PathBuf,
}

impl PageSaveAdmission {
    pub fn new(all: usize, per_account: usize) -> Arc<Self> {
        Arc::new(Self {
            all,
            per_account,
            held: std::sync::Mutex::default(),
        })
    }

    fn held(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<std::path::PathBuf, usize>> {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The saves holding a place now.
    pub fn in_flight(&self) -> usize {
        self.held().values().sum()
    }

    fn admit(self: &Arc<Self>, account: &std::path::Path) -> Option<PageSavePlace> {
        let mut held = self.held();
        let mine = held.get(account).copied().unwrap_or(0);
        if mine >= self.per_account || held.values().sum::<usize>() >= self.all {
            return None;
        }
        held.insert(account.to_path_buf(), mine + 1);
        Some(PageSavePlace {
            of: Arc::clone(self),
            account: account.to_path_buf(),
        })
    }
}

impl Drop for PageSavePlace {
    fn drop(&mut self) {
        let mut held = self.of.held();
        match held.get_mut(&self.account) {
            Some(n) if *n > 1 => *n -= 1,
            _ => {
                held.remove(&self.account);
            }
        }
    }
}

fn page_saves() -> &'static Arc<PageSaveAdmission> {
    static ALL: std::sync::OnceLock<Arc<PageSaveAdmission>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| PageSaveAdmission::new(PAGE_SAVES, PAGE_SAVES_PER_ACCOUNT))
}

/// [`page_save_internal`] with the fence a lease names made by `fence_of` (the tests' fence).
pub async fn page_save_fenced(
    data_dir: std::path::PathBuf,
    raw: &[u8],
    fence_of: impl FnOnce(String) -> crate::write_fence::WriteFence,
) -> Response<Body> {
    page_save_admitted(page_saves(), data_dir, raw, fence_of).await
}

/// [`page_save_fenced`] admitted by `admission` (the server's own, or a test's).
pub async fn page_save_admitted(
    admission: &Arc<PageSaveAdmission>,
    data_dir: std::path::PathBuf,
    raw: &[u8],
    fence_of: impl FnOnce(String) -> crate::write_fence::WriteFence,
) -> Response<Body> {
    page_save_with(admission, data_dir, raw, fence_of, Lease::Optional).await
}

async fn page_save_with(
    admission: &Arc<PageSaveAdmission>,
    data_dir: std::path::PathBuf,
    raw: &[u8],
    fence_of: impl FnOnce(String) -> crate::write_fence::WriteFence,
    need: Lease,
) -> Response<Body> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Call {
        user: String,
        project_id: String,
        chat_id: String,
        #[serde(default)]
        write_fence: Option<String>,
        #[serde(flatten)]
        page: server_specialists::tools::SavePage,
    }
    let Ok(call) = serde_json::from_slice::<Call>(raw) else {
        return invalid("invalid request");
    };
    if call
        .write_fence
        .as_deref()
        .is_some_and(|id| !crate::write_fence::is_lease(id))
    {
        return invalid("invalid writeFence");
    }
    let lease = call.write_fence.clone();
    let Ok(dir) = server_projects::store::user_dir(&data_dir, &call.user) else {
        return invalid("invalid user");
    };
    if need == Lease::Required && lease.is_none() {
        return missing_lease();
    }
    // Before the blocking pool and before the fence is made: no place, no work.
    let Some(place) = admission.admit(&dir) else {
        return answer(&Error::Busy);
    };
    let fence = lease.map(fence_of);
    let runtime = tokio::runtime::Handle::current();
    let store = Store::new(dir);
    run(store, move |s| {
        let _place = place;
        // Review B1: asked on the blocking thread holding the account's lock and the destination file's writer
        // lock, right before the write, so a save queued behind another (or behind either lock) cannot land after
        // a revoke. Only that account and that file are held over the ask, and every wait for them is bounded
        // (503 busy). The ask runs on the runtime and is waited for with a deadline that needs no runtime; no
        // answer by then is closed.
        let may_write = || match &fence {
            Some(fence) => {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                let fence = fence.clone();
                let ask = runtime.spawn(async move {
                    let _ = tx.send(fence.open().await);
                });
                let open = rx.recv_timeout(UNDER_LOCK_WAIT).unwrap_or(false);
                ask.abort();
                open
            }
            None => true,
        };
        let saved =
            s.space_page_save_checked(&call.project_id, &call.chat_id, &call.page, may_write)?;
        Ok((
            StatusCode::OK,
            serde_json::to_value(saved).unwrap_or(Value::Null),
        ))
    })
    .await
}

/// The conversation of coworker `id` as `text/event-stream`, the replay form (slice 5). The
/// whole body is built inside the blocking task, from a read that holds no lock, so nothing the
/// client does while receiving it can hold the account's lock. There is no live tail: the chat
/// loop is still Node's, so a reply under way shows up here once it is saved.
async fn events(store: Store, id: String, after: Option<&str>) -> Response<Body> {
    let after = after.map(str::to_owned);
    let built = tokio::task::spawn_blocking(move || {
        let history = store.conversation(&id)?;
        let events = server_specialists::events::translate(&id, &history, after.as_deref());
        Ok::<_, Error>(events.map(|events| {
            events
                .iter()
                .filter_map(server_specialists::events::frame)
                .collect::<String>()
        }))
    })
    .await;
    let text = match built {
        Ok(Ok(Ok(text))) => text,
        Ok(Ok(Err(server_specialists::events::UnknownAfter))) => {
            return invalid("after is not a message of this conversation")
        }
        Ok(Err(e)) => return answer(&e),
        Err(_) => return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true),
    };
    let mut res = Response::new(Body::from(text));
    let h = res.headers_mut();
    reply::security_headers(h, true);
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    h.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    res
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartRunRequest {
    message: String,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    space_ids: Option<Vec<String>>,
}

async fn ensure_specialist_exists(
    store: Store,
    id: String,
) -> Result<server_specialists::Specialist, Box<Response<Body>>> {
    match tokio::task::spawn_blocking(move || {
        let (_, specialist) = store.get_specialist(&id)?;
        Ok::<_, Error>(specialist)
    })
    .await
    {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(Box::new(answer(&e))),
        Err(_) => Err(Box::new(reply::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal error",
            true,
        ))),
    }
}

async fn ensure_specialist_with_history(
    store: Store,
    id: String,
) -> Result<(server_specialists::Specialist, Vec<js_json::JValue>), Box<Response<Body>>> {
    match tokio::task::spawn_blocking(move || {
        let (_, specialist) = store.get_specialist(&id)?;
        let history = store.conversation(&id)?;
        Ok::<_, Error>((specialist, history))
    })
    .await
    {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(Box::new(answer(&e))),
        Err(_) => Err(Box::new(reply::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal error",
            true,
        ))),
    }
}

async fn start_run(
    app: &Arc<App>,
    store: Store,
    authn: &server_auth::Identity,
    spec_id: String,
    body: Body,
) -> Response<Body> {
    if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &authn.user.id).await {
        return refused;
    }
    let req: StartRunRequest = match json_body(body, 256 * 1024).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let message = req.message.trim().to_owned();
    if message.is_empty() {
        return invalid("message is required");
    }
    let run_id = match req.run_id {
        Some(r) => {
            if !server_specialists::is_id(&r) {
                return invalid("runId must be a lowercase UUID");
            }
            r
        }
        None => server_specialists::new_id(),
    };
    if let Some(m) = req.model.as_deref() {
        if m.is_empty() || m.encode_utf16().count() > crate::chat_model::MODEL_MAX_UNITS {
            return invalid("model is invalid");
        }
    }
    let (specialist, history) = match ensure_specialist_with_history(store, spec_id.clone()).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    if let Some(space_ids) = req.space_ids.as_ref() {
        if !space_ids.is_empty() {
            return invalid("spaceIds narrowing is not supported yet");
        }
    }
    let backing_chat_id = specialist
        .chat_id
        .clone()
        .unwrap_or_else(|| server_specialists::backing::chat_id_of(&spec_id));
    if let Some(c) = req.chat_id.as_deref() {
        let trimmed = c.trim();
        if trimmed.is_empty() || trimmed != backing_chat_id {
            return invalid("chatId must match the specialist's backing chatId");
        }
    }
    let chat_id = backing_chat_id;
    let project_id = specialist
        .project_id
        .clone()
        .unwrap_or_else(|| server_specialists::backing::project_id_of(&spec_id));

    let reservation =
        match app
            .specialist_runs
            .reserve(&authn.user.id, &spec_id, run_id, chat_id.clone())
        {
            Ok(r) => r,
            Err(crate::specialist_runs::ConflictKind::ActiveRunExists) => {
                return failure(
                    StatusCode::CONFLICT,
                    "A run is already active for this specialist",
                    "run_conflict",
                )
            }
            Err(crate::specialist_runs::ConflictKind::DuplicateRunId) => {
                return failure(StatusCode::CONFLICT, "Duplicate runId", "run_conflict")
            }
            Err(crate::specialist_runs::ConflictKind::Busy) => {
                return failure(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Too many specialist runs in progress or cached",
                    "busy",
                )
            }
        };

    let mut turn_body = serde_json::Map::new();
    turn_body.insert("message".into(), json!(message));
    turn_body.insert("projectId".into(), json!(project_id));
    turn_body.insert("chatId".into(), json!(chat_id));
    if !history.is_empty() {
        let converted: Vec<Value> = history
            .iter()
            .filter_map(|v| js_json::stringify(v).and_then(|s| serde_json::from_str(&s).ok()))
            .collect();
        turn_body.insert("history".into(), Value::Array(converted));
    }
    if let Some(m) = req.model.as_deref() {
        turn_body.insert("model".into(), json!(m));
    }
    let turn_bytes = serde_json::to_vec(&Value::Object(turn_body)).unwrap_or_default();

    // noevia#4088: the run is a turn of the assistant's one conversation. What was asked is saved first, as the web
    // client saves a chat message, and the front saves the reply, since the run's reader saves neither.
    let asked = save_asked(app, &authn.user.id, &chat_id, &message).await;
    let keeper = crate::chat_detach::Detach::held_by_front(&authn.user.id, &chat_id);

    match crate::chat_prepare_native::try_serve(app, authn, &turn_bytes, Some(Arc::clone(&keeper)))
        .await
    {
        crate::chat_prepare_native::Outcome::Response(res)
            if res.status() == StatusCode::OK && crate::chat_wire::is_ndjson(res.headers()) =>
        {
            let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
            match reservation.commit(cancel_tx) {
                crate::specialist_runs::CommitOutcome::Started(handle, summary) => {
                    crate::egress::spawn_in_context(crate::specialist_runs::drive_run(
                        handle,
                        res.into_body(),
                        cancel_rx,
                        keeper,
                    ));
                    ok(StatusCode::CREATED, &json!({ "run": summary }))
                }
                crate::specialist_runs::CommitOutcome::CancelledBeforeStart(_) => {
                    never_started(asked, &keeper).await;
                    drop(res);
                    failure(
                        StatusCode::CONFLICT,
                        "Run was cancelled before starting",
                        "run_conflict",
                    )
                }
            }
        }
        crate::chat_prepare_native::Outcome::Response(res) => {
            drop(reservation);
            take_back(asked).await;
            res
        }
        // noevia-web#337: a turn the native preparation leaves to core is not run. A run is driven from the native
        // NDJSON answer (specialist_runs `drive_run`), and the relay to core that a home chat falls back to needs
        // what only `/api/chat` holds (the admission lease, the per-start loopback secret, core's hand-off back to
        // the native executor); core keeps no run of its own to cancel, interrupt or resume. So the person gets a
        // plain answer, and the defer reason goes to the log only.
        crate::chat_prepare_native::Outcome::Defer(reason) => {
            drop(reservation);
            take_back(asked).await;
            eprintln!(
                "specialist run: {}",
                crate::chat_prepare_native::deferred_line(reason)
            );
            failure(
                StatusCode::SERVICE_UNAVAILABLE,
                RUN_NOT_SERVED,
                "not_served",
            )
        }
    }
}

/// The message a run saved.
struct Asked {
    data_dir: std::path::PathBuf,
    user: String,
    chat: String,
    /// The transcript's revision with the message in it.
    revision: String,
}

/// Adds `message` to the end of the assistant's conversation (noevia#4088). `None` when nothing was written: the
/// run still goes ahead, and the failure goes to the log.
async fn save_asked(app: &Arc<App>, user: &str, chat: &str, message: &str) -> Option<Asked> {
    use server_projects::transcript::{self, Base, Origin, Saved};
    let data_dir = app.config.data_dir.clone()?;
    let (user, chat, message) = (user.to_owned(), chat.to_owned(), message.to_owned());
    tokio::task::spawn_blocking(move || {
        // A save from another tab between the read and the write is read again, not overwritten.
        for _ in 0..3 {
            let current = transcript::read(&data_dir, &user, &chat)
                .map_err(|e| eprintln!("specialist run: conversation not read: {e:?}"))
                .ok()?;
            let mut next = match current.history {
                JValue::Arr(messages) => messages,
                _ => Vec::new(),
            };
            next.push(JValue::obj([
                ("role", JValue::from("user")),
                ("content", JValue::from(message.as_str())),
                ("at", JValue::Num(crate::identity::now_ms() as f64)),
            ]));
            let base = Base::Revision(current.revision);
            match transcript::write_as(&data_dir, &user, &chat, &next, &base, None, Origin::Turn) {
                Ok(Saved::Saved { revision }) => {
                    return Some(Asked {
                        data_dir,
                        user,
                        chat,
                        revision,
                    })
                }
                Ok(Saved::Conflict { .. }) => {}
                Ok(Saved::Deleted) => return None,
                Err(e) => {
                    eprintln!("specialist run: message not saved: {e:?}");
                    return None;
                }
            }
        }
        eprintln!("specialist run: message not saved: the conversation kept changing");
        None
    })
    .await
    .ok()
    .flatten()
}

/// noevia#4088: a run cancelled before it started answered nothing: what was asked is taken back, as for a
/// refused turn, and the turn is stopped, which dropping its answer would not do for a held one.
async fn never_started(asked: Option<Asked>, keeper: &crate::chat_detach::Detach) {
    take_back(asked).await;
    keeper.stop();
}

/// Takes a refused run's message out again. All or nothing: the save holds only while the conversation is still
/// exactly as [`save_asked`] left it, so a change made since is never overwritten. Only the last entry goes, so
/// entries the chat cap archived in the meantime stay archived once.
async fn take_back(asked: Option<Asked>) {
    use server_projects::transcript::{self, Base, Origin, Saved};
    let Some(a) = asked else { return };
    let _ = tokio::task::spawn_blocking(move || {
        let current = match transcript::read(&a.data_dir, &a.user, &a.chat) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("specialist run: refused message not taken back: {e:?}");
                return;
            }
        };
        let JValue::Arr(mut messages) = current.history else {
            return;
        };
        messages.pop();
        let base = Base::Revision(a.revision);
        match transcript::write_as(
            &a.data_dir,
            &a.user,
            &a.chat,
            &messages,
            &base,
            None,
            Origin::Turn,
        ) {
            Ok(Saved::Saved { .. } | Saved::Deleted) => {}
            Ok(Saved::Conflict { .. }) => {
                eprintln!("specialist run: refused message kept: the conversation changed")
            }
            Err(e) => eprintln!("specialist run: refused message not taken back: {e:?}"),
        }
    })
    .await;
}

/// What a run start answers when its turn cannot be served here (noevia-web#337).
pub const RUN_NOT_SERVED: &str =
    "This assistant can't answer with your current settings yet (for example a routing mode that sends this message to the cloud). Your home chat can.";

async fn list_runs(app: &Arc<App>, store: Store, user_id: &str, spec_id: String) -> Response<Body> {
    if let Err(r) = ensure_specialist_exists(store, spec_id.clone()).await {
        return *r;
    }
    let (runs, active_run_id) = app.specialist_runs.list(user_id, &spec_id);
    ok(
        StatusCode::OK,
        &json!({ "runs": runs, "activeRunId": active_run_id }),
    )
}

async fn get_run(
    app: &Arc<App>,
    store: Store,
    user_id: &str,
    spec_id: String,
    run_id: String,
) -> Response<Body> {
    if let Err(r) = ensure_specialist_exists(store, spec_id.clone()).await {
        return *r;
    }
    let Some(run) = app.specialist_runs.get(user_id, &spec_id, &run_id) else {
        return not_found();
    };
    ok(StatusCode::OK, &json!({ "run": run }))
}

async fn run_events(
    app: &Arc<App>,
    store: Store,
    user_id: &str,
    spec_id: String,
    run_id: String,
    after: Option<&str>,
) -> Response<Body> {
    if let Err(r) = ensure_specialist_exists(store, spec_id.clone()).await {
        return *r;
    }
    match app
        .specialist_runs
        .subscribe(user_id, &spec_id, &run_id, after)
    {
        crate::specialist_runs::SubscribeOutcome::NotFound => not_found(),
        crate::specialist_runs::SubscribeOutcome::InvalidAfter => failure(
            StatusCode::BAD_REQUEST,
            "after is not a known event of this run",
            "invalid_after",
        ),
        crate::specialist_runs::SubscribeOutcome::Stream(stream) => {
            let mut res = Response::new(Body::from_stream(stream));
            let h = res.headers_mut();
            reply::security_headers(h, true);
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-cache, no-transform"),
            );
            h.insert(
                header::HeaderName::from_static("x-accel-buffering"),
                HeaderValue::from_static("no"),
            );
            res
        }
    }
}

async fn cancel_run(
    app: &Arc<App>,
    store: Store,
    user_id: &str,
    spec_id: String,
    run_id: String,
) -> Response<Body> {
    if let Err(r) = ensure_specialist_exists(store, spec_id.clone()).await {
        return *r;
    }
    match app.specialist_runs.cancel(user_id, &spec_id, &run_id) {
        crate::specialist_runs::CancelOutcome::NotFound => not_found(),
        crate::specialist_runs::CancelOutcome::AlreadyTerminal => failure(
            StatusCode::CONFLICT,
            "Run is already terminal",
            "run_conflict",
        ),
        crate::specialist_runs::CancelOutcome::Cancelled => ok(
            StatusCode::OK,
            &json!({ "ok": true, "runId": run_id, "status": "cancelled" }),
        ),
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
enum InterruptRequest {
    Interrupt,
    Resume {
        #[serde(rename = "interruptId")]
        interrupt_id: String,
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        approved: bool,
        #[serde(default)]
        answer: Option<Value>,
    },
}

enum ApprovalResolveError {
    Missing,
    Choice,
    Unavailable,
}

/// Test hooks compiled in debug builds only (`cargo test` and CI replays); release builds have
/// neither the module nor the call sites.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub mod hooks {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    type DecideHook = Arc<dyn Fn() -> bool + Send + Sync>;
    type FinishHook = Arc<dyn Fn(bool) + Send + Sync>;

    static ON_DECIDE: Mutex<Option<HashMap<PathBuf, DecideHook>>> = Mutex::new(None);
    static ON_FINISH_RESUME: Mutex<Option<HashMap<PathBuf, FinishHook>>> = Mutex::new(None);

    /// Registers a hook called inside `resolve_approval_sync` for `data_dir`.
    /// Returning `false` aborts resolution with `ApprovalResolveError::Unavailable`.
    pub fn on_decide(data_dir: &Path, hook: impl Fn() -> bool + Send + Sync + 'static) {
        if let Ok(mut map) = ON_DECIDE.lock() {
            map.get_or_insert_with(HashMap::new)
                .insert(data_dir.to_path_buf(), Arc::new(hook));
        }
    }

    pub fn clear_decide(data_dir: &Path) {
        if let Ok(mut map) = ON_DECIDE.lock() {
            if let Some(m) = map.as_mut() {
                m.remove(data_dir);
            }
        }
    }

    pub(super) fn decide(data_dir: Option<&Path>) -> bool {
        let Some(dir) = data_dir else {
            return true;
        };
        let hook = ON_DECIDE
            .lock()
            .ok()
            .and_then(|map| map.as_ref().and_then(|m| m.get(dir).cloned()));
        hook.is_none_or(|h| h())
    }

    /// Registers a hook called after `finish_resume` completes for `data_dir`.
    pub fn on_finish_resume(data_dir: &Path, hook: impl Fn(bool) + Send + Sync + 'static) {
        if let Ok(mut map) = ON_FINISH_RESUME.lock() {
            map.get_or_insert_with(HashMap::new)
                .insert(data_dir.to_path_buf(), Arc::new(hook));
        }
    }

    pub fn clear_finish_resume(data_dir: &Path) {
        if let Ok(mut map) = ON_FINISH_RESUME.lock() {
            if let Some(m) = map.as_mut() {
                m.remove(data_dir);
            }
        }
    }

    pub(super) fn finish_resume(data_dir: Option<&Path>, resolved: bool) {
        let Some(dir) = data_dir else {
            return;
        };
        let hook = ON_FINISH_RESUME
            .lock()
            .ok()
            .and_then(|map| map.as_ref().and_then(|m| m.get(dir).cloned()));
        if let Some(hook) = hook {
            hook(resolved);
        }
    }
}

fn resolve_approval_sync(
    app: &App,
    user_id: &str,
    approval_id: &str,
    approved: bool,
) -> Result<(), ApprovalResolveError> {
    #[cfg(debug_assertions)]
    if !hooks::decide(app.config.data_dir.as_deref()) {
        return Err(ApprovalResolveError::Unavailable);
    }
    use crate::approval_registry::DecideError;
    let decision = if approved { "approve" } else { "deny" };
    let writer = app
        .writes
        .writer()
        .map_err(|_| ApprovalResolveError::Unavailable)?;
    writer
        .write(|tx| {
            let active = tx.reader().row(
                "SELECT id FROM users WHERE id=?1 AND (disabled_at IS NULL OR disabled_at=0)",
                [user_id],
                |row| row.get::<_, String>(0),
            )?;
            if active.is_none() {
                return Ok(Err(ApprovalResolveError::Missing));
            }
            Ok(
                match app
                    .approvals
                    .decide(user_id, approval_id, decision, false, None)
                {
                    Ok(()) => Ok(()),
                    Err(DecideError::Missing) => Err(ApprovalResolveError::Missing),
                    Err(DecideError::Choice) => Err(ApprovalResolveError::Choice),
                    Err(DecideError::Unavailable) => Err(ApprovalResolveError::Unavailable),
                },
            )
        })
        .map_err(|_| ApprovalResolveError::Unavailable)?
}

fn finish_resume_with_hook(
    app: &App,
    user_id: &str,
    spec_id: &str,
    run_id: &str,
    interrupt_id: &str,
    tool_call_id: &str,
    resolved: bool,
) -> Option<crate::specialist_runs::RunStatus> {
    let status = app.specialist_runs.finish_resume(
        user_id,
        spec_id,
        run_id,
        interrupt_id,
        tool_call_id,
        resolved,
    );
    #[cfg(debug_assertions)]
    hooks::finish_resume(app.config.data_dir.as_deref(), resolved);
    status
}

struct ResumeInFlightGuard<'a> {
    app: &'a App,
    user_id: &'a str,
    spec_id: &'a str,
    run_id: &'a str,
    interrupt_id: &'a str,
    tool_call_id: &'a str,
    armed: bool,
}

impl Drop for ResumeInFlightGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            finish_resume_with_hook(
                self.app,
                self.user_id,
                self.spec_id,
                self.run_id,
                self.interrupt_id,
                self.tool_call_id,
                false,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn resolve_and_finish_resume(
    app: &Arc<App>,
    user_id: &str,
    spec_id: &str,
    run_id: &str,
    interrupt_id: &str,
    tool_call_id: &str,
    approval_id: &str,
    approved: bool,
) -> (
    Result<(), ApprovalResolveError>,
    Option<crate::specialist_runs::RunStatus>,
) {
    let app_task = Arc::clone(app);
    let user = user_id.to_owned();
    let spec = spec_id.to_owned();
    let run = run_id.to_owned();
    let int_id = interrupt_id.to_owned();
    let call_id = tool_call_id.to_owned();
    let app_id = approval_id.to_owned();
    // Run decide and finish_resume together inside spawn_blocking so an HTTP client disconnect
    // (dropping the handler future) cannot leave PendingState::InFlight wedged.
    match tokio::task::spawn_blocking(move || {
        let mut guard = ResumeInFlightGuard {
            app: &app_task,
            user_id: &user,
            spec_id: &spec,
            run_id: &run,
            interrupt_id: &int_id,
            tool_call_id: &call_id,
            armed: true,
        };
        let res = resolve_approval_sync(&app_task, &user, &app_id, approved);
        let resolved = matches!(res, Ok(()) | Err(ApprovalResolveError::Missing));
        guard.armed = false;
        let status =
            finish_resume_with_hook(&app_task, &user, &spec, &run, &int_id, &call_id, resolved);
        (res, status)
    })
    .await
    {
        Ok(out) => out,
        Err(err) => {
            if err.is_cancelled() {
                finish_resume_with_hook(
                    app,
                    user_id,
                    spec_id,
                    run_id,
                    interrupt_id,
                    tool_call_id,
                    false,
                );
            }
            (Err(ApprovalResolveError::Unavailable), None)
        }
    }
}

async fn interrupt_run(
    app: &Arc<App>,
    store: Store,
    user_id: &str,
    spec_id: String,
    run_id: String,
    body: Body,
) -> Response<Body> {
    if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, user_id).await {
        return refused;
    }
    let req: InterruptRequest = match json_body(body, SMALL_BODY).await {
        Ok(r) => r,
        Err(r) => return *r,
    };
    if let Err(r) = ensure_specialist_exists(store, spec_id.clone()).await {
        return *r;
    }
    match req {
        InterruptRequest::Interrupt => {
            match app.specialist_runs.interrupt(user_id, &spec_id, &run_id) {
                crate::specialist_runs::InterruptOutcome::NotFound => not_found(),
                crate::specialist_runs::InterruptOutcome::AlreadyTerminal => failure(
                    StatusCode::CONFLICT,
                    "Run is already terminal",
                    "run_conflict",
                ),
                crate::specialist_runs::InterruptOutcome::Interrupted(status) => ok(
                    StatusCode::OK,
                    &json!({ "ok": true, "runId": run_id, "status": status }),
                ),
            }
        }
        InterruptRequest::Resume {
            interrupt_id,
            tool_call_id,
            approved,
            answer,
        } => {
            if interrupt_id.trim().is_empty() || tool_call_id.trim().is_empty() {
                return invalid("interruptId and toolCallId are required");
            }
            if answer.is_some() {
                return invalid("answer is not supported yet");
            }
            let approval_id = match app.specialist_runs.prepare_resume(
                user_id,
                &spec_id,
                &run_id,
                &interrupt_id,
                &tool_call_id,
            ) {
                crate::specialist_runs::PrepareResumeOutcome::NotFound => return not_found(),
                crate::specialist_runs::PrepareResumeOutcome::AlreadyTerminal => {
                    return failure(
                        StatusCode::CONFLICT,
                        "Run is already terminal",
                        "run_conflict",
                    )
                }
                crate::specialist_runs::PrepareResumeOutcome::UnknownInterrupt => {
                    return invalid("Unknown interruptId or toolCallId")
                }
                crate::specialist_runs::PrepareResumeOutcome::AlreadyResolved => {
                    return failure(
                        StatusCode::CONFLICT,
                        "Interrupt already resolved",
                        "run_conflict",
                    )
                }
                crate::specialist_runs::PrepareResumeOutcome::Ready { approval_id } => approval_id,
            };
            let (res, status) = resolve_and_finish_resume(
                app,
                user_id,
                &spec_id,
                &run_id,
                &interrupt_id,
                &tool_call_id,
                &approval_id,
                approved,
            )
            .await;
            match res {
                Ok(()) => {
                    // Active runs are never evicted; None only occurs if a terminal run expired
                    // and was evicted while decide ran, so Finished is the safe fallback.
                    let status = status.unwrap_or(crate::specialist_runs::RunStatus::Finished);
                    ok(
                        StatusCode::OK,
                        &json!({ "ok": true, "runId": run_id, "status": status }),
                    )
                }
                Err(ApprovalResolveError::Missing) => failure(
                    StatusCode::CONFLICT,
                    "Approval is no longer pending",
                    "run_conflict",
                ),
                Err(ApprovalResolveError::Choice) => invalid("Invalid approval decision"),
                Err(ApprovalResolveError::Unavailable) => failure(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Tool approval state is unavailable right now",
                    "unavailable",
                ),
            }
        }
    }
}

async fn run(
    store: Store,
    f: impl FnOnce(&Store) -> Result<(StatusCode, Value), Error> + Send + 'static,
) -> Response<Body> {
    match tokio::task::spawn_blocking(move || f(&store)).await {
        Ok(Ok((status, body))) => ok(status, &body),
        Ok(Err(e)) => answer(&e),
        Err(_) => reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true),
    }
}

use axum::response::IntoResponse;

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn paths_name_targets_exactly() {
        assert_eq!(target("/api/specialists"), Some(Target::Specialists));
        assert_eq!(
            target("/api/specialists/x/events"),
            Some(Target::Events("x".into()))
        );
        assert_eq!(target("/api/specialists/x/events/"), None);
        assert_eq!(
            target("/api/spaces/x/pages/y"),
            Some(Target::Page("x".into(), "y".into()))
        );
        for bad in [
            "/api/specialists/",
            "/api/spaces//pages",
            "/api/spaces/x/pages/y/z",
            "/api/spaces/x/other",
            "/api/specialist",
        ] {
            assert_eq!(target(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn a_run_that_never_started_has_its_turn_stopped() {
        let keeper =
            crate::chat_detach::Detach::held_by_front("qa-user-4088", "specialist-chat-qa-4088");
        assert!(!keeper.stopped());
        never_started(None, &keeper).await;
        assert!(keeper.stopped());
    }

    /// noevia#4088: the take-back holds only while the conversation is exactly as the save left it.
    #[tokio::test]
    async fn a_refused_message_is_taken_back_only_from_an_unchanged_conversation() {
        use server_projects::transcript::{self, Base, Origin, Saved};
        let dir = tempfile::tempdir().expect("synthetic");
        let (user, chat) = ("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "specialist-chat-qa");
        std::fs::create_dir_all(dir.path().join("users").join(user)).expect("synthetic");
        let say = |text: &str| {
            JValue::obj([
                ("role", JValue::from("user")),
                ("content", JValue::from(text)),
            ])
        };
        let write = |history: &[JValue], base: Base| match transcript::write_as(
            dir.path(),
            user,
            chat,
            history,
            &base,
            None,
            Origin::Turn,
        ) {
            Ok(Saved::Saved { revision }) => revision,
            _ => panic!("not saved"),
        };
        let read = || transcript::read(dir.path(), user, chat).expect("synthetic");
        let length = || match read().history {
            JValue::Arr(messages) => messages.len(),
            _ => 0,
        };
        let asked = |revision: String| {
            Some(Asked {
                data_dir: dir.path().to_owned(),
                user: user.into(),
                chat: chat.into(),
                revision,
            })
        };
        let first = write(&[say("asked")], Base::Absent);
        write(
            &[say("asked"), say("said since")],
            Base::Revision(first.clone()),
        );
        take_back(asked(first)).await;
        assert_eq!(length(), 2, "a conversation that changed is left alone");
        take_back(asked(read().revision)).await;
        assert_eq!(length(), 1);
    }

    #[test]
    fn a_busy_lock_is_a_503_with_a_retry() {
        let res = answer(&Error::Busy);
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            res.headers().get(header::RETRY_AFTER),
            Some(&HeaderValue::from_static("1"))
        );
    }

    #[test]
    fn a_page_save_takes_a_place_or_is_turned_away() {
        let all = PageSaveAdmission::new(3, 2);
        let (a, b, c) = (
            std::path::Path::new("a"),
            std::path::Path::new("b"),
            std::path::Path::new("c"),
        );
        let (first, second) = (all.admit(a), all.admit(a));
        assert!(first.is_some() && second.is_some());
        assert!(all.admit(a).is_none(), "the account's places are taken");
        let other = all.admit(b);
        assert!(other.is_some());
        assert!(all.admit(c).is_none(), "every place is taken");
        assert_eq!(all.in_flight(), 3);
        drop(first);
        assert_eq!(all.in_flight(), 2);
        assert!(all.admit(c).is_some());
        assert_eq!(all.in_flight(), 2, "a place dropped is given back");
    }

    #[test]
    fn only_uuid_ids_pass() {
        assert!(!ids_ok(&Target::Space("..".into())));
        assert!(!ids_ok(&Target::Page(
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
            "a%2fb".into()
        )));
        assert!(ids_ok(&Target::Space(
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into()
        )));
    }

    #[tokio::test]
    async fn panicking_decide_rolls_back_exactly_once() -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir()?;
        let config = crate::config::Config::from_lookup(|key| match key {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(dir.path().to_string_lossy().into_owned()),
            _ => None,
        })?;
        let app = App::new(config);

        let rollbacks = Arc::new(AtomicUsize::new(0));
        let rollbacks_hook = Arc::clone(&rollbacks);
        hooks::on_finish_resume(dir.path(), move |resolved| {
            if !resolved {
                rollbacks_hook.fetch_add(1, Ordering::SeqCst);
            }
        });
        hooks::on_decide(dir.path(), || {
            std::panic::resume_unwind(Box::new("synthetic decide panic"))
        });

        let (res, status) = resolve_and_finish_resume(
            &app,
            "user-1",
            "spec-1",
            "run-1",
            "int-1",
            "call-1",
            "approval-1",
            true,
        )
        .await;

        hooks::clear_decide(dir.path());
        hooks::clear_finish_resume(dir.path());

        assert!(matches!(res, Err(ApprovalResolveError::Unavailable)));
        assert!(status.is_none());
        assert_eq!(rollbacks.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
