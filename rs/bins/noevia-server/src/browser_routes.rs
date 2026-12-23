//! Browser mode's task actions in the front (Rust port track R5, shift 2), behind
//! `NOEVIA_RUST_BROWSER=1`, which is off by default: unset, these requests go to Node exactly as
//! before.
//!
//! `POST /api/projects/{id}/browser` (start, 202) and `POST .../browser/{task}/act|approve|finish|cancel`,
//! answer for answer with core routes/browser.cjs, over crates/browser-task (browser-service.cjs,
//! browser-executor.cjs, the policy host of browser-policy.cjs), server-projects' task store and the
//! front's own egress issuer (code_egress.rs, the proxy Code and Browser tasks share). The browser
//! engine is the external Chromium at `NOEVIA_BROWSER_ENGINE` (crates/browser-cdp, the DevTools
//! protocol); without one Browser mode is unavailable, as it is in Node without Playwright. Core, told the same switch (rust-browser-executor.cjs), refuses these
//! requests, recovers no browser journal, answers the task facts bridge with the flag only and says
//! Browser mode is available exactly when `NOEVIA_BROWSER_ENGINE` is set.
//!
//! The order is core's: the flag (404), the administrator (403), the project (404), the method (405),
//! the body (400/413), then the service's answers. A core that still runs Browser tasks itself (the
//! facts bridge does not say `owner: 'front'`) gets 503, never a second writer of the journals.
//! The reads (`GET .../browser[/{task}]`) stay task_routes.rs's.
use crate::code_routes::FrontEgress;
use crate::task_routes::{self, Facts};
use crate::{identity::Rejection, reply, App};
use axum::{
    body::Body,
    http::{Response, StatusCode},
    response::IntoResponse,
};
use browser_task::routes::{self as browser, Body as ReadBody, Caller};
use browser_task::service::{Egress, Options, Service};
use browser_task::Fail;
use js_json::{wtf16, JValue};
use std::path::PathBuf;
use std::sync::Arc;

/// The switch: `1` hands Browser tasks to the front.
pub const SWITCH: &str = "NOEVIA_RUST_BROWSER";
/// The browser engine the front drives; unset, Browser mode is unavailable.
pub const ENGINE: &str = "NOEVIA_BROWSER_ENGINE";
/// NOEVIA_RUST_BROWSER_REFUSE=1: while the front does not run Browser tasks, it answers the Browser
/// task write methods (every method but GET, on the paths core's pattern matches) with core's 404
/// "not enabled", so none of them reaches Node. This is the production state (no engine, no
/// Playwright). Strict: unset, empty or `0` is off; `1` is on; any other value refuses startup
/// without echoing it.
pub const REFUSE_SWITCH: &str = "NOEVIA_RUST_BROWSER_REFUSE";
/// Startup line printed once when [`REFUSE_SWITCH`] is `1` (no secrets).
pub const REFUSE_STARTUP_LOG: &str =
    "noevia-server: Rust answers the Browser task write methods with 404 (NOEVIA_RUST_BROWSER_REFUSE=1)";
const UNAVAILABLE: &str = "Browser tasks are unavailable right now. Try again shortly.";
/// core `readJson`'s limit.
const BODY_LIMIT: usize = 1024 * 1024;
/// How long a body may take to arrive here: Node's default `server.requestTimeout` is 300 s too,
/// counted from the request's start, and answers 408; here the read fails with the route's 500
/// (a named difference).
const BODY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

/// The deployment's Browser configuration. Both processes read the engine: core's Browser mode
/// facts need `NOEVIA_BROWSER_ENGINE` in core's environment too (a mismatch refuses safely: the front
/// without it answers 404 "not enabled", core without it 503 for every start).
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub executor: bool,
    pub engine: Option<String>,
    /// [`REFUSE_SWITCH`] = `1` (parsed strictly by config.rs with [`parse_refuse_switch`]).
    pub refuse: bool,
}

impl Settings {
    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Settings {
        Settings {
            executor: get(SWITCH).as_deref() == Some("1"),
            engine: get(ENGINE)
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty()),
            // Set by config.rs from REFUSE_SWITCH (strict), not read here.
            refuse: false,
        }
    }
}

/// Strict opt-in parser for [`REFUSE_SWITCH`]: unset, empty or `0` is off; `1` is on; any other
/// value refuses startup without echoing the value.
pub fn parse_refuse_switch(raw: Option<&str>) -> Result<bool, String> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{REFUSE_SWITCH} must be unset, 0 or 1")),
    }
}

