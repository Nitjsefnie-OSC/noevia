//! The Code and Browser task reads (sbstndalton/noevia#2257, capability `rust-task-reads`):
//! `GET /api/code/active` (other methods answer core's 405), `GET /api/code/tasks` (finished tasks too),
//! `GET /api/projects/{id}/code/{task}/changes` (what a task changed, administrators only) and the GETs of
//! `/api/projects/{id}/code[/{task}]` and `/api/projects/{id}/browser[/{task}]`, answer for answer with core
//! routes/code.cjs and routes/browser.cjs. Starting, approving, cancelling and running a Browser task stay
//! Node's; Code tasks are the front's (code_routes.rs), and since area cw so is the Code flag (no Node call).
//!
//! The journals are read here (server_projects::task_journals). What is not on disk stays where it is, asked
//! for on the loopback bridge before the journals are read (core rust-task-facts.cjs): the flags as Node's
//! `features.enabled` answers them (Browser mode also needs Playwright in Node's process), the waiting approval
//! cards, which live in Node's memory on purpose so a restart re-asks, whether the egress proxy is answering,
//! and the deployment's Code configuration. That call also runs Node's per-account journal recovery, first:
//! it is what marks a task from a process that no longer exists as interrupted, so a read here never shows
//! one as running. No answer from Node is a 503, never a task list without its approvals.
//!
//! The order is core's: the flag (404), the administrator (403), then the project (404). One exception
//! (noevia-rs#865): a member reads their own project's Code panel and tasks; it has no administrator 403.
use crate::{identity::Rejection, reply, App};
use axum::{
    body::Body,
    http::{Method, Response, StatusCode},
    response::IntoResponse,
};
use js_json::{wtf16, JValue};
use serde_json::json;
use server_projects::task_journals::{self as journals, Found, Surface};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub const FACTS_SWITCH: &str = "NOEVIA_RUST_TASK_FACTS";
const FACTS_PATH: &str = "/internal/tasks/facts";
const FACTS_DEADLINE: Duration = Duration::from_secs(5);
const ACTIVE_LIMIT: usize = 100;
const LIST_LIMIT: usize = 200;
/// At most this many `changes` reads (each one a `git diff`) run at once; one more is refused (503).
pub(crate) const CHANGES_READS: usize = 2;
const NODE_UNREACHABLE: &str = "Task status is unavailable right now. Try again shortly.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Active,
    /// `GET /api/code/tasks`: the account's Code tasks over all its projects, finished ones too.
    All,
    /// `GET /api/projects/{id}/code/{task}/changes`: what one task changed.
    Changes(String, String),
    State(Surface, String),
    Task(Surface, String, String),
}

/// core's `PATTERN`s, the reads only: `None` leaves the request with Node.
pub fn parse(method: &str, path: &str) -> Option<Target> {
    if path == "/api/code/active" {
        return Some(Target::Active);
    }
    if method != "GET" {
        return None;
    }
    if path == crate::routes::CODE_TASKS {
        return Some(Target::All);
    }
    let rest = path.strip_prefix("/api/projects/")?;
    let mut parts = rest.split('/');
    let project = parts.next().filter(|p| !p.is_empty())?;
    let surface = match parts.next()? {
        "code" => Surface::Code,
        "browser" => Surface::Browser,
        _ => return None,
    };
    match (parts.next(), parts.next(), parts.next()) {
        (None, _, _) => Some(Target::State(surface, project.to_owned())),
        (Some(id), Some("changes"), None) if surface == Surface::Code && journals::valid_id(id) => {
            Some(Target::Changes(project.to_owned(), id.to_owned()))
        }
        (Some(id), None, _) if journals::valid_id(id) => {
            Some(Target::Task(surface, project.to_owned(), id.to_owned()))
        }
        _ => None,
    }
}

fn answer(status: StatusCode, body: &JValue) -> Response<Body> {
    reply::json_text(
        status,
        wtf16::stringify(body).unwrap_or_else(|| "null".into()),
        true,
    )
}