/// Whether a request is a Browser route's method the front refuses when it does not run Browser
/// tasks: any method but GET, on a path core's pattern matches (GET is the task reads', task_routes.rs).
pub fn refused_method(method: &str, path: &str) -> bool {
    method != "GET" && browser::parse(path).is_some()
}

impl Settings {
    /// Whether the front answers this request with core's 404 ([`refusal`]): the switch is on and
    /// the front does not run Browser tasks (when it does, [`owns`] covers these methods instead).
    pub fn refuses(&self, method: &str, path: &str) -> bool {
        self.refuse && !self.executor && refused_method(method, path)
    }
}

/// core's answer while Browser mode is off: 404 with `{"error":"Browser mode is not enabled on this server."}`
/// (routes/browser.cjs, the flag check that runs before the session's role, the project and the body).
pub fn refusal() -> Response<Body> {
    reply::error(StatusCode::NOT_FOUND, browser::NOT_ENABLED, true)
}

/// Whether this request is a Browser task action the front answers when it owns them: everything
/// core's pattern matches, less the reads (task_routes.rs).
pub fn owns(method: &str, path: &str) -> bool {
    browser::parse(path).is_some_and(|t| !(method == "GET" && t.action.is_none()))
}

/// The egress controller as browser-service.cjs uses it: the same client Code tasks have.
impl Egress for FrontEgress {
    fn endpoint(&self) -> Option<String> {
        code_harness::executor::Egress::endpoint(self)
    }
    fn available(&self) -> bool {
        code_harness::executor::Egress::available(self)
    }
    fn grant(&self, task_id: &str, domains: &[String]) -> Result<JValue, Fail> {
        code_harness::executor::Egress::grant(self, task_id, domains).map_err(|e| Fail {
            status: e.status,
            message: e.message,
            public: e.public_message,
            result: None,
        })
    }
    fn revoke(&self, grant: &JValue) -> Result<JValue, Fail> {
        code_harness::executor::Egress::revoke(self, grant)
            .map_err(|e| Fail::plain(e.status, &e.message))
    }
    fn forget(&self, grant: &JValue, snapshot_id: &str) -> Option<Result<JValue, Fail>> {
        Some(
            code_harness::executor::Egress::forget(self, grant, snapshot_id)
                .map_err(|e| Fail::plain(e.status, &e.message)),
        )
    }
}

/// No engine configured: every launch is refused (Browser mode is unavailable without one anyway:
/// core's availability probe says so while `NOEVIA_BROWSER_ENGINE` is unset).
struct NoEngine;

impl browser_task::engine::Launch for NoEngine {
    fn launch(&self) -> Result<Arc<dyn browser_task::engine::Browser>, Fail> {
        Err(Fail::public(
            503,
            "Browser mode needs a browser engine on this server.",
        ))
    }
}

fn log_browser(entry: &JValue) {
    println!("[browser] {}", wtf16::stringify(entry).unwrap_or_default());
}

pub fn service(app: &Arc<App>) -> Arc<Service> {
    app.browser_service
        .get_or_init(|| {
            let egress = crate::code_routes::front_egress(app).map(|e| e as Arc<dyn Egress>);
            // The engine: the external Chromium at NOEVIA_BROWSER_ENGINE (crates/browser-cdp).
            let launch: Arc<dyn browser_task::engine::Launch> = match &app.config.browser.engine {
                Some(endpoint) => Arc::new(browser_cdp::CdpLaunch::new(endpoint.clone())),
                None => Arc::new(NoEngine),
            };
            Service::new(Options::new(launch, egress, Arc::new(|e| log_browser(&e))))
        })
        .clone()
}

fn failed() -> Response<Body> {
    reply::error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Browser request failed",
        true,
    )
}

/// The body as core's `readJson` reads it, parsed only when the route reads it.
fn parsed(read: &Result<server_account::Body, ()>) -> ReadBody {
    match read {
        // A body that could not be read (the client went, or BODY_DEADLINE): core's readJson rejects
        // with a plain error, the route's 500.
        Err(()) => ReadBody::Failed(Fail::plain(None, "the request body could not be read")),
        Ok(r) if r.over => ReadBody::Failed(Fail::public(413, "Request exceeds size limit")),
        Ok(r) if r.bytes.is_empty() => ReadBody::Json(JValue::Obj(Vec::new())),
        Ok(r) => match wtf16::parse(&String::from_utf8_lossy(&r.bytes)) {
            Ok(v) => ReadBody::Json(v),
            Err(_) => ReadBody::Invalid,
        },
    }
}