pub(crate) enum Facts {
    Off,
    Member,
    Admin(JValue),
    /// Code (Browser) mode is on, the caller an administrator, and the front runs Code tasks itself
    /// (code_routes.rs, `NOEVIA_CODE_EXECUTOR=rust`; Browser tasks: browser_routes.rs,
    /// `NOEVIA_RUST_BROWSER=1`): Node opened no store; the facts are the front's.
    Front,
}

/// core rust-task-facts.cjs's reply, read as the reads need it. `reply` is Node's JSON, or the one `native_reply` builds.
fn from_reply(app: &App, surface: Surface, admin: bool, reply: &JValue) -> Option<Facts> {
    let front_owned = reply.get("owner").as_str() == Some("front")
        && match surface {
            // Area cw: the front runs every Code task.
            Surface::Code => true,
            Surface::Browser => app.config.browser.executor,
        };
    match reply.get("enabled") {
        JValue::Bool(false) => Some(Facts::Off),
        JValue::Bool(true) if admin && front_owned => Some(Facts::Front),
        JValue::Bool(true) if admin => reply
            .get("facts")
            .is_object()
            .then(|| Facts::Admin(reply.get("facts").clone())),
        JValue::Bool(true) => Some(Facts::Member),
        _ => None,
    }
}

/// What Node's `POST /internal/tasks/facts` answers when nothing it alone holds is asked: its flag, then
/// the role, then (an administrator, the front running that surface's tasks) the front's ownership. `None`:
/// the administrator's facts, which only the one that runs the tasks can give.
pub(crate) fn native_reply(enabled: bool, admin: bool, front_owns: bool) -> Option<JValue> {
    let on = |owner: bool| {
        let mut items = vec![("enabled", JValue::Bool(true))];
        if owner {
            items.push(("owner", JValue::Str("front".into())));
        }
        JValue::obj(items)
    };
    if !enabled {
        return Some(JValue::obj([("enabled", JValue::Bool(false))]));
    }
    if !admin {
        return Some(on(false));
    }
    front_owns.then(|| on(true))
}

/// Which flag, ownership and availability the native answer uses, or `None` to ask Node. features.cjs lets
/// the engine stand for Playwright only while `NOEVIA_RUST_BROWSER=1`, so Browser needs both.
fn native_plan(
    surface: Surface,
    code_executor: bool,
    browser_executor: bool,
    engine: bool,
) -> Option<(
    server_features::Feature,
    bool,
    server_features::Availability,
)> {
    match surface {
        Surface::Code => Some((
            server_features::Feature::CodeHarness,
            code_executor,
            server_features::Availability::Unknown,
        )),
        Surface::Browser if browser_executor && engine => Some((
            server_features::Feature::BrowserExecutor,
            true,
            server_features::Availability::Available,
        )),
        Surface::Browser => None,
    }
}

/// `NOEVIA_RUST_TASK_FACTS=1`: the flag as features.cjs answers it (the stored setting is read here; Browser
/// mode's Playwright check is Node's, so only with `NOEVIA_RUST_BROWSER=1` and an external engine does the
/// engine stand for it; otherwise Node is asked), and ownership as the front's own switches say. `None`: ask Node.
fn native_facts(app: &App, surface: Surface, admin: bool) -> Option<Facts> {
    // Area cw: the Code flag is always the front's own (Node runs no Code task and is never asked
    // for it); Browser's stays behind `NOEVIA_RUST_TASK_FACTS=1`.
    if !app.config.task_facts && !matches!(surface, Surface::Code) {
        return None;
    }
    let (feature, owns, availability) = native_plan(
        surface,
        true,
        app.config.browser.executor,
        app.config.browser.engine.is_some(),
    )?;
    let enabled = crate::code_routes::feature_with(app, feature, availability);
    from_reply(app, surface, admin, &native_reply(enabled, admin, owns)?)
}

/// At most this many stored-setting reads run on the blocking pool at once; one more is refused (503).
pub(crate) const SETTING_READS: usize = 32;
/// A stored-setting read that has not answered by then is answered 503 (it finishes on its own).
pub(crate) const SETTING_READ_DEADLINE: Duration = Duration::from_secs(5);

fn setting_read_limit() -> Arc<tokio::sync::Semaphore> {
    static LIMIT: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    Arc::clone(LIMIT.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(SETTING_READS))))
}

#[cfg(test)]
pub(crate) static BOUNDED_READ_TEST_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub(crate) fn bounded_read_in_flight() -> usize {
    SETTING_READS.saturating_sub(setting_read_limit().available_permits())
}

/// Runs a stored-setting read (SQLite behind the shared store's lock) on the blocking pool, bounded:
/// `None` when [`SETTING_READS`] are already running, when it has not answered within
/// [`SETTING_READ_DEADLINE`], or when it panicked. The caller answers that 503.
pub(crate) async fn bounded_read<T: Send + 'static>(
    read: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let permit = setting_read_limit().try_acquire_owned().ok()?;
    let work = tokio::task::spawn_blocking(move || {
        let _held = permit;
        read()
    });
    tokio::time::timeout(SETTING_READ_DEADLINE, work)
        .await
        .ok()?
        .ok()
}

async fn facts(app: &Arc<App>, user: &str, surface: Surface, admin: bool) -> Option<Facts> {
    // The native answer reads the stored feature setting, bounded on the blocking pool. Code's is
    // always native (area cw): a refused or late read is the 503, never a question to Node.
    let native = {
        let app = Arc::clone(app);
        let read = bounded_read(move || native_facts(&app, surface, admin)).await;
        match read {
            None => return None,
            Some(known) => known,
        }
    };
    if let Some(known) = native {
        return Some(known);
    }
    let body = json!({ "user": user, "surface": surface.kind(), "admin": admin });
    let (status, bytes) = app
        .config
        .research
        .node_call(FACTS_PATH, &body, FACTS_DEADLINE)
        .await?;
    if status != 200 {
        return None;
    }
    let parsed = wtf16::parse(&String::from_utf8_lossy(&bytes)).ok()?;
    from_reply(app, surface, admin, &parsed)
}

/// The Browser flag and role, as the reads ask them (browser_routes.rs).
pub(crate) async fn browser_flag(app: &Arc<App>, user: &str, admin: bool) -> Option<Facts> {
    facts(app, user, Surface::Browser, admin).await
}

/// The Code flag and role, as the reads ask them (code_routes.rs).
pub(crate) async fn code_flag(app: &Arc<App>, user: &str, admin: bool) -> Option<Facts> {
    facts(app, user, Surface::Code, admin).await
}

pub(crate) fn unreachable() -> Response<Body> {
    reply::error(StatusCode::SERVICE_UNAVAILABLE, NODE_UNREACHABLE, true)
}

fn card_of(facts: &JValue, job: &journals::Job) -> JValue {
    let id = job.id.as_str().unwrap_or("");
    match facts.get("approvals").get(id) {
        // A question that waits in the journal, with no program behind it.
        JValue::Undefined => job.waits().map_or(JValue::Null, journals::Parked::card),
        card => card.clone(),
    }
}

fn view_of(surface: Surface, job: &journals::Job, card: &JValue) -> JValue {
    match surface {
        Surface::Code => {
            let mut view = with_holds(journals::code_view(job, card), job);
            server_projects::task_failure::tell(job, &mut view);
            view
        }
        Surface::Browser => journals::browser_view(job, card),
    }
}

/// `holds` on an unfinished Code task: whether it keeps the project's next one from starting. One whose
/// question waits without a program does not.
fn with_holds(mut view: JValue, job: &journals::Job) -> JValue {
    if let JValue::Obj(items) = &mut view {
        if !journals::terminal(&job.status) {
            let holds = JValue::Bool(job.waits().is_none());
            items.push(("holds".to_owned(), holds));
        }
    }
    view
}

fn failed(surface: Surface) -> Response<Body> {
    let message = match surface {
        Surface::Code => "Code request failed",
        Surface::Browser => "Browser request failed",
    };
    reply::error(StatusCode::INTERNAL_SERVER_ERROR, message, true)
}