/// One Browser action, after the session gate.
pub async fn serve(
    app: &Arc<App>,
    authn: server_auth::Identity,
    data_dir: PathBuf,
    method: String,
    path: String,
    mut body: Body,
) -> Response<Body> {
    let admin = authn.user.role == server_auth::Role::Admin;
    let user = authn.user.id.as_str().to_owned();
    let Some(target) = browser::parse(&path) else {
        return failed();
    };
    // `/browser/{task}/cancel` (`/browser/cancel`, without a task, is a start in core's pattern).
    let cancel =
        method == "POST" && target.task.is_some() && target.action.as_deref() == Some("cancel");
    // R3-1: Refuse starting or driving external browser tasks while this tenant is Diary-tainted.
    if method == "POST" && target.task.is_some() && target.action.as_deref() == Some("approve") {
        let asked = crate::plain_no::Question::Task;
        body = match crate::plain_no::admit(app, &user, asked, body).await {
            Ok(admitted) => admitted.body,
            Err(refused) => return *refused,
        };
    } else if !cancel
        && method == "POST"
        && crate::hermes_diary_bridge::diary_egress_tainted_for_ctx(app, &user).await
    {
        return crate::hermes_diary_bridge::diary_tainted_refused_response();
    }
    let facts = match task_routes::browser_flag(app, &user, admin).await {
        // Core cannot be asked: a cancel of a task this front runs for this admin's workspace still
        // goes ahead (sbstndalton/noevia#2698), so a running browser session stays stoppable while
        // core is away. Whose task it is is still the service's check; every other answer waits for
        // core as before.
        None if admin && cancel => {
            let (service, task) = (service(app), target.task.clone());
            let dir = server_projects::store::user_dir(&data_dir, &user).ok();
            // Off the async worker: the store map may be held by another workspace's recovery.
            let live = tokio::task::spawn_blocking(
                move || matches!((&dir, &task), (Some(d), Some(t)) if service.has_live(d, t)),
            )
            .await
            .unwrap_or(false);
            live.then_some(Facts::Front)
        }
        facts => facts,
    };
    let enabled = match facts {
        None => return task_routes::unreachable(),
        Some(Facts::Off) => false,
        Some(Facts::Member | Facts::Front) => true,
        // Browser mode is on but core still runs Browser tasks itself: the front must not open the
        // tenant's journals beside it.
        Some(Facts::Admin(_)) => {
            return reply::error(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE, true)
        }
    };
    // The project, looked up before anything blocks (core's `getProject` after the flag and the role).
    let project = if enabled && admin {
        let Some(id) = server_projects::js::decode_uri_component(&target.project) else {
            return failed();
        };
        let (data_dir, user, switch) = (data_dir.clone(), user.clone(), app.config.rust_projects);
        let found = tokio::task::spawn_blocking(move || {
            task_routes::project_record(&data_dir, &user, switch, &id).map(|r| r.map(|_| id))
        })
        .await;
        match found {
            Ok(Ok(found)) => found,
            Ok(Err(())) | Err(_) => return failed(),
        }
    } else {
        None
    };
    // A cancel reads no body (core answers it before readJson), so a slow body never delays a stop.
    // Other refusals (404, 403, 405, project not found) are answered after the body here and before
    // it in core: the same answers, later (a named difference in timing only).
    let read = if cancel {
        Err(())
    } else {
        tokio::time::timeout(
            BODY_DEADLINE,
            crate::account_routes::read_body(body, BODY_LIMIT),
        )
        .await
        .unwrap_or(Err(()))
    };
    let Ok(dir) = server_projects::store::user_dir(&data_dir, &user) else {
        return failed();
    };
    let service = service(app);
    let work = tokio::task::spawn_blocking(move || {
        let caller = Caller { admin };
        let lookup = |_: &str| project.clone();
        let mut body = || parsed(&read);
        let req = browser::Request {
            method: &method,
            path: &path,
            caller: Some(&caller),
            enabled,
        };
        browser::handle(&service, &req, &lookup, &dir, &mut body)
    })
    .await;
    match work {
        Ok(Some((status, body))) => reply::json_text(
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            wtf16::stringify(&body).unwrap_or_else(|| "null".into()),
            true,
        ),
        Ok(None) => failed(),
        Err(_) => Rejection::Unavailable.into_response(),
    }
}