/// One read, after the session gate.
pub async fn serve(
    app: &Arc<App>,
    method: Method,
    authn: server_auth::Identity,
    data_dir: PathBuf,
    target: Target,
) -> Response<Body> {
    let surface = match &target {
        Target::Active | Target::All | Target::Changes(..) => Surface::Code,
        Target::State(s, _) | Target::Task(s, _, _) => *s,
    };
    let admin = authn.user.role == server_auth::Role::Admin;
    let user = authn.user.id.as_str().to_owned();
    let Some(known) = facts(app, &user, surface, admin).await else {
        return reply::error(StatusCode::SERVICE_UNAVAILABLE, NODE_UNREACHABLE, true);
    };
    let facts = match known {
        Facts::Off => {
            let message = match surface {
                Surface::Code => "Code mode is not enabled on this server.",
                Surface::Browser => "Browser mode is not enabled on this server.",
            };
            return reply::error(StatusCode::NOT_FOUND, message, true);
        }
        Facts::Member if !member_reads(&authn, &target) => {
            return reply::error(StatusCode::FORBIDDEN, "Administrator required", true)
        }
        Facts::Admin(facts) => facts,
        // A member's Code read (noevia-web#218) takes the front's own facts for the member's own
        // tenant, as an administrator's does: their own projects, journals and waiting cards only.
        Facts::Front | Facts::Member => match match surface {
            Surface::Code => crate::code_routes::facts(app, &data_dir, &user).await,
            Surface::Browser => crate::browser_routes::facts(app, &data_dir, &user).await,
        } {
            Some(facts) => facts,
            None => return reply::error(StatusCode::SERVICE_UNAVAILABLE, NODE_UNREACHABLE, true),
        },
    };
    if method != Method::GET {
        return reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true);
    }
    let switch = app.config.rust_projects;
    if let Target::Changes(raw, task) = target {
        return changes(app, data_dir, user, raw, task).await;
    }
    let work = tokio::task::spawn_blocking(move || match target {
        Target::Active => list(&data_dir, &user, &facts, true),
        Target::All => list(&data_dir, &user, &facts, false),
        // Answered above.
        Target::Changes(..) => failed(Surface::Code),
        Target::State(surface, raw) => {
            let Some(id) = server_projects::js::decode_uri_component(&raw) else {
                return failed(surface);
            };
            if surface == Surface::Code && no_code_for(&id) {
                return reply::error(StatusCode::NOT_FOUND, "project not found", true);
            }
            match project_exists(&data_dir, &user, switch, &id) {
                Ok(true) => state(&data_dir, &user, surface, &id, &facts),
                Ok(false) => reply::error(StatusCode::NOT_FOUND, "project not found", true),
                Err(()) => failed(surface),
            }
        }
        Target::Task(surface, raw, task) => {
            let Some(id) = server_projects::js::decode_uri_component(&raw) else {
                return failed(surface);
            };
            if surface == Surface::Code && no_code_for(&id) {
                return reply::error(StatusCode::NOT_FOUND, "project not found", true);
            }
            match project_exists(&data_dir, &user, switch, &id) {
                Ok(true) => task_view(&data_dir, &user, surface, &id, &task, &facts),
                Ok(false) => reply::error(StatusCode::NOT_FOUND, "project not found", true),
                Err(()) => failed(surface),
            }
        }
    })
    .await;
    work.unwrap_or_else(|_| Rejection::Unavailable.into_response())
}

/// A member may read a project's Code panel and its tasks, read-only (noevia-web#218, noevia-rs#865):
/// only the front answers Code, so the reads are its own and scoped to the member's own projects.
/// Starting, approving and cancelling stay an administrator's (code_routes.rs), as do the
/// account-wide `/api/code/active` list and every Browser read. `/api/code/tasks` is a member's: each of
/// its rows is part of what the reads above already give them. What a finished task changed is not
/// among those, so `.../changes` stays an administrator's.
///
/// Only from a signed-in browser session: identity.rs gives every native-client (device) token the
/// member role, whatever the account's, and a device grant was never a Code reader (task journals hold
/// prompts, plans, output and approval requests). It keeps the administrator 403 it always had.
fn member_reads(authn: &server_auth::Identity, target: &Target) -> bool {
    !authn.is_device()
        && matches!(
            target,
            Target::All | Target::State(Surface::Code, _) | Target::Task(Surface::Code, _, _)
        )
}