/// The task reads' facts when the front owns Browser tasks (task_routes.rs).
pub async fn facts(app: &Arc<App>, data_dir: &std::path::Path, user: &str) -> Option<JValue> {
    let dir = server_projects::store::user_dir(data_dir, user).ok()?;
    let service = service(app);
    tokio::task::spawn_blocking(move || service.facts(&dir).ok())
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const T: &str = "0123abcd-0123-4abc-8def-0123456789ab";
    /// core's recorded answers (tests/fixtures/browser-refusal/record-node.cjs, noevia-core 2cddd49).
    const CASES: &str = include_str!("../tests/fixtures/browser-refusal/cases.json");

    #[test]
    fn the_actions_are_cores_pattern_less_the_reads() {
        assert!(owns("POST", "/api/projects/qa/browser"));
        assert!(owns("POST", &format!("/api/projects/qa/browser/{T}/act")));
        assert!(owns(
            "POST",
            &format!("/api/projects/qa/browser/{T}/cancel")
        ));
        assert!(owns("PUT", "/api/projects/qa/browser"));
        assert!(
            owns("GET", &format!("/api/projects/qa/browser/{T}/act")),
            "core answers it 405"
        );
        assert!(!owns("GET", "/api/projects/qa/browser"));
        assert!(!owns("GET", &format!("/api/projects/qa/browser/{T}")));
        assert!(!owns("POST", "/api/projects/qa/browserx"));
        assert!(!owns("POST", "/api/projects/qa/code"));
    }

    #[test]
    fn the_refuse_switch_is_strict_and_off_by_default() {
        assert_eq!(parse_refuse_switch(None), Ok(false));
        assert_eq!(parse_refuse_switch(Some("")), Ok(false));
        assert_eq!(parse_refuse_switch(Some("0")), Ok(false));
        assert_eq!(parse_refuse_switch(Some("1")), Ok(true));
        for bad in ["true", "yes", "2", "01", "rust"] {
            let err = parse_refuse_switch(Some(bad)).unwrap_err();
            assert!(err.contains(REFUSE_SWITCH), "{err}");
            assert!(!err.contains(bad), "must not echo {bad:?}: {err}");
        }
    }

    #[test]
    fn the_refused_methods_are_every_method_but_get_on_cores_paths() {
        assert!(refused_method("POST", "/api/projects/qa/browser"));
        for m in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
            assert!(
                refused_method(m, &format!("/api/projects/qa/browser/{T}/cancel")),
                "{m}"
            );
        }
        assert!(!refused_method("GET", "/api/projects/qa/browser"));
        assert!(!refused_method("POST", "/api/projects/qa/browserx"));
        assert!(!refused_method("POST", "/api/projects/qa/code"));
    }

    #[test]
    fn the_refusal_needs_the_switch_and_no_executor() {
        let on = Settings {
            refuse: true,
            ..Settings::default()
        };
        assert!(on.refuses("POST", "/api/projects/qa/browser"));
        assert!(!Settings::default().refuses("POST", "/api/projects/qa/browser"));
        let executor = Settings {
            refuse: true,
            executor: true,
            ..Settings::default()
        };
        assert!(!executor.refuses("POST", "/api/projects/qa/browser"));
        assert!(!on.refuses("GET", "/api/projects/qa/browser"));
    }

    #[tokio::test]
    async fn the_refusal_is_cores_404_for_every_recorded_case() {
        let doc: serde_json::Value = serde_json::from_str(CASES).unwrap();
        let cases = doc["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 35);
        let res = refusal();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            res.headers()["content-type"].to_str().unwrap(),
            "application/json"
        );
        assert_eq!(res.headers()["cache-control"].to_str().unwrap(), "no-store");
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let mut replayed = 0;
        for case in cases {
            let (method, path) = (
                case["method"].as_str().unwrap(),
                case["path"].as_str().unwrap(),
            );
            let handled = case["handled"].as_bool().unwrap();
            assert_eq!(refused_method(method, path), handled, "{method} {path}");
            if handled {
                replayed += 1;
                assert_eq!(case["status"], 404, "{method} {path}");
                assert_eq!(case["content_type"], "application/json");
                assert_eq!(case["cache_control"], "no-store");
                assert_eq!(
                    case["body"].as_str().unwrap().as_bytes(),
                    &body[..],
                    "{method} {path}"
                );
            }
        }
        assert_eq!(replayed, 30);
    }

    #[test]
    fn the_switch_is_exactly_one() {
        let s = |v: Option<&str>, e: Option<&str>| {
            Settings::from_lookup(&|k: &str| match k {
                SWITCH => v.map(str::to_string),
                ENGINE => e.map(str::to_string),
                _ => None,
            })
        };
        assert!(!s(None, None).executor);
        assert!(!s(Some("rust"), None).executor);
        assert!(!s(Some(" 1"), None).executor);
        assert!(s(Some("1"), None).executor);
        assert_eq!(s(Some("1"), Some("  ")).engine, None);
        assert_eq!(
            s(Some("1"), Some(" ws://qa-chromium.invalid:9222 "))
                .engine
                .as_deref(),
            Some("ws://qa-chromium.invalid:9222")
        );
    }
}