/// Whether Code answers for this project id as for one that isn't there: the projects the app keeps for itself (the
/// Diary's attachments, a free chat's, a coworker's) and any id that names the Diary. Asked before the project is read.
pub(crate) fn no_code_for(id: &str) -> bool {
    journals::internal_project(id) || crate::chat_graph::is_diary_space(id)
}

/// The project's record, `None` when the user has no such project (code_routes.rs).
pub(crate) fn project_record(
    data_dir: &std::path::Path,
    user: &str,
    switch: server_store::RustProjects,
    id: &str,
) -> Result<Option<JValue>, ()> {
    let ctx = server_projects::Ctx {
        data_dir,
        user_id: user,
        switch,
        now_ms: crate::identity::now_ms(),
    };
    server_projects::originals::project(ctx, id)
        .map(|(_, project)| project)
        .map_err(|_| ())
}

fn project_exists(
    data_dir: &std::path::Path,
    user: &str,
    switch: server_store::RustProjects,
    id: &str,
) -> Result<bool, ()> {
    let ctx = server_projects::Ctx {
        data_dir,
        user_id: user,
        switch,
        now_ms: crate::identity::now_ms(),
    };
    match server_projects::originals::project(ctx, id) {
        Ok((_, project)) => Ok(project.is_some()),
        Err(_) => Err(()),
    }
}

/// `GET /api/projects/{id}/code/{task}/changes`, after the flag and the role: the project is the
/// caller's, the task is that project's, and the front's own service reads what it changed.
async fn changes(
    app: &Arc<App>,
    data_dir: PathBuf,
    user: String,
    raw: String,
    task: String,
) -> Response<Body> {
    let Ok(permit) = Arc::clone(&app.code_changes_reads).try_acquire_owned() else {
        return unreachable();
    };
    let service = crate::code_routes::service(app);
    let switch = app.config.rust_projects;
    let work = tokio::task::spawn_blocking(move || {
        let _held = permit;
        let Some(id) = server_projects::js::decode_uri_component(&raw) else {
            return failed(Surface::Code);
        };
        if no_code_for(&id) {
            return reply::error(StatusCode::NOT_FOUND, "project not found", true);
        }
        match project_exists(&data_dir, &user, switch, &id) {
            Ok(true) => {}
            Ok(false) => return reply::error(StatusCode::NOT_FOUND, "project not found", true),
            Err(()) => return failed(Surface::Code),
        }
        let dir = server_projects::store::user_dir(&data_dir, &user).ok();
        let Some(dir) = dir.as_deref().and_then(std::path::Path::to_str) else {
            return failed(Surface::Code);
        };
        match service.changes(dir, &id, &task) {
            Ok(v) => answer(StatusCode::OK, &v),
            Err(e) if e.status == Some(404) => {
                reply::error(StatusCode::NOT_FOUND, "Task not found", true)
            }
            // The words of a git or file failure may name a path on this machine.
            Err(_) => failed(Surface::Code),
        }
    });
    work.await
        .unwrap_or_else(|_| Rejection::Unavailable.into_response())
}

/// `GET /api/code/active` (`unfinished`) and `GET /api/code/tasks`: one scan for the account, its own
/// visible projects only. The second lists the unfinished tasks first, so its limit never drops one.
fn list(
    data_dir: &std::path::Path,
    user: &str,
    facts: &JValue,
    unfinished: bool,
) -> Response<Body> {
    const FAILED: &str = "Could not load active tasks";
    let Ok(dir) = server_projects::store::user_dir(data_dir, user) else {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, FAILED, true);
    };
    let Ok(projects) = server_projects::store::read(&dir) else {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, FAILED, true);
    };
    let names: Vec<(&str, &JValue)> = projects
        .iter()
        .filter_map(|p| Some((p.get("id").as_str()?, p.get("name"))))
        .filter(|(id, _)| !journals::internal_project(id))
        .collect();
    let Ok(jobs) = journals::list(data_dir, user, Surface::Code, None, unfinished) else {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, FAILED, true);
    };
    let mut matching: Vec<_> = jobs
        .iter()
        .filter_map(|job| {
            let own = job.project_id.as_str()?;
            let (_, name) = names.iter().find(|(id, _)| *id == own)?;
            Some((job, *name))
        })
        .collect();
    // Stable: newest first stays the order within both halves.
    matching.sort_by_key(|(job, _)| journals::terminal(&job.status));
    let limit = if unfinished { ACTIVE_LIMIT } else { LIST_LIMIT };
    let tasks = matching
        .iter()
        .take(limit)
        .map(|(job, name)| {
            let row = journals::active_row(job, name, &card_of(facts, job));
            with_holds(row, job)
        })
        .collect();
    answer(
        StatusCode::OK,
        &JValue::Obj(vec![
            ("tasks".to_owned(), JValue::Arr(tasks)),
            ("total".to_owned(), JValue::Num(matching.len() as f64)),
        ]),
    )
}

/// `GET /api/projects/{id}/code|browser`: Node's facts with this project's tasks in place of its approvals.
fn state(
    data_dir: &std::path::Path,
    user: &str,
    surface: Surface,
    project: &str,
    facts: &JValue,
) -> Response<Body> {
    let Ok(jobs) = journals::list(data_dir, user, surface, Some(project), false) else {
        return failed(surface);
    };
    let tasks = jobs
        .iter()
        .map(|job| view_of(surface, job, &card_of(facts, job)))
        .collect();
    let JValue::Obj(items) = facts else {
        return failed(surface);
    };
    let mut body: Vec<(String, JValue)> = items
        .iter()
        .filter(|(k, _)| k != "approvals")
        .cloned()
        .collect();
    body.push(("tasks".to_owned(), JValue::Arr(tasks)));
    answer(StatusCode::OK, &JValue::Obj(body))
}

/// `GET /api/projects/{id}/code|browser/{task}`.
fn task_view(
    data_dir: &std::path::Path,
    user: &str,
    surface: Surface,
    project: &str,
    task: &str,
    facts: &JValue,
) -> Response<Body> {
    match journals::get(data_dir, user, surface, project, task) {
        Ok(Found::Task(job)) => {
            let mut view = view_of(surface, &job, &card_of(facts, &job));
            // Only here, not in the lists.
            if let (Surface::Code, JValue::Obj(items)) = (surface, &mut view) {
                items.push(("work".to_owned(), journals::work_view(&job)));
                // The whole message; the lists have its start as `task`. Null in an older task.
                let request = job.request.as_str().map_or(JValue::Null, JValue::from);
                items.push(("request".to_owned(), request));
            }
            answer(StatusCode::OK, &view)
        }
        Ok(Found::Missing) => reply::error(StatusCode::NOT_FOUND, "Task not found", true),
        Ok(Found::Unreadable) => reply::error(
            StatusCode::CONFLICT,
            "Unreadable job journal; review required",
            true,
        ),
        Err(_) => failed(surface),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn setting_reads_are_bounded_and_a_full_pool_is_refused_not_queued() {
        let _serial = BOUNDED_READ_TEST_LOCK.lock().await;
        assert_eq!(bounded_read(|| 7).await, Some(7));
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        let mut held = Vec::new();
        for _ in 0..SETTING_READS {
            let rx = Arc::clone(&rx);
            held.push(tokio::spawn(bounded_read(move || {
                let _ = rx.lock().map(|r| r.recv_timeout(Duration::from_secs(4)));
            })));
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let start = std::time::Instant::now();
        assert_eq!(bounded_read(|| 1).await, None, "refused while full");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "refused at once, not queued"
        );
        for _ in 0..SETTING_READS {
            let _ = tx.send(());
        }
        for h in held {
            let _ = h.await;
        }
        assert_eq!(bounded_read(|| 2).await, Some(2), "free again");
    }

    #[test]
    fn only_the_reads_are_the_fronts() {
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        assert_eq!(parse("POST", "/api/code/active"), Some(Target::Active));
        assert_eq!(
            parse("GET", "/api/projects/p%201/code"),
            Some(Target::State(Surface::Code, "p%201".into()))
        );
        assert_eq!(
            parse("GET", &format!("/api/projects/p/browser/{id}")),
            Some(Target::Task(Surface::Browser, "p".into(), id.into()))
        );
        assert_eq!(parse("GET", "/api/code/tasks"), Some(Target::All));
        assert_eq!(
            parse("GET", &format!("/api/projects/p/code/{id}/changes")),
            Some(Target::Changes("p".into(), id.into()))
        );
        for (m, p) in [
            ("POST", "/api/projects/p/code".to_owned()),
            ("HEAD", "/api/projects/p/browser".to_owned()),
            ("GET", format!("/api/projects/p/code/{id}/approve")),
            ("POST", format!("/api/projects/p/code/{id}/approve")),
            ("GET", "/api/projects/p/code/not-a-task".to_owned()),
            ("GET", "/api/projects//code".to_owned()),
            ("GET", "/api/code/active/x".to_owned()),
            ("POST", "/api/code/tasks".to_owned()),
            ("GET", "/api/code/tasks/x".to_owned()),
            ("POST", format!("/api/projects/p/code/{id}/changes")),
            ("GET", format!("/api/projects/p/browser/{id}/changes")),
            ("GET", format!("/api/projects/p/code/{id}/changes/x")),
            ("GET", "/api/projects/p/code/not-a-task/changes".to_owned()),
        ] {
            assert_eq!(parse(m, &p), None, "{m} {p}");
        }
    }

    /// The recorded replies of core's rust-task-facts.cjs (tools/gen-task-facts-oracle.cjs, pinned by
    /// tests/fixtures/task-facts-oracle.core-ref), every surface x role x flag x ownership, replayed.
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn task_facts_native_reply_matches_the_recorded_node_replies() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/task-facts-node.v1.json"))
                .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 16);
        for c in cases {
            let (surface, flag) = (c["surface"].as_str().unwrap(), c["flag"].as_str().unwrap());
            let feature = match surface {
                "code" => server_features::Feature::CodeHarness,
                _ => server_features::Feature::BrowserExecutor,
            };
            assert_eq!(server_features::spec(feature).name, flag);
            let (enabled, admin, owns) = (
                c["enabled"].as_bool().unwrap(),
                c["admin"].as_bool().unwrap(),
                c["owns"].as_bool().unwrap(),
            );
            let recorded = &c["reply"]["body"];
            assert_eq!(c["reply"]["status"], 200);
            let native = native_reply(enabled, admin, owns).map(|v| {
                serde_json::from_str::<serde_json::Value>(&wtf16::stringify(&v).unwrap()).unwrap()
            });
            if recorded.get("facts").is_some() {
                // Only the one running the tasks has an administrator's facts: Node is asked.
                assert_eq!(native, None, "{c}");
            } else {
                assert_eq!(native.as_ref(), Some(recorded), "{c}");
            }
        }
    }

    #[test]
    fn native_plan_leaves_browser_to_node_unless_the_front_runs_it_with_an_engine() {
        use server_features::Feature;
        assert_eq!(
            native_plan(Surface::Code, false, false, false).map(|p| (p.0, p.1)),
            Some((Feature::CodeHarness, false))
        );
        assert_eq!(
            native_plan(Surface::Code, true, false, false).map(|p| (p.0, p.1)),
            Some((Feature::CodeHarness, true))
        );
        assert!(native_plan(Surface::Browser, false, false, false).is_none());
        assert!(native_plan(Surface::Browser, false, false, true).is_none());
        assert!(native_plan(Surface::Browser, false, true, false).is_none());
        assert_eq!(
            native_plan(Surface::Browser, false, true, true).map(|p| (p.0, p.1)),
            Some((Feature::BrowserExecutor, true))
        );
    }
}
