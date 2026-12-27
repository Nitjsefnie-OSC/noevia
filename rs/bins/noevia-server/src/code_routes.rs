//! Code mode's task actions in the front (Rust port track R7). The front is the only Code executor:
//! core's Node service, harness, workspaces, pipeline and routes are gone (area cw), so these
//! requests are the front's whatever `NOEVIA_CODE_EXECUTOR` says ([`SWITCH`] is kept only as the
//! name the release kit and core's rust-code-executor.cjs still read).
//!
//! `POST /api/projects/{id}/code` (start, 202), `POST .../code/{task}/approve` and
//! `POST .../code/{task}/cancel`, answer for answer with core routes/code.cjs, over
//! crates/code-harness's service (code-service.cjs), executor (code-harness.cjs), job store
//! (server-projects task_store, jobs.cjs) and ACP client (code-acp.cjs); the harness itself stays
//! the sandbox's program. Core, told the same switch (rust-code-executor.cjs), refuses these
//! requests, recovers no code journal (the front's live tasks would read as interrupted), answers
//! the task facts bridge with the flag only, and says on `/internal/code/engine` what one start
//! needs from it: the engine and model, whether the Code role is on an inference machine, whether a
//! tune is active, and the project's shared context.
//!
//! The order is core's: the flag (404), the administrator (403), the project (404), the method (405),
//! the body (400/413), then the service's own answers.
//!
//! The Planner preparation (core code-service.cjs `PLANNER_PREPARATION`, the Code pipeline #705)
//! runs here too, through crates/code-pipeline's driver over code-harness's `pipeline_host`, with
//! the role engine (crates/role-engine) on [`FrontRoles`] and the verifier (crates/code-verify,
//! `CODE_VERIFY_ENDPOINT`). It is offered exactly when Node offers it: features.codeHarness and
//! features.codePipeline on (read from the front's own settings, as features.cjs reads them, with
//! codePipeline and codeMerge available exactly when features.cjs's `codeSandboxReason` says so:
//! `CODE_HARNESS_ENDPOINT` set and not blank) and Code mode in the sandbox. Its start needs the role engine's endpoint
//! from core's engine facts (`role`, an additive fact): a core without it answers the Planner start
//! with Node's 409 "The Planner pipeline is not set up on this server.". Flags off, the front
//! offers and runs exactly what it did before.
//!
//! The Planner review of a direct task (core code-harness.cjs `reviewGate`, #519) runs here too
//! (code-harness's `review_gate`): features.plannerReview is read once per direct start (an
//! unreadable setting is off), and with it on the finished, released change goes to the reviewer
//! (code-review.cjs `createPlannerReview` over the same role engine as the Planner: a review alone
//! pins the task's model for that task) and then on a `review_change` card, answered through the
//! decide route below. A core that gives no `role` fact gets Node's "No reviewer model is
//! configured on this server." on that card; one whose reviewer cannot be built here (the HTTP
//! client failing) gets review_gate's `Unreachable` ("The reviewer could not be reached."). The
//! switch-flip condition "codePipeline and plannerReview off" therefore goes away: the front runs
//! both, so `NOEVIA_CODE_EXECUTOR=rust` no longer has to wait for either flag to be off.
//!
//! features.plannerReview is read as features.cjs `selected` reads it: the env value, else the
//! typed `feature:plannerReview` row, else (missing or not `'true'`/`'false'`) the legacy
//! `feature:astraReview` row, else the default (off).
//!
//! Named differences (each refused, never run differently):
//! - the Code role on an inference machine (core's relay, #1853) is refused with 409, for the
//!   Planner and the review too (so no role call ever goes to a machine);
//! - the inference budget check (core `modelManager.loadRefusal`) is core's, asked over its bridge:
//!   when core cannot answer, the Planner's pin is refused as over budget ([`BUDGET_UNCHECKED`])
//!   rather than pinned unchecked;
//! - the role engine's endpoint and the engine key a Planner task uses are a snapshot taken from
//!   core's engine facts at its start, for the life of that task; Node's `codeRoleEndpoint` and
//!   `engineKey` re-read them at each use, so a Code role or key changed mid-task reaches Node's
//!   next role call but not the front's.
//!
//! The lease: a task holds the inference admission authority's maintenance-only lease (the one
//! Node's latch takes as `modelManager.enterInference()`, as Node's own Code tasks hold) for its run.
//! A lease the authority ends (Node restarted, stopped confirming it, the hard cap) stops the run
//! (logged `code.lease_lost`): Node's own lease cannot end under a task, the front's can.
//!
//! A Cowork session's task start from chat (`POST /api/chat` with `mode: 'cowork'`, routes/chat.cjs)
//! is the front's too ([`cowork`], called by chat_turn.rs after chat_edge.rs's refusals): the
//! same service start with Node's Cowork body and answers (noevia#2671). `NOEVIA_RUST_COWORK` is
//! no longer read. A start the front leaves to core (below) gets core's 409 refusal. Two rules of its own (noevia#2675):
//! - only a start whose `features.codeHarness` the edge read as on is the front's: an unreadable
//!   setting (chat_edge.rs lets such a start through unchecked) goes to core, whose own checks
//!   answer it, so an empty `projectId` there is core's 409, never this front's 404;
//! - named difference: the start is not watched for the loss of the chat gate's lease. Node's gate
//!   cannot be lost under a start; the front's can (core restarted or stopped confirming it). The
//!   start runs to its end and is answered (202 with its task, or its refusal): a task that was
//!   made must not be answered as lost, because the client's retry would meet "This project
//!   already has a task running." beside a task it was never shown. The task holds its own
//!   lease, so nothing runs uncovered. A client that leaves mid-start drops the request (and the
//!   gate's lease with it) while the blocking start finishes; the task is then on the Code panel.
//!
//! Code actions are answered only when core says the front owns them (`owner: 'front'` on the
//! facts bridge); a core that still runs Code tasks itself gets 503, never a second writer.
use crate::code_egress::Issuer;
use crate::task_routes::{self, Facts};
use crate::{identity::Rejection, reply, App};
use axum::{
    body::Body,
    http::{Response, StatusCode},
    response::IntoResponse,
};
use code_harness::executor::{Egress, Engine, Fail, Lease};
use code_harness::pipeline_host::{EngineRoles, Flag, PipeHost, PipeVerify};
use code_harness::review_gate::{PlannerReview, Reviewer, Unconfigured, Unreachable};
use code_harness::service::{
    default_harnesses, parse_repos, parse_user, Inference, Options, Parts, Project, Resolved,
    Service, Setup, APPROVAL_TIMEOUT,
};
use code_pipeline::driver;
use engine_admission::{Admission, Ask};
use js_json::{to_js_string, wtf16, JValue};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The retired switch's name: the front runs Code tasks whatever it says. Kept for the release
/// kit's switch inventory (noevia deploy/release-kit/switch-code.txt) and core's frontOwnsCode.
pub const SWITCH: &str = "NOEVIA_CODE_EXECUTOR";
/// The release pairing guard's positive evidence (noevia deploy/tools/assemble-release.sh, noevia#3100):
/// this front runs every Code task and reads no executor switch; Core beside it must say the same
/// (rust-code-executor.cjs `frontOwnsCode() { return true; }`).
pub const FRONT_RUNS_EVERY_CODE_TASK: bool = true;
const ENGINE_PATH: &str = "/internal/code/engine";
const ENGINE_DEADLINE: Duration = Duration::from_secs(5);
/// At most this many Code or Cowork starts run at once (each holds a blocking worker); one more is 503.
pub const STARTS: usize = 16;
const UNAVAILABLE: &str = "Code tasks are unavailable right now. Try again shortly.";
/// The Planner's pin when core cannot say whether the model fits the inference budget.
pub const BUDGET_UNCHECKED: &str =
    "The inference memory budget could not be checked, so no model was pinned for this task.";
const ON_A_MACHINE: &str = "The Code role runs on an inference machine, which this server's native Code executor cannot reach yet. Move the Code role back to this machine, or ask an administrator.";
/// noevia#2122: the sandbox would be handed the model engine's key.
pub const KEY_NEEDS_RELAY: &str = "The model engine has a key, and this server would have to give it to the code sandbox. The task was not started. Ask an administrator to turn on the Code relay for this machine (NOEVIA_RUST_CODE_RELAY_LOCAL).";
/// noevia#2122: the local relay is wanted but its listener never came up.
const LOCAL_RELAY_UNAVAILABLE: &str = "The Code relay is not running, so the sandbox has no route to the model. The task was not started.";
/// core `readJson`'s limit.
const BODY_LIMIT: usize = 1024 * 1024;

/// The deployment's Code configuration, as core index.cjs and code-acp.cjs read it.
#[derive(Clone, Default)]
pub struct Settings {
    pub repos: String,
    pub harness_name: Option<String>,
    pub harness_version: Option<String>,
    pub endpoint: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub tree_root: Option<String>,
    pub harness_user: Option<String>,
    /// `CODE_APPROVAL_TIMEOUT_MS`: how long a question may hold the agent's program, 100 ms to
    /// [`APPROVAL_TIMEOUT`] (the default). Never longer: the sandbox's bridge refuses by itself then.
    pub question_wait: Option<Duration>,
    pub path: Option<String>,
    pub lang: Option<String>,
    /// `CODE_VERIFY_ENDPOINT`: the pipeline's verifier.
    pub verify_endpoint: Option<String>,
    /// Track R11: what the front's own engine facts read of the environment (code_facts.rs).
    pub facts: crate::code_facts::Settings,
    /// Optional authenticated client for `code-worktree-helper` (`WEB_HARDENING_MODE=unprivileged`, #4317).
    pub worktree_helper: Option<crate::code_worktree_helper::Client>,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A `http://user:pass@host` sandbox or verifier address must not reach a log through Debug (#838,
        // the class of noevia#2796).
        let shown = |e: &Option<String>| e.clone().map(engine_facts::provider::without_userinfo);
        f.debug_struct("Settings")
            .field("repos", &self.repos)
            .field("harness_name", &self.harness_name)
            .field("harness_version", &self.harness_version)
            .field("endpoint", &shown(&self.endpoint))
            .field("command", &self.command)
            .field("args", &self.args)
            .field("tree_root", &self.tree_root)
            .field("harness_user", &self.harness_user)
            .field("question_wait", &self.question_wait)
            .field("path", &self.path)
            .field("lang", &self.lang)
            .field("verify_endpoint", &shown(&self.verify_endpoint))
            .field("facts", &self.facts)
            .field("worktree_helper", &self.worktree_helper)
            .finish()
    }
}

impl Settings {
    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Settings {
        let set = |k: &str| get(k).filter(|v| !v.is_empty());
        Settings {
            repos: get("CODE_REPOS").unwrap_or_default(),
            harness_name: get("CODE_HARNESS_NAME"),
            harness_version: get("CODE_HARNESS_VERSION"),
            endpoint: set("CODE_HARNESS_ENDPOINT"),
            command: set("CODE_HARNESS_COMMAND"),
            args: get("CODE_HARNESS_ARGS")
                .unwrap_or_default()
                .split(' ')
                .filter(|a| !a.is_empty())
                .map(str::to_string)
                .collect(),
            tree_root: set("CODE_WORKSPACE_ROOT"),
            harness_user: get("CODE_HARNESS_USER"),
            question_wait: set("CODE_APPROVAL_TIMEOUT_MS")
                .and_then(|ms| ms.trim().parse().ok())
                .map(Duration::from_millis)
                .filter(|w| (Duration::from_millis(100)..=APPROVAL_TIMEOUT).contains(w)),
            path: get("PATH"),
            lang: get("LANG"),
            verify_endpoint: set("CODE_VERIFY_ENDPOINT"),
            facts: crate::code_facts::Settings::from_lookup(get),
            worktree_helper: None,
        }
    }

    /// features.cjs `codeSandboxReason(env) === null`: `CODE_HARNESS_ENDPOINT` not blank after JS's
    /// `trim` (Unicode white space and U+FEFF, without U+0085).
    pub fn sandbox_available(&self) -> bool {
        self.endpoint.as_deref().is_some_and(|e| {
            !e.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
                .is_empty()
        })
    }

    /// The sandbox wins when both are set (code-acp.cjs `createAcpTransport`).
    fn transport(&self) -> Option<code_acp::Transport> {
        if let Some(e) = &self.endpoint {
            return Some(code_acp::Transport::Socket(e.clone()));
        }
        self.command.as_ref().map(|c| code_acp::Transport::Spawn {
            command: c.clone(),
            args: self.args.clone(),
        })
    }
}

/// One Code action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Start(String),
    /// project, task
    Decide(String, String),
    /// project, task
    Cancel(String, String),
    /// core's 405, after the flag, the administrator and the project.
    NotAllowed(String),
}

impl Action {
    fn project(&self) -> &str {
        match self {
            Action::Start(p)
            | Action::Decide(p, _)
            | Action::Cancel(p, _)
            | Action::NotAllowed(p) => p,
        }
    }
}

/// core's `PATTERN`, `^\/api\/projects\/([^/]+)\/code(?:\/([0-9a-f-]{36}))?(?:\/(approve|cancel))?$`,
/// less the reads the front already answers (task_routes.rs): `None` is not a Code action.
pub fn parse(method: &str, path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/api/projects/")?;
    let (project, tail) = rest.split_once('/')?;
    if project.is_empty() {
        return None;
    }
    let mut tail = tail.strip_prefix("code")?;
    let mut task = None;
    if let Some(after) = tail.strip_prefix('/') {
        let id = after.get(..36).filter(|id| {
            id.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
        });
        if let Some(id) = id {
            task = Some(id.to_string());
            tail = after.get(36..).unwrap_or("");
        }
    }
    let approve = match tail {
        "" => None,
        "/approve" => Some(true),
        "/cancel" => Some(false),
        _ => return None,
    };
    let p = project.to_string();
    let post = method == "POST";
    Some(match (task, approve) {
        // `!taskId`: a POST starts a task (`.../code/approve` too, as core's pattern matches it).
        (None, _) if post => Action::Start(p),
        (None, None) | (Some(_), None) if method == "GET" => return None,
        (Some(t), Some(true)) if post => Action::Decide(p, t),
        (Some(t), Some(false)) if post => Action::Cancel(p, t),
        _ => Action::NotAllowed(p),
    })
}

/// routes/code.cjs's answer for a failure: `status || 500`, the public words, else the message
/// of an error that has a status, else "Code request failed".
fn refused(e: &Fail) -> Response<Body> {
    let message = match (&e.public_message, e.status) {
        (Some(m), _) if !m.is_empty() => m.clone(),
        (_, Some(_)) => e.message.clone(),
        (_, None) => "Code request failed".to_string(),
    };
    let status = e
        .status
        .and_then(|s| StatusCode::from_u16(s).ok())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut body = vec![("error", JValue::Str(message))];
    // What the page goes by; the words are for a person.
    if let (409, code @ JValue::Str(_)) = (status.as_u16(), e.result.get("code")) {
        body.push(("code", code.clone()));
    }
    answer(status, &JValue::obj(body))
}

fn answer(status: StatusCode, body: &JValue) -> Response<Body> {
    reply::json_text(
        status,
        wtf16::stringify(body).unwrap_or_else(|| "null".into()),
        true,
    )
}

fn failed() -> Response<Body> {
    reply::error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Code request failed",
        true,
    )
}

/// core `readJson`: at most 1 MiB, an empty body is `{}`.
async fn read_json(body: Body) -> Result<JValue, Box<Response<Body>>> {
    let read = crate::account_routes::read_body(body, BODY_LIMIT)
        .await
        .map_err(|()| Box::new(reply::error(StatusCode::BAD_REQUEST, "invalid JSON", true)))?;
    if read.over {
        return Err(Box::new(reply::error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request exceeds size limit",
            true,
        )));
    }
    if read.bytes.is_empty() {
        return Ok(JValue::Obj(Vec::new()));
    }
    wtf16::parse(&String::from_utf8_lossy(&read.bytes))
        .map_err(|_| Box::new(reply::error(StatusCode::BAD_REQUEST, "invalid JSON", true)))
}

/// `String(x || '')`.
fn text_of(v: &JValue) -> String {
    if v.truthy() {
        to_js_string(v).unwrap_or_default()
    } else {
        String::new()
    }
}

/// The egress controller, over the front's own issuer (code_egress.rs), as core's
/// code-egress-client.cjs answers it: a revoke that is not confirmed and final is the uncertain report.
pub(crate) struct FrontEgress {
    issuer: Arc<Issuer>,
    rt: tokio::runtime::Handle,
    /// The request that started the task, for the Diary lock: a grant is asked for on a thread that knows
    /// no caller, and while any key is locked an unknown caller gets none. `None`: unknown.
    caller: Option<crate::egress::EgressContext>,
}

/// The egress controller over the front's issuer, for Browser tasks too (browser_routes.rs): one
/// proxy per deployment, each task scoped by its own grant.
pub(crate) fn front_egress(app: &App) -> Option<Arc<FrontEgress>> {
    egress_for(app, None)
}

/// [`front_egress`] whose grants are asked for as `caller`.
fn egress_for(app: &App, caller: Option<crate::egress::EgressContext>) -> Option<Arc<FrontEgress>> {
    let rt = tokio::runtime::Handle::current();
    app.code_egress
        .clone()
        .map(|issuer| Arc::new(FrontEgress { issuer, rt, caller }))
}

/// code-egress-client.cjs `EgressUnavailableError`.
fn egress_down() -> Fail {
    Fail::new(Some(503), "native egress is unavailable")
}

impl Egress for FrontEgress {
    fn endpoint(&self) -> Option<String> {
        self.issuer
            .status()
            .get("endpoint")
            .and_then(|e| e.as_str())
            .map(str::to_string)
    }
    fn available(&self) -> bool {
        self.issuer.status().get("available") == Some(&serde_json::Value::Bool(true))
    }
    fn grant(&self, task_id: &str, domains: &[String]) -> Result<JValue, Fail> {
        let grant = self.issuer.grant(task_id, domains);
        let handle = match self.caller.clone() {
            Some(caller) => self
                .rt
                .block_on(crate::egress::scope_context(caller, grant)),
            None => self.rt.block_on(grant),
        }
        .map_err(|_| egress_down())?;
        Ok(JValue::obj([
            ("handle", JValue::Str(handle.id)),
            ("taskId", JValue::Str(handle.task_id)),
            (
                "domains",
                JValue::Arr(handle.domains.into_iter().map(JValue::Str).collect()),
            ),
            ("token", JValue::Str(handle.token)),
        ]))
    }
    fn revoke(&self, grant: &JValue) -> Result<JValue, Fail> {
        let uncertain = || {
            JValue::obj([
                ("confirmed", JValue::Bool(false)),
                (
                    "report",
                    JValue::obj([
                        ("available", JValue::Bool(false)),
                        ("state", JValue::Str("uncertain".into())),
                        ("final", JValue::Bool(false)),
                        ("partial", JValue::Bool(true)),
                    ]),
                ),
            ])
        };
        let handle = grant.get("handle").as_str().unwrap_or("").to_string();
        let Ok(done) = self
            .rt
            .block_on(self.issuer.revoke(&handle, Some(10_000.0)))
        else {
            return Ok(uncertain());
        };
        let done = wtf16::parse(&done.to_string()).unwrap_or(JValue::Null);
        let ok = done.get("confirmed").as_bool() == Some(true)
            && done.get("report").is_object()
            && done.get("report").get("final").as_bool() == Some(true);
        Ok(if ok {
            JValue::obj([
                ("confirmed", JValue::Bool(true)),
                ("report", done.get("report").clone()),
            ])
        } else {
            uncertain()
        })
    }
    fn forget(&self, grant: &JValue, snapshot_id: &str) -> Result<JValue, Fail> {
        let handle = grant.get("handle").as_str().unwrap_or("").to_string();
        let confirmed = self
            .rt
            .block_on(self.issuer.forget(&handle, snapshot_id))
            .unwrap_or(false);
        Ok(JValue::obj([("confirmed", JValue::Bool(confirmed))]))
    }
}

/// The maintenance-only lease of one start, and whether a tune is active.
struct FrontGate {
    paused: bool,
    model: String,
    admission: Arc<Admission>,
    rt: tokio::runtime::Handle,
}

struct Held {
    lease: Option<engine_admission::Lease>,
    rt: tokio::runtime::Handle,
    watch: Option<tokio::task::JoinHandle<()>>,
}

impl code_harness::executor::Holding for Held {
    /// The authority ends a lease that no longer covers its holder (`Lease::lost`).
    fn on_lost(&mut self, hook: Box<dyn FnOnce() + Send>) {
        let Some(lost) = self.lease.as_ref().map(|l| l.lost().clone()) else {
            return;
        };
        self.watch = Some(self.rt.spawn(async move {
            lost.cancelled().await;
            // Stopping the run takes locks and waits briefly: not on a runtime worker.
            let _ = tokio::task::spawn_blocking(hook).await;
        }));
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(w) = self.watch.take() {
            w.abort();
        }
        if let Some(lease) = self.lease.take() {
            self.rt.spawn(lease.release());
        }
    }
}

impl Inference for FrontGate {
    fn enter(&self) -> Result<Lease, Fail> {
        let cancel = model_stream::Cancel::new();
        let lease = self
            .rt
            .block_on(
                self.admission
                    .enter(Ask::Embedding { model: &self.model }, &cancel),
            )
            .map_err(|r| Fail {
                status: Some(r.status),
                message: r.message.clone(),
                public_message: Some(r.message),
                result: JValue::Undefined,
            })?;
        Ok(Box::new(Held {
            lease: Some(lease),
            rt: self.rt.clone(),
            watch: None,
        }))
    }
    fn paused(&self) -> bool {
        self.paused
    }
}

fn log_code(entry: &JValue) {
    println!("[code] {}", wtf16::stringify(entry).unwrap_or_default());
}

/// features.cjs `enabled(name)` for a restart-free flag: the env value, else the admin setting,
/// else the default; an unreadable setting is off.
pub fn feature(app: &App, feature: server_features::Feature) -> bool {
    feature_with(app, feature, availability(app, feature))
}

/// `feature` with the runtime availability the caller knows (task_routes.rs: Browser mode's engine).
pub(crate) fn feature_with(
    app: &App,
    feature: server_features::Feature,
    availability: server_features::Availability,
) -> bool {
    let env = server_features::Feature::ALL
        .iter()
        .position(|f| *f == feature)
        .and_then(|i| app.config.feature_context_env.get(i).copied().flatten());
    let stored = if env.is_some() {
        None
    } else {
        // features.cjs `selected`: the typed row, then the declared legacy row
        // (`feature:astraReview` for plannerReview) when the new one is missing or not typed.
        app.writes.writer().ok().and_then(|w| {
            w.read(|r| server_account::feature_context::startup::selected(r, feature))
                .ok()
                .flatten()
                .map(|on| if on { "true" } else { "false" })
        })
    };
    server_features::evaluate_with_context(feature, env, stored, availability, None).enabled
}

/// features.cjs's runtime availability for the flags Code mode reads: the Code-sandbox ones
/// (codePipeline, codeMerge) exactly when `codeSandboxReason` is null, i.e. `CODE_HARNESS_ENDPOINT`
/// is set and not blank (JS `trim`); every other flag Code mode reads (codeHarness, plannerReview,
/// executorGuard, constrainedPlanDecoding) has no runtime availability and needs none.
fn availability(app: &App, feature: server_features::Feature) -> server_features::Availability {
    use server_features::{Availability, AvailabilityKind};
    match server_features::spec(feature).availability {
        AvailabilityKind::CodeSandbox if app.config.code.sandbox_available() => {
            Availability::Available
        }
        AvailabilityKind::CodeSandbox => Availability::Unavailable,
        _ => Availability::Unknown,
    }
}

/// The flags the pipeline reads during a run (core index.cjs `merge`, `constrain`, the guard).
fn pipeline_flag(app: &App, flag: Flag) -> bool {
    use server_features::Feature;
    feature(
        app,
        match flag {
            Flag::Merge => Feature::CodeMerge,
            Flag::Constrain => Feature::ConstrainedPlanDecoding,
            Flag::Guard => Feature::ExecutorGuard,
        },
    )
}

/// core index.cjs's `pipeline: { enabled, create }` for the front.
struct FrontPipeline {
    app: std::sync::Weak<App>,
    rt: tokio::runtime::Handle,
    verify: Arc<code_verify::Adapter>,
}

/// core's `role` engine fact (index.cjs `codeRoleEndpoint`): `None` when core did not give one.
pub fn role_endpoint(facts: &JValue) -> Option<role_engine::Endpoint> {
    let role = facts.get("role");
    if !role.is_object() {
        return None;
    }
    let text = |v: &JValue| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    Some(role_engine::Endpoint {
        base_url: text(role.get("baseUrl")),
        api_key: text(role.get("apiKey")),
        model: text(role.get("model")),
        provider: JValue::obj([(
            "capabilities",
            JValue::obj([(
                "jsonSchemaParam",
                JValue::Bool(role.get("jsonSchema").as_bool() == Some(true)),
            )]),
        )]),
        external: role.get("external").as_bool() == Some(true),
        // The Code role on an inference machine (noevia#3224): the target object as Node's `codeRoleEndpoint`.
        machine: Some(role.get("machine").clone()).filter(JValue::is_object),
    })
}

impl FrontPipeline {
    /// This start's Code role engine (core's `role` fact) and the key its leak guard looks for (the
    /// default provider's, never the role fact's: that one is held back for an external provider,
    /// #2631), or `None` without a role.
    fn roles(&self, resolved: &Resolved) -> Option<(EngineRoles<FrontRoles>, Option<String>)> {
        let endpoint = role_endpoint(resolved.facts.as_ref()?)?;
        let client = crate::egress::Client::model_default().ok()?;
        let app = self.app.upgrade();
        let engine_key = app.as_ref().and_then(|a| a.config.code.facts.guard_key());
        // noevia#3599 (R3): under NOEVIA_RUST_CODE_RELAY_LOCAL=1, `facts.role.apiKey` is scrubbed
        // before leaving `resolve()`, so `endpoint.api_key` never carries the engine key. Keep the
        // local router auth strictly server-side inside `FrontRoles` for its two allowlisted routes.
        let local_auth = app.as_ref().and_then(|a| {
            if !a.config.code_relay_local || endpoint.external || endpoint.machine.is_some() {
                return None;
            }
            let (base, key) = a.config.code.facts.local_role_auth()?;
            let ep_base = endpoint
                .base_url
                .as_deref()
                .and_then(crate::code_facts::normalize_local_base)?;
            (ep_base == base).then_some((base, LocalAuthKey(key)))
        });
        let engine = role_engine::RoleEngine::new(FrontRoles {
            endpoint,
            app: self.app.clone(),
            client,
            local_auth,
        });
        let roles = EngineRoles {
            engine: Arc::new(engine),
            blocking: Arc::new(role_engine::Blocking::with_handle(self.rt.clone())),
        };
        Some((roles, engine_key))
    }
}

impl Setup for FrontPipeline {
    fn enabled(&self) -> bool {
        use server_features::Feature;
        self.app.upgrade().is_some_and(|app| {
            feature(&app, Feature::CodeHarness) && feature(&app, Feature::CodePipeline)
        })
    }

    fn review_enabled(&self) -> bool {
        self.app
            .upgrade()
            .is_some_and(|app| feature(&app, server_features::Feature::PlannerReview))
    }

    fn reviewer(&self, resolved: &Resolved) -> Arc<dyn Reviewer> {
        // No `role` fact from core: Node's "no reviewer configured". A role fact but no reviewer
        // (the HTTP client could not be built): review_gate's `Unreachable`.
        if resolved.facts.as_ref().and_then(role_endpoint).is_none() {
            return Arc::new(Unconfigured);
        }
        match self.roles(resolved) {
            Some((roles, _)) => Arc::new(PlannerReview::new(
                Arc::new(roles),
                Arc::new(|e| log_code(&e)),
            )),
            None => Arc::new(Unreachable),
        }
    }

    fn create(&self, parts: Parts, resolved: &Resolved) -> Option<driver::Deps> {
        let (roles, engine_key) = self.roles(resolved)?;
        let app = self.app.clone();
        let flag = move |f: Flag| app.upgrade().is_some_and(|a| pipeline_flag(&a, f));
        Some(driver::Deps::new(
            parts.jobs,
            parts.workspaces,
            parts.harness,
            Some(Arc::new(roles)),
            Some(Arc::new(PipeVerify {
                adapter: self.verify.clone(),
                workspaces: parts.tree,
            })),
            parts.approvals,
            Arc::new(PipeHost {
                flag: Arc::new(flag),
                engine_key,
                log: Arc::new(|e| log_code(&e)),
                now: Arc::new(server_projects::task_store::date_now),
            }),
        ))
    }
}

/// The role engine's dependencies in the front (core index.cjs `createRoleEngine({...})`): this
/// start's endpoint, the front's HTTP client (no redirect, no proxy), the sidecars' models as
/// the keep-list (core's facts), the roles file beside models.ini, core's budget check, no
/// admission (production passes none) and no machines (refused before any start).
struct LocalAuthKey(zeroize::Zeroizing<String>);

impl LocalAuthKey {
    fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for LocalAuthKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

pub struct FrontRoles {
    endpoint: role_engine::Endpoint,
    app: std::sync::Weak<App>,
    client: crate::egress::Client,
    /// Server-side only `(normalized_base_url, api_key)` used strictly for `GET {base}/models` and
    /// `POST {base}/v1/chat/completions` when `NOEVIA_RUST_CODE_RELAY_LOCAL=1` scrubbed
    /// `facts.role.apiKey` (noevia#3599 R3). Never exposed in `facts`, `endpoint`, or the sandbox.
    local_auth: Option<(String, LocalAuthKey)>,
}

/// Whether server-side `local_auth` permits attaching the local router Bearer key to `(method, url)`.
/// Both `base` and `url` are parsed strictly with `url::Url::parse` (rejecting userinfo, query,
/// fragment, backslashes, missing host, non-http(s) schemes, and raw dot-segments) and compared on
/// canonical origin + exact path (noevia#3599 B1).
fn local_auth_allows(local_auth: &Option<(String, LocalAuthKey)>, method: &str, url: &str) -> bool {
    let Some((base, _)) = local_auth.as_ref() else {
        return false;
    };
    let Some((base_origin, base_path)) = crate::code_facts::parse_strict_http_url(base) else {
        return false;
    };
    let Some((req_origin, req_path)) = crate::code_facts::parse_strict_http_url(url) else {
        return false;
    };
    if req_origin != base_origin {
        return false;
    }
    let base_prefix = base_path.trim_end_matches('/');
    (method == "GET" && req_path == format!("{base_prefix}/models"))
        || (method == "POST" && req_path == format!("{base_prefix}/v1/chat/completions"))
}

/// Scrub engine keys out of `facts.role.apiKey` and `facts.engine.apiKey` when
/// `NOEVIA_RUST_CODE_RELAY_LOCAL=1` is on for this machine's engine (noevia#3599 R3).
fn scrub_local_facts_keys(facts: &mut JValue, settings: &crate::code_facts::Settings) {
    let JValue::Obj(top) = facts else {
        return;
    };
    let guard = settings.guard_key();
    let is_secret = |k: &str| settings.is_engine_key(k) || guard.as_deref() == Some(k);
    for (name, entry) in top.iter_mut() {
        let JValue::Obj(items) = entry else {
            continue;
        };
        if name == "engine" {
            wtf16::set(items, "apiKey", JValue::Null);
        } else if name == "role" {
            let scrub = items
                .iter()
                .find(|(k, _)| k == "apiKey")
                .and_then(|(_, v)| v.as_str())
                .is_some_and(is_secret);
            if scrub {
                wtf16::set(items, "apiKey", JValue::Null);
            }
        }
    }
}

/// A response body, chunk by chunk.
pub struct FrontBody(Option<reqwest::Response>);

fn transport(detail: impl ToString) -> role_engine::TransportError {
    role_engine::TransportError {
        detail: detail.to_string(),
    }
}

impl role_engine::Body for FrontBody {
    async fn read(&mut self) -> Result<Option<Vec<u8>>, role_engine::TransportError> {
        match self.0.as_mut() {
            None => Ok(None),
            Some(r) => r
                .chunk()
                .await
                .map(|c| c.map(|b| b.to_vec()))
                .map_err(transport),
        }
    }
    fn cancel(&mut self) {
        self.0 = None;
    }
}

impl role_engine::Deps for FrontRoles {
    type Body = FrontBody;

    fn engine(&self) -> Option<role_engine::Endpoint> {
        Some(self.endpoint.clone())
    }

    async fn fetch(
        &self,
        req: role_engine::Request,
        cancel: role_engine::Cancel,
    ) -> Result<role_engine::Response<FrontBody>, role_engine::TransportError> {
        let method = if req.method == "GET" {
            reqwest::Method::GET
        } else {
            reqwest::Method::POST
        };
        let mut b = self.client.request(method, &req.url);
        let mut has_auth = false;
        for (k, v) in &req.headers {
            if k.eq_ignore_ascii_case("authorization") {
                has_auth = true;
            }
            b = b.header(k.as_str(), v.as_str());
        }
        if !has_auth && local_auth_allows(&self.local_auth, req.method, &req.url) {
            if let Some((_, key)) = &self.local_auth {
                if let Some(value) = crate::bearer::bearer(key.expose()) {
                    b = b.header(reqwest::header::AUTHORIZATION, value);
                }
            }
        }
        if let Some(body) = req.body {
            b = b.body(body);
        }
        if let Some(ms) = req.timeout_ms {
            b = b.timeout(Duration::from_millis(ms));
        }
        let sent = tokio::select! {
            r = b.send() => r.map_err(transport)?,
            () = cancel.cancelled() => return Err(transport("aborted")),
        };
        Ok(role_engine::Response {
            status: sent.status().as_u16(),
            body: FrontBody(Some(sent)),
        })
    }

    async fn keep(&self) -> Option<Vec<String>> {
        let app = self.app.upgrade()?;
        crate::model_state_routes::sidecar_names(&app)
            .await
            .map(|names| names.into_iter().collect())
    }

    fn system_roles(&self) -> std::collections::HashMap<String, String> {
        self.app
            .upgrade()
            .map(|a| crate::model_kind::roles_beside(a.config.sizing.presets_path()))
            .unwrap_or_default()
    }

    async fn budget_refusal(&self, model: &str) -> Option<role_engine::BudgetRefusal> {
        use crate::model_maint::node_lease::LoadDecision;
        let unchecked = || role_engine::BudgetRefusal {
            error: Some(BUDGET_UNCHECKED.into()),
        };
        let Some(app) = self.app.upgrade() else {
            return Some(unchecked());
        };
        match app.config.maint.load_decision(model, None).await {
            LoadDecision::Proceed => None,
            LoadDecision::Refused(r) => Some(role_engine::BudgetRefusal {
                error: r.get("error").and_then(|e| e.as_str()).map(str::to_string),
            }),
            LoadDecision::Unavailable => Some(unchecked()),
        }
    }

    fn has_machines(&self) -> bool {
        self.machines().is_some()
    }

    async fn machine_ready(&self, target: &JValue) -> Result<role_engine::MachineReady, ()> {
        let machines = self.machines().ok_or(())?;
        let (ok, code, error) = machines.role_ready(target).await.ok_or(())?;
        Ok(role_engine::MachineReady { ok, code, error })
    }

    async fn machine_fetch(
        &self,
        req: role_engine::Request,
        cancel: role_engine::Cancel,
    ) -> Result<role_engine::Response<FrontBody>, role_engine::TransportError> {
        let machines = self.machines().ok_or_else(|| transport("no machines"))?;
        let sent = tokio::select! {
            r = machines.role_send(req.method != "GET", &req.url, &req.headers, req.body, req.timeout_ms) => r.map_err(transport)?,
            () = cancel.cancelled() => return Err(transport("aborted")),
        };
        Ok(role_engine::Response {
            status: sent.status().as_u16(),
            body: FrontBody(Some(sent)),
        })
    }

    fn machine_connect_error(
        &self,
        target: &JValue,
        error: &role_engine::TransportError,
    ) -> Option<String> {
        self.machines()?.role_connect_text(target, &error.detail)
    }

    fn log(&self, entry: JValue) {
        log_code(&entry);
    }

    fn now(&self) -> f64 {
        server_projects::task_store::date_now()
    }
}

impl FrontRoles {
    /// The Code machines client, only while the relay is on (`NOEVIA_RUST_CODE_RELAY=1`): off, a Code role
    /// on a machine never reaches here (the start is refused first, as before).
    fn machines(&self) -> Option<Arc<crate::code_relay::FrontMachines>> {
        let app = self.app.upgrade()?;
        if !app.config.code_relay {
            return None;
        }
        app.code_relay.get().map(|s| Arc::clone(&s.machines))
    }
}

/// The process's Code service, made on first use.
pub fn service(app: &Arc<App>) -> Arc<Service> {
    app.code_service
        .get_or_init(|| {
            let s = &app.config.code;
            let rt = tokio::runtime::Handle::current();
            let egress = front_egress(app).map(|e| e as Arc<dyn Egress>);
            let worktree_helper = s
                .worktree_helper
                .clone()
                .map(|c| Arc::new(c) as Arc<dyn code_harness::service::WorktreeHelper>);
            Service::new_with_worktree_helper(
                Options {
                    turn_times: Some(crate::chat_prepare_shadow::server_time_zone()),
                    repos: parse_repos(&s.repos),
                    harnesses: default_harnesses(
                        s.harness_name.as_deref(),
                        s.harness_version.as_deref(),
                    ),
                    sandboxed: s.endpoint.is_some(),
                    transport: s.transport(),
                    tree_root: s.tree_root.clone(),
                    harness_user: parse_user(s.harness_user.as_deref()),
                    egress,
                    // Every start resolves its own engine (core's bridge); none is ever run without it.
                    engine: Arc::new(Engine::default),
                    inference: None,
                    guard: Arc::new(|| false),
                    log: Arc::new(|entry| log_code(&entry)),
                    now: Arc::new(server_projects::task_store::date_now),
                    timeout: s.question_wait.unwrap_or(APPROVAL_TIMEOUT),
                    base_path: s.path.clone(),
                    base_lang: s.lang.clone(),
                    new_id: Arc::new(server_projects::source_jobs::new_id),
                    epoch: server_projects::source_jobs::new_id(),
                    pipeline: Some(Arc::new(FrontPipeline {
                        app: Arc::downgrade(app),
                        rt: rt.clone(),
                        verify: Arc::new(code_verify::Adapter::new(Some(Box::new(
                            code_verify::Verify::new(code_verify::Options {
                                log: Box::new(|e| log_code(&e.to_json())),
                                ..code_verify::Options::new(s.verify_endpoint.clone())
                            }),
                        )
                            as Box<dyn code_verify::Verifier>))),
                    })),
                },
                worktree_helper,
            )
        })
        .clone()
}

/// What core says for one start (the tune state and last loaded model code_facts.rs takes from it):
/// its answer on `/internal/code/engine`, or `None`. A project core
/// does not know (or a bridge that is not mounted, which answers the same 404) is no answer: the
/// front has just found it.
async fn core_facts(app: &App, user: &str, project: &str) -> Option<JValue> {
    let body = json!({ "user": user, "projectId": project });
    let (status, bytes) = app
        .config
        .research
        .node_call(ENGINE_PATH, &body, ENGINE_DEADLINE)
        .await?;
    (status == 200)
        .then(|| wtf16::parse(&String::from_utf8_lossy(&bytes)).ok())
        .flatten()
        .filter(JValue::is_object)
}

/// The engine facts for one start, called by the service where Node read the engine: after the
/// body's checks and the one-task check. The front's own (code_facts.rs); a missing answer is the
/// "unavailable" 503.
async fn resolve(
    app: Arc<App>,
    user: String,
    project: String,
    record: JValue,
    native: Arc<std::sync::atomic::AtomicBool>,
    named: Option<String>,
    person: bool,
) -> Result<Resolved, Fail> {
    let down = || fail(503, UNAVAILABLE);
    // The whole native answer (registry, roles file, settings, core's tune state) has one deadline:
    // this runs on a start's blocking worker, which must not wait unbounded.
    let facts = tokio::time::timeout(
        ENGINE_DEADLINE,
        crate::code_facts::native(&app, &user, &record, || core_facts(&app, &user, &project)),
    )
    .await
    .map_err(|_| down())?
    .map_err(|_| down())?;
    let on_a_machine = facts.get("machine").as_bool() == Some(true);
    // Switch off (or no relay client): the old 409. On: the relay below.
    let relay = if on_a_machine {
        match app.code_relay.get() {
            Some(relay) if app.config.code_relay => Some(Arc::clone(relay)),
            _ => return Err(fail(409, ON_A_MACHINE)),
        }
    } else {
        None
    };
    // The Planner and its review on a machine (noevia#3224): with the relay on, the role engine's endpoint
    // is the machine itself (Node's `codeRoleEndpoint` on a machine: `<machine>/v1`, no key, the target as
    // `machine`), where the facts hold none. Asked only when the facts left a `role` slot (a pipeline or
    // review is wanted); a registry that does not read leaves the slot empty and the refusals as before.
    let mut facts = facts;
    let pinned_machine = if relay.is_some() {
        let target = crate::code_facts::machine_target(&app, &user).await;
        let key = target
            .as_ref()
            .and_then(crate::code_relay::relay_target)
            .and_then(|(t, _)| code_engine_relay::target_key(Some(&t)));
        if matches!(facts.get("role"), JValue::Null) {
            if let Some(target) = target {
                if let (JValue::Obj(items), Some(base), Some(model)) = (
                    &mut facts,
                    target.get("baseUrl").as_str().map(str::to_owned),
                    target.get("model").as_str().map(str::to_owned),
                ) {
                    let role = JValue::obj([
                        (
                            "baseUrl",
                            JValue::Str(format!("{}/v1", base.trim_end_matches('/'))),
                        ),
                        ("apiKey", JValue::Null),
                        ("model", JValue::Str(model)),
                        ("external", JValue::Bool(false)),
                        ("jsonSchema", JValue::Bool(false)),
                        ("machine", target),
                    ]);
                    wtf16::set(items, "role", role);
                }
            }
        }
        key
    } else {
        None
    };
    // The front's own answer, used for a start that goes on (code_facts.rs marker).
    native.store(true, std::sync::atomic::Ordering::Relaxed);
    let e = facts.get("engine");
    let text = |v: &JValue| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let mut engine = Engine {
        base_url: text(e.get("baseUrl")),
        api_key: text(e.get("apiKey")),
        model: text(e.get("model")),
        context_tokens: e.get("contextTokens").as_num(),
    };
    // noevia#2122, noevia#3599 (R1, R2, R3): this machine's engine. Switch on: validate the relay
    // config without minting a lease yet, scrub engine keys from `facts.role.apiKey` /
    // `facts.engine.apiKey`, and open one fresh local relay lease per executor turn via
    // `local_turn_opener` (so queue wait and Planner plan/review cards never eat into `LEASE_TTL`
    // or hold a live token, and multi-turn tasks never hit "already used"). Switch off: as before,
    // except that the engine's key is never handed over.
    let mut local_opener = None;
    let mut gate_model = engine.model.clone().unwrap_or_else(|| "code".into());
    if !on_a_machine {
        if app.config.code_relay_local {
            let relay = app
                .code_relay
                .get()
                .ok_or_else(|| fail(409, LOCAL_RELAY_UNAVAILABLE))?;
            let (local_base, local_model) = relay
                .check_local(
                    engine.base_url.as_deref(),
                    // The model the task names, else the one the facts chose: pinned for the run.
                    named.as_deref().or(engine.model.as_deref()),
                )
                .map_err(|r| fail(409, &r.message))?;
            gate_model = local_model.clone();
            scrub_local_facts_keys(&mut facts, &app.config.code.facts);
            local_opener = Some(crate::code_relay::local_turn_opener(
                Arc::clone(relay),
                tokio::runtime::Handle::current(),
                user.clone(),
                local_base,
                local_model,
                engine.api_key.take(),
                engine.context_tokens,
                person,
            ));
        } else if engine
            .api_key
            .as_deref()
            .is_some_and(|k| app.config.code.facts.is_engine_key(k))
        {
            return Err(fail(409, KEY_NEEDS_RELAY));
        }
    }
    let gate = FrontGate {
        paused: facts.get("paused").as_bool() == Some(true),
        model: gate_model,
        admission: app.config.research.admission(),
        rt: tokio::runtime::Handle::current(),
    };
    let Some(relay) = relay else {
        let resolved_engine = if local_opener.is_some() {
            None
        } else {
            Some(engine)
        };
        return Ok(Resolved {
            engine: resolved_engine,
            turn_opener: local_opener,
            policy: Some(crate::code_policy_routes::lookup(&app, &user)),
            grants: None, // `start` knows the caller
            inference: Some(Arc::new(gate)),
            context: facts.get("context").as_str().unwrap_or("").to_string(),
            facts: Some(facts),
        });
    };
    // A task on a machine (code-harness.cjs runExecutor's `relay.open`, noevia#3258): each
    // executor turn opens its own relay lease right before the agent runs and closes it as soon as
    // the turn ends. No lease is opened here, so Planner plan/review cards never hold a live token.
    let gate = FrontGate {
        model: facts
            .get("role")
            .get("model")
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| engine.model.clone())
            .unwrap_or_else(|| "code".into()),
        ..gate
    };
    let policy = crate::code_policy_routes::lookup(&app, &user);
    Ok(Resolved {
        engine: None,
        turn_opener: Some(crate::code_relay::turn_opener_for(
            relay,
            tokio::runtime::Handle::current(),
            user,
            pinned_machine,
        )),
        policy: Some(policy),
        grants: None,
        inference: Some(Arc::new(gate)),
        context: facts.get("context").as_str().unwrap_or("").to_string(),
        facts: Some(facts),
    })
}

fn fail(status: u16, message: &str) -> Fail {
    Fail {
        status: Some(status),
        message: message.to_string(),
        public_message: Some(message.to_string()),
        result: JValue::Undefined,
    }
}

/// Whether a person started the task: a signed-in browser session. Every start comes with a caller's identity
/// (this route and Cowork's chat turn; no schedule, agent or flow of the front starts Code tasks), and a
/// client's or a service's token is not a person's own word (noevia#4659).
fn started_by_person(authn: &server_auth::Identity) -> bool {
    matches!(authn.credential, server_auth::Credential::Session { .. })
}

/// code-service.cjs `start` for one project the caller owns: the service's answer, or `None` when
/// the blocking task did not finish (a panic).
#[allow(clippy::too_many_arguments)]
async fn start(
    app: &Arc<App>,
    service: Arc<Service>,
    dir: String,
    user: String,
    project_id: String,
    record: JValue,
    body: JValue,
    person: bool,
) -> Option<(Result<JValue, Fail>, bool)> {
    // Admission: at most [`STARTS`] starts hold a blocking worker at once; one more is refused with
    // the "unavailable" 503 at once, never queued (each start's own waits have deadlines).
    static LIMIT: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    let Ok(permit) =
        Arc::clone(LIMIT.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(STARTS))))
            .try_acquire_owned()
    else {
        return Some((Err(fail(503, UNAVAILABLE)), false));
    };
    let (app, rt) = (Arc::clone(app), tokio::runtime::Handle::current());
    let native = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&native);
    // The model the task names (code-service.cjs `body.model`): the local relay pins it (noevia#2122).
    let named = match body.get("model") {
        JValue::Str(m) if !m.is_empty() => Some(m.clone()),
        v if v.truthy() => wtf16::stringify(v),
        _ => None,
    };
    let caller = crate::egress::current_context().map(|c| c.detached_clone());
    let grants = egress_for(&app, caller).map(|e| e as Arc<dyn Egress>);
    tokio::task::spawn_blocking(move || {
        let _held = permit;
        let project = Project {
            id: &project_id,
            record: &record,
        };
        let resolve = || {
            rt.block_on(resolve(
                Arc::clone(&app),
                user.clone(),
                project_id.clone(),
                record.clone(),
                Arc::clone(&flag),
                named.clone(),
                person,
            ))
            .map(|resolved| Resolved {
                grants: grants.clone(),
                ..resolved
            })
        };
        service.start(&dir, Some(&user), &project, &resolve, &body)
    })
    .await
    .ok()
    .map(|r| (r, native.load(std::sync::atomic::Ordering::Relaxed)))
}

/// One Code action, after the session gate.
pub async fn serve(
    app: &Arc<App>,
    authn: server_auth::Identity,
    data_dir: PathBuf,
    action: Action,
    body: Body,
) -> Response<Body> {
    let admin = authn.user.role == server_auth::Role::Admin;
    let user = authn.user.id.as_str().to_owned();
    let person = started_by_person(&authn);
    match task_routes::code_flag(app, &user, admin).await {
        None => return task_routes::unreachable(),
        Some(Facts::Off) => {
            return reply::error(
                StatusCode::NOT_FOUND,
                "Code mode is not enabled on this server.",
                true,
            )
        }
        Some(Facts::Member) => {
            return reply::error(StatusCode::FORBIDDEN, "Administrator required", true)
        }
        Some(Facts::Front) => {}
        // Code mode is on but core still runs Code tasks itself (it does not have the switch, or
        // predates it): the front must not open the tenant's journals beside it.
        Some(Facts::Admin(_)) => {
            return reply::error(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE, true)
        }
    }
    if matches!(action, Action::Start(_) | Action::Decide(_, _)) {
        if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &user).await {
            return refused;
        }
    }
    let Some(project_id) = server_projects::js::decode_uri_component(action.project()) else {
        return failed();
    };
    if task_routes::no_code_for(&project_id) {
        return reply::error(StatusCode::NOT_FOUND, "project not found", true);
    }
    let record = {
        let (data_dir, user, id) = (data_dir.clone(), user.clone(), project_id.clone());
        let switch = app.config.rust_projects;
        tokio::task::spawn_blocking(move || {
            task_routes::project_record(&data_dir, &user, switch, &id)
        })
        .await
    };
    let record = match record {
        Ok(Ok(Some(r))) => r,
        Ok(Ok(None)) => return reply::error(StatusCode::NOT_FOUND, "project not found", true),
        Ok(Err(())) | Err(_) => return failed(),
    };
    let Ok(dir) = server_projects::store::user_dir(&data_dir, &user) else {
        return failed();
    };
    let Some(dir) = dir.to_str().map(str::to_string) else {
        return failed();
    };
    let service = service(app);
    match action {
        Action::NotAllowed(_) => {
            reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true)
        }
        Action::Start(_) => {
            if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &user).await {
                return refused;
            }
            let body = match read_json(body).await {
                Ok(b) => b,
                Err(r) => return *r,
            };
            match start(app, service, dir, user, project_id, record, body, person).await {
                Some((Ok(v), native)) => {
                    crate::code_facts::mark(answer(StatusCode::ACCEPTED, &v), native)
                }
                Some((Err(e), _)) => refused(&e),
                None => Rejection::Unavailable.into_response(),
            }
        }
        Action::Decide(_, task) => {
            if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &user).await {
                return refused;
            }
            let body = match read_json(body).await {
                Ok(b) => b,
                Err(r) => return *r,
            };
            let (decision, approval) = (
                text_of(body.get("decision")),
                text_of(body.get("approvalId")),
            );
            // A task whose question waited without a program goes on with what a start learns, as the
            // person who answers.
            let (app, rt) = (Arc::clone(app), tokio::runtime::Handle::current());
            let caller = crate::egress::current_context().map(|c| c.detached_clone());
            let grants = egress_for(&app, caller).map(|e| e as Arc<dyn Egress>);
            let work = tokio::task::spawn_blocking(move || {
                let resolve = |named: Option<&str>| {
                    rt.block_on(resolve(
                        Arc::clone(&app),
                        user.clone(),
                        project_id.clone(),
                        record.clone(),
                        Arc::default(),
                        named.map(str::to_string),
                        person,
                    ))
                    .map(|resolved| Resolved {
                        grants: grants.clone(),
                        ..resolved
                    })
                };
                service.decide_with(
                    &dir,
                    Some(&user),
                    &project_id,
                    &task,
                    &decision,
                    &approval,
                    &resolve,
                )
            })
            .await;
            match work {
                Ok(Ok(v)) => answer(StatusCode::OK, &v),
                Ok(Err(e)) => refused(&e),
                Err(_) => Rejection::Unavailable.into_response(),
            }
        }
        Action::Cancel(_, task) => {
            let work =
                tokio::task::spawn_blocking(move || service.cancel(&dir, &project_id, &task)).await;
            match work {
                Ok(Ok(v)) => answer(StatusCode::OK, &v),
                Ok(Err(e)) => refused(&e),
                Err(_) => Rejection::Unavailable.into_response(),
            }
        }
    }
}

/// The task reads' facts when the front owns Code (task_routes.rs).
pub async fn facts(app: &Arc<App>, data_dir: &std::path::Path, user: &str) -> Option<JValue> {
    let dir = server_projects::store::user_dir(data_dir, user).ok()?;
    let dir = dir.to_str()?.to_string();
    let service = service(app);
    tokio::task::spawn_blocking(move || service.facts(&dir).ok())
        .await
        .ok()
        .flatten()
}

/// routes/chat.cjs's answer for a Cowork start that failed: `status || 500` and
/// `{error: publicMessage || (status ? message : 'Cowork task could not start'), mode: 'cowork'}`.
fn cowork_refused(e: &Fail) -> Response<Body> {
    let message = match (&e.public_message, e.status) {
        (Some(m), _) if !m.is_empty() => m.clone(),
        (_, Some(_)) => e.message.clone(),
        (_, None) => COWORK_FAILED.to_string(),
    };
    let status = e
        .status
        .and_then(|s| StatusCode::from_u16(s).ok())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    cowork_answer(status, JValue::obj([("error", JValue::Str(message))]))
}

/// `json(res, status, { ...body, mode: 'cowork' })` in routes/chat.cjs's key order: the error, then
/// the mode; a start's `{mode, task}`.
fn cowork_answer(status: StatusCode, body: JValue) -> Response<Body> {
    let mut pairs = match body {
        JValue::Obj(pairs) => pairs,
        _ => Vec::new(),
    };
    pairs.push(("mode".into(), JValue::Str("cowork".into())));
    answer(status, &JValue::Obj(pairs))
}

/// routes/chat.cjs's fallback words for a Cowork start that failed without a status.
pub const COWORK_FAILED: &str = "Cowork task could not start";

/// A Cowork session's task start from chat (routes/chat.cjs `startCoworkTask`, #236), answered
/// by the front's own Code service when the front owns Code tasks: index.cjs's
/// `getProject(String(body.projectId))` (no URI decoding, unlike the Code route), then
/// `codeService.start(workspace, project, { repository: body.repository, prompt: body.message })`
/// (the default capabilities, the first harness, the direct preparation, no domains, no model),
/// answered 202 `{mode: 'cowork', task}`.
///
/// `bytes` is the chat body chat_edge.rs already let through as [`chat_edge::Verdict::Cowork`]
/// (an object, an administrator, `projectId` a non-empty string). `None` means "not the front's":
/// either switch ([`SWITCH`], [`COWORK_SWITCH`]) is unset, the data directory is not configured, core does not say the front owns
/// Code (`owner: 'front'`), the facts bridge did not answer or the body does not parse; the caller
/// then relays the start to core's `/internal/chat/cowork` exactly as before, and core answers it
/// (a core that hands Code to the front refuses it there, which is what this replaces).
///
/// [`chat_edge::Verdict::Cowork`]: crate::chat_edge::Verdict::Cowork
/// Who answers a Cowork start, from the Code flag the front read.
#[derive(Debug, PartialEq, Eq)]
enum CoworkGate {
    /// The front starts the task.
    Front,
    /// The flag could not be read (its bounded read refused or late): the front's 503, never a
    /// relay to Core, which runs no Code task.
    Unavailable,
    /// Off, a member, or a Core that says it runs Code itself: Core answers, as before.
    Core,
}

fn cowork_gate(facts: Option<&Facts>) -> CoworkGate {
    match facts {
        Some(Facts::Front) => CoworkGate::Front,
        None => CoworkGate::Unavailable,
        Some(_) => CoworkGate::Core,
    }
}

pub async fn cowork(
    app: &Arc<App>,
    authn: &server_auth::Identity,
    bytes: &[u8],
) -> Option<Response<Body>> {
    let data_dir = app.config.data_dir.clone()?;
    let admin = authn.user.role == server_auth::Role::Admin;
    let user = authn.user.id.as_str().to_owned();
    let person = started_by_person(authn);
    match cowork_gate(task_routes::code_flag(app, &user, admin).await.as_ref()) {
        CoworkGate::Front => {}
        CoworkGate::Unavailable => {
            return Some(cowork_answer(
                StatusCode::SERVICE_UNAVAILABLE,
                JValue::obj([("error", JValue::Str(UNAVAILABLE.into()))]),
            ))
        }
        CoworkGate::Core => return None,
    }
    let body = wtf16::parse(&String::from_utf8_lossy(bytes)).ok()?;
    let project_id = body.get("projectId").as_str()?.to_string();
    if task_routes::no_code_for(&project_id) {
        return Some(cowork_answer(
            StatusCode::NOT_FOUND,
            JValue::obj([("error", JValue::Str("project not found".into()))]),
        ));
    }
    let failed = || {
        cowork_answer(
            StatusCode::INTERNAL_SERVER_ERROR,
            JValue::obj([("error", JValue::Str(COWORK_FAILED.into()))]),
        )
    };
    let record = {
        let (data_dir, user, id) = (data_dir.clone(), user.clone(), project_id.clone());
        let switch = app.config.rust_projects;
        tokio::task::spawn_blocking(move || {
            task_routes::project_record(&data_dir, &user, switch, &id)
        })
        .await
    };
    let record = match record {
        Ok(Ok(Some(r))) => r,
        Ok(Ok(None)) => {
            return Some(cowork_answer(
                StatusCode::NOT_FOUND,
                JValue::obj([("error", JValue::Str("project not found".into()))]),
            ))
        }
        Ok(Err(())) | Err(_) => return Some(failed()),
    };
    let Some(dir) = server_projects::store::user_dir(&data_dir, &user)
        .ok()
        .and_then(|d| d.to_str().map(str::to_string))
    else {
        return Some(failed());
    };
    let start_body = cowork_body(&body);
    Some(
        match start(
            app,
            service(app),
            dir,
            user,
            project_id,
            record,
            start_body,
            person,
        )
        .await
        {
            Some((Ok(task), native)) => crate::code_facts::mark(
                answer(
                    StatusCode::ACCEPTED,
                    &JValue::obj([("mode", JValue::Str("cowork".into())), ("task", task)]),
                ),
                native,
            ),
            Some((Err(e), _)) => cowork_refused(&e),
            None => failed(),
        },
    )
}

/// index.cjs's `{ repository: body.repository, prompt: body.message }`: both as sent (absent stays
/// absent), every other field of the chat body dropped.
pub fn cowork_body(body: &JValue) -> JValue {
    let mut out = vec![
        ("repository", body.get("repository").clone()),
        ("prompt", body.get("message").clone()),
    ];
    // #3867: the requester's send time and zone go on to the task (the harness checks them); absent stays absent.
    for key in ["clientSentAt", "clientTimeZone"] {
        if !matches!(body.get(key), JValue::Undefined) {
            out.push((key, body.get(key).clone()));
        }
    }
    JValue::obj(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const T: &str = "0123abcd-0123-4abc-8def-0123456789ab";

    /// #3867: the task body keeps the chat body's repository and message as before, and carries the requester's
    /// send time and zone only when the chat body had them.
    #[test]
    fn the_task_body_carries_the_requesters_time_fields_only_when_sent() {
        let chat = js_json::parse(r#"{"repository":"r","message":"m","mode":"x","clientSentAt":1797240063000,"clientTimeZone":"Australia/Sydney","other":1}"#).unwrap();
        assert_eq!(
            js_json::stringify(&cowork_body(&chat)).unwrap(),
            r#"{"repository":"r","prompt":"m","clientSentAt":1797240063000,"clientTimeZone":"Australia/Sydney"}"#
        );
        let plain = js_json::parse(r#"{"repository":"r","message":"m"}"#).unwrap();
        assert_eq!(
            js_json::stringify(&cowork_body(&plain)).unwrap(),
            r#"{"repository":"r","prompt":"m"}"#
        );
    }

    /// #838: the Debug of the Code settings never prints credentials in the sandbox or verifier address
    /// (the class of noevia#2796).
    #[test]
    fn debug_strips_the_userinfo_of_the_endpoints() {
        let env = std::collections::HashMap::from([
            (
                "CODE_HARNESS_ENDPOINT",
                "http://qa-user:qa-secret@sandbox.test:7070/acp",
            ),
            (
                "CODE_VERIFY_ENDPOINT",
                "https://qa-verifier:qa-verify-secret@verify.test/v1",
            ),
        ]);
        let settings = Settings::from_lookup(&|k: &str| env.get(k).map(|v| (*v).to_owned()));
        let shown = format!("{settings:?}");
        for secret in ["qa-user", "qa-secret", "qa-verifier", "qa-verify-secret"] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        assert!(shown.contains("sandbox.test:7070/acp"), "{shown}");
        assert!(shown.contains("verify.test/v1"), "{shown}");
        // The settings themselves keep the address as given: only Debug strips it.
        assert_eq!(
            settings.endpoint.as_deref(),
            Some("http://qa-user:qa-secret@sandbox.test:7070/acp")
        );
        // A socket path or an address with no userinfo prints as it is.
        let plain = Settings {
            endpoint: Some("/run/qa-sandbox.sock".to_owned()),
            verify_endpoint: Some("http://verify.test/v1".to_owned()),
            ..Settings::default()
        };
        let shown = format!("{plain:?}");
        assert!(shown.contains("/run/qa-sandbox.sock") && shown.contains("http://verify.test/v1"));
    }

    #[test]
    fn the_actions_are_cores_pattern_less_the_reads() {
        let p = |m: &str, path: &str| parse(m, path);
        assert_eq!(
            p("POST", "/api/projects/qa/code"),
            Some(Action::Start("qa".into()))
        );
        assert_eq!(
            p("POST", "/api/projects/qa/code/approve"),
            Some(Action::Start("qa".into())),
            "core's pattern: no task id is a start"
        );
        assert_eq!(
            p("POST", &format!("/api/projects/qa/code/{T}/approve")),
            Some(Action::Decide("qa".into(), T.into()))
        );
        assert_eq!(
            p("POST", &format!("/api/projects/qa/code/{T}/cancel")),
            Some(Action::Cancel("qa".into(), T.into()))
        );
        for (m, path) in [
            ("PUT", "/api/projects/qa/code".to_string()),
            ("POST", format!("/api/projects/qa/code/{T}")),
            ("GET", format!("/api/projects/qa/code/{T}/approve")),
            ("DELETE", format!("/api/projects/qa/code/{T}/cancel")),
            ("GET", "/api/projects/qa/code/cancel".to_string()),
        ] {
            assert_eq!(
                p(m, &path),
                Some(Action::NotAllowed("qa".into())),
                "{m} {path}"
            );
        }
        for (m, path) in [
            ("GET", "/api/projects/qa/code".to_string()),
            ("GET", format!("/api/projects/qa/code/{T}")),
            ("POST", "/api/projects//code".to_string()),
            ("POST", "/api/projects/qa/codes".to_string()),
            ("POST", format!("/api/projects/qa/code/{T}/merge")),
            (
                "POST",
                "/api/projects/qa/code/0123ABCD-0123-4abc-8def-0123456789ab/cancel".to_string(),
            ),
            ("POST", format!("/api/projects/qa/code/{T}x")),
            ("POST", "/api/projects/qa/browser".to_string()),
            ("POST", "/api/projects/a/b/code".to_string()),
        ] {
            assert_eq!(p(m, &path), None, "{m} {path}");
        }
    }

    #[test]
    fn the_role_fact_is_the_role_engines_endpoint_or_nothing() {
        let facts =
            |role: &str| wtf16::parse(&format!(r#"{{"engine":null,"role":{role}}}"#)).unwrap();
        for missing in ["null", "7", r#""qa""#, "[]"] {
            assert!(role_endpoint(&facts(missing)).is_none(), "{missing}");
        }
        assert!(role_endpoint(&wtf16::parse(r#"{"engine":null}"#).unwrap()).is_none());
        let e = role_endpoint(&facts(
            r#"{"baseUrl":"http://qa-provider.invalid:8080/v1","apiKey":"qa-key","model":"qa-model","external":false,"jsonSchema":true}"#,
        ))
        .unwrap();
        assert_eq!(
            e.base_url.as_deref(),
            Some("http://qa-provider.invalid:8080/v1")
        );
        assert_eq!(
            (e.api_key.as_deref(), e.model.as_deref()),
            (Some("qa-key"), Some("qa-model"))
        );
        assert!(!e.external && e.machine.is_none());
        assert!(role_engine::supports_json_schema(&e.provider));
        let bare = role_endpoint(&facts(
            r#"{"baseUrl":"","apiKey":null,"external":"yes","jsonSchema":1}"#,
        ))
        .unwrap();
        assert_eq!(
            (bare.base_url, bare.api_key, bare.model),
            (None, None, None)
        );
        assert!(!bare.external && !role_engine::supports_json_schema(&bare.provider));
        let external = role_endpoint(&facts(r#"{"external":true}"#)).unwrap();
        assert!(external.external);
    }

    /// sbstndalton/noevia#2631: the role fact holds the key back when the default provider counts as
    /// external (and on its fault path), but the Planner's leak guard still needs it: it gets the
    /// default provider's own key, as Node's Planner gives it, whatever the role fact says.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_leak_guard_keeps_the_providers_key_when_the_provider_counts_as_external() {
        let (_dir, app) = front(&[("INFERENCE_API_KEY", "qa-provider-key")], &[]);
        let setup = FrontPipeline {
            app: Arc::downgrade(&app),
            rt: tokio::runtime::Handle::current(),
            verify: Arc::new(code_verify::Adapter::new(None)),
        };
        let resolved = |role: &str| Resolved {
            facts: Some(wtf16::parse(&format!(r#"{{"engine":null,"role":{role}}}"#)).unwrap()),
            ..Resolved::default()
        };
        let external = resolved(
            r#"{"baseUrl":"https://qa-provider.invalid/v1","apiKey":null,"model":"qa","external":true,"jsonSchema":false}"#,
        );
        let (_, key) = setup.roles(&external).unwrap();
        assert_eq!(key.as_deref(), Some("qa-provider-key"));
        let local = resolved(
            r#"{"baseUrl":"http://qa-provider.invalid:8080/v1","apiKey":"qa-provider-key","model":"qa","external":false,"jsonSchema":false}"#,
        );
        let (_, key) = setup.roles(&local).unwrap();
        assert_eq!(key.as_deref(), Some("qa-provider-key"));
        // No key configured: none to guard.
        let (_dir, bare) = front(&[], &[]);
        let setup = FrontPipeline {
            app: Arc::downgrade(&bare),
            ..setup
        };
        let (_, key) = setup.roles(&external).unwrap();
        assert_eq!(key, None);
    }

    /// noevia#3599 (R3): under NOEVIA_RUST_CODE_RELAY_LOCAL=1, `facts.role.apiKey` and
    /// `facts.engine.apiKey` never retain any engine key, and `FrontRoles` only attaches its
    /// server-side local router key to exact `GET /models` and `POST /v1/chat/completions` routes.
    #[test]
    fn local_relay_scrubs_engine_keys_from_facts_and_scopes_server_side_role_auth() {
        let env = |pairs: &[(&str, &str)]| {
            let owned: Vec<(String, String)> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            move |k: &str| owned.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
        };
        let settings = crate::code_facts::Settings::from_lookup(&env(&[
            ("INFERENCE_BASE_URL", "http://127.0.0.1:8080/v1/"),
            ("INFERENCE_API_KEY", "qa-router-secret"),
            ("LEMONADE_API_KEY", "qa-lemonade-secret"),
            ("MODEL_MANAGER_API_KEY", "qa-manager-secret"),
        ]));

        for role_key in [
            "qa-router-secret",
            "qa-lemonade-secret",
            "qa-manager-secret",
        ] {
            let mut facts = wtf16::parse(&format!(
                r#"{{"engine":{{"baseUrl":"http://127.0.0.1:8080/v1","apiKey":"qa-router-secret","model":"qa"}},"role":{{"baseUrl":"http://127.0.0.1:8080/v1","apiKey":"{role_key}","model":"qa","external":false,"jsonSchema":false}}}}"#
            ))
            .unwrap();
            scrub_local_facts_keys(&mut facts, &settings);
            assert_eq!(facts.get("engine").get("apiKey"), &JValue::Null);
            assert_eq!(facts.get("role").get("apiKey"), &JValue::Null);
            assert_eq!(role_endpoint(&facts).unwrap().api_key, None);
        }

        // Non-engine role key is left alone.
        let mut non_engine = wtf16::parse(
            r#"{"engine":{"apiKey":"qa-router-secret"},"role":{"apiKey":"qa-other-role-key"}}"#,
        )
        .unwrap();
        scrub_local_facts_keys(&mut non_engine, &settings);
        assert_eq!(non_engine.get("engine").get("apiKey"), &JValue::Null);
        assert_eq!(
            non_engine.get("role").get("apiKey").as_str(),
            Some("qa-other-role-key")
        );

        // N1: placeholder "local" key and external providers never produce local_role_auth.
        let placeholder = crate::code_facts::Settings::from_lookup(&env(&[
            ("INFERENCE_BASE_URL", "http://127.0.0.1:8080/v1"),
            ("INFERENCE_API_KEY", "local"),
        ]));
        assert!(placeholder.local_role_auth().is_none());
        let external = crate::code_facts::Settings::from_lookup(&env(&[
            ("INFERENCE_BASE_URL", "https://integrate.api.nvidia.com/v1"),
            ("INFERENCE_API_KEY", "qa-external-secret"),
        ]));
        assert!(external.local_role_auth().is_none());

        // B1 + N3: strict URL normalization rejects malformed/ambiguous URLs.
        assert_eq!(
            crate::code_facts::normalize_local_base("http://127.0.0.1:8080/v1/").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            crate::code_facts::normalize_local_base("http://127.0.0.1:80/v1").as_deref(),
            Some("http://127.0.0.1")
        );
        assert_eq!(
            crate::code_facts::normalize_local_base("https://127.0.0.1:443/v1").as_deref(),
            Some("https://127.0.0.1")
        );
        assert_eq!(
            crate::code_facts::normalize_local_base("http://[::1]:8080/v1").as_deref(),
            Some("http://[::1]:8080")
        );
        for bad in [
            "",
            "not-a-url",
            "ftp://127.0.0.1:8080",
            "file:///models",
            "http:///v1",
            "https://",
            "http://user:pass@127.0.0.1:8080/v1",
            "http://user@127.0.0.1:8080",
            "http://127.0.0.1:8080?x=1",
            "http://127.0.0.1:8080/v1?",
            "http://127.0.0.1:8080#frag",
            "http://127.0.0.1:8080/v1#",
            "http://127.0.0.1:8080/.",
            "http://127.0.0.1:8080/..",
            "http://127.0.0.1:8080/a/../v1",
            "http://127.0.0.1:8080/%2e%2e/v1",
            "http://127.0.0.1:8080/v1\\x",
        ] {
            assert_eq!(
                crate::code_facts::normalize_local_base(bad),
                None,
                "expected reject for {bad:?}"
            );
        }

        let auth = settings
            .local_role_auth()
            .map(|(b, k)| (b, LocalAuthKey(k)));
        assert_eq!(
            auth.as_ref().map(|(b, k)| (b.as_str(), k.expose())),
            Some(("http://127.0.0.1:8080", "qa-router-secret"))
        );
        // N2: Debug output is redacted and never prints the secret.
        let dbg = format!("{auth:?}");
        assert!(dbg.contains("<redacted>"), "{dbg}");
        assert!(!dbg.contains("qa-router-secret"), "{dbg}");

        assert!(local_auth_allows(
            &auth,
            "GET",
            "http://127.0.0.1:8080/models"
        ));
        assert!(local_auth_allows(
            &auth,
            "POST",
            "http://127.0.0.1:8080/v1/chat/completions"
        ));
        for (method, url) in [
            ("GET", "http://127.0.0.1:8080/props"),
            ("POST", "http://127.0.0.1:8080/models/unload"),
            ("POST", "http://127.0.0.1:8080/v1/chat/completions?x=1"),
            ("GET", "http://127.0.0.1:8080/models?"),
            ("GET", "http://127.0.0.1:8080/models?a=1"),
            ("GET", "http://127.0.0.1:8080#frag/models"),
            ("GET", "http://127.0.0.1:8080/models#frag"),
            ("GET", "http://user:pass@127.0.0.1:8080/models"),
            ("GET", "http://127.0.0.1:8080/v1/../models"),
            ("GET", "http://127.0.0.1:8080/./models"),
            ("GET", "http://127.0.0.1:8080/%2e%2e/models"),
            ("GET", "http://127.0.0.1:8080/models/"),
            ("GET", "http://127.0.0.1:8080//models"),
            ("GET", "http://127.0.0.1:8080\\models"),
            ("GET", "https://127.0.0.1:8080/models"),
            ("GET", "http://127.0.0.1:9090/models"),
            ("POST", "http://evil.invalid:8080/v1/chat/completions"),
            ("GET", "http://127.0.0.1:8080/v1/models"),
            ("POST", "http://127.0.0.1:8080/models"),
            ("GET", "http://127.0.0.1:8080/v1/chat/completions"),
            ("GET", "http:///models"),
        ] {
            assert!(!local_auth_allows(&auth, method, url), "{method} {url}");
        }
        assert!(!local_auth_allows(
            &None,
            "GET",
            "http://127.0.0.1:8080/models"
        ));
    }

    #[test]
    fn an_unreadable_code_flag_is_the_front_s_503_never_a_relay() {
        use crate::task_routes::Facts;
        assert_eq!(cowork_gate(Some(&Facts::Front)), CoworkGate::Front);
        assert_eq!(cowork_gate(None), CoworkGate::Unavailable);
        assert_eq!(cowork_gate(Some(&Facts::Off)), CoworkGate::Core);
        assert_eq!(cowork_gate(Some(&Facts::Member)), CoworkGate::Core);
    }

    #[test]
    fn the_settings_are_read_as_core_reads_them() {
        let env = |pairs: &[(&str, &str)]| {
            let owned: Vec<(String, String)> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            move |k: &str| owned.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
        };
        let off = Settings::from_lookup(&env(&[]));
        assert!(off.transport().is_none());
        let on = Settings::from_lookup(&env(&[
            ("CODE_HARNESS_ENDPOINT", "code-sandbox:7000"),
            ("CODE_HARNESS_COMMAND", "opencode"),
            ("CODE_HARNESS_ARGS", " acp  --qa "),
            ("CODE_VERIFY_ENDPOINT", "unix:/qa/verify.sock"),
        ]));
        assert_eq!(on.verify_endpoint.as_deref(), Some("unix:/qa/verify.sock"));
        assert!(off.verify_endpoint.is_none());
        assert_eq!(
            on.transport(),
            Some(code_acp::Transport::Socket("code-sandbox:7000".into())),
            "the sandbox wins"
        );
        let spawn = Settings::from_lookup(&env(&[
            ("CODE_HARNESS_COMMAND", "opencode"),
            ("CODE_HARNESS_ARGS", " acp  --qa "),
        ]));
        assert_eq!(
            spawn.transport(),
            Some(code_acp::Transport::Spawn {
                command: "opencode".into(),
                args: vec!["acp".into(), "--qa".into()],
            })
        );
    }

    /// The front as it boots: `env` as the process environment, `settings` in the settings table.
    fn front(env: &[(&str, &str)], settings: &[(&str, &str)]) -> (tempfile::TempDir, Arc<App>) {
        let dir = tempfile::tempdir().unwrap();
        let db =
            server_store::rusqlite::Connection::open(server_store::db_path(dir.path())).unwrap();
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))
        .unwrap();
        for (k, v) in settings {
            db.execute("INSERT INTO settings(key, value) VALUES(?1, ?2)", [k, v])
                .unwrap();
        }
        drop(db);
        let data = dir.path().to_string_lossy().into_owned();
        let config = crate::config::Config::from_lookup(|k| match k {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(data.clone()),
            _ => env
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_string()),
        })
        .unwrap();
        (dir, App::new(config))
    }

    /// What the front offers and reads for one deployment: (codePipeline, FrontPipeline::enabled,
    /// the Planner in the service's preparation list, the merge flag the pipeline reads).
    fn offered(env: &[(&str, &str)], settings: &[(&str, &str)]) -> (bool, bool, bool, bool) {
        use server_features::Feature;
        let (dir, app) = front(env, settings);
        let setup = FrontPipeline {
            app: Arc::downgrade(&app),
            rt: tokio::runtime::Handle::current(),
            verify: Arc::new(code_verify::Adapter::new(None)),
        };
        let tenant = dir.path().join("qa-user");
        std::fs::create_dir_all(&tenant).unwrap();
        let facts = service(&app).facts(tenant.to_str().unwrap()).unwrap();
        let list = facts.get("promptPreparation");
        assert!(
            matches!(list, JValue::Arr(l) if l.len() >= 3),
            "the preparation list"
        );
        let planner = matches!(list, JValue::Arr(l) if l
            .iter()
            .any(|p| p.get("id").as_str() == Some(PLANNER_PREPARATION_ID)));
        (
            feature(&app, Feature::CodePipeline),
            setup.enabled(),
            planner,
            pipeline_flag(&app, Flag::Merge),
        )
    }

    const PLANNER_PREPARATION_ID: &str = code_harness::service::PLANNER_PREPARATION.0;
    const SANDBOX: (&str, &str) = ("CODE_HARNESS_ENDPOINT", "code-sandbox:7000");
    const ALL_ON: [(&str, &str); 3] = [
        ("feature:codeHarness", "true"),
        ("feature:codePipeline", "true"),
        ("feature:codeMerge", "true"),
    ];

    #[tokio::test(flavor = "multi_thread")]
    async fn the_planner_is_offered_with_its_flags_on_in_the_sandbox() {
        assert_eq!(offered(&[SANDBOX], &ALL_ON), (true, true, true, true));
        // The env value wins over the setting, as features.cjs reads it.
        assert_eq!(
            offered(
                &[SANDBOX, ("NOEVIA_FEATURE_CODE_PIPELINE", "true")],
                &[("feature:codeHarness", "true")]
            ),
            (true, true, true, false)
        );
        // The other flags the pipeline reads have no runtime availability.
        let (_dir, app) = front(
            &[],
            &[
                ("feature:executorGuard", "true"),
                ("feature:constrainedPlanDecoding", "true"),
                ("feature:codeHarness", "true"),
            ],
        );
        assert!(pipeline_flag(&app, Flag::Guard));
        assert!(pipeline_flag(&app, Flag::Constrain));
        assert!(feature(&app, server_features::Feature::CodeHarness));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_planner_without_the_sandbox() {
        assert_eq!(offered(&[], &ALL_ON), (false, false, false, false));
        // codeSandboxReason trims: a blank endpoint is no sandbox.
        assert_eq!(
            offered(&[("CODE_HARNESS_ENDPOINT", " \u{feff}\t")], &ALL_ON),
            (false, false, false, false)
        );
        // A command transport (spawn) is not the sandbox either.
        assert_eq!(
            offered(&[("CODE_HARNESS_COMMAND", "opencode")], &ALL_ON),
            (false, false, false, false)
        );
    }

    /// features.cjs `selected` (features.cjs:146-150): the env value, else the typed new row, else
    /// the legacy `feature:astraReview` row when the new one is missing or not typed, else off.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_review_flag_falls_back_to_its_legacy_row() {
        use server_features::Feature;
        const NEW: &str = "feature:plannerReview";
        const OLD: &str = "feature:astraReview";
        const ENV: &str = "NOEVIA_FEATURE_PLANNER_REVIEW";
        let review = |env: &[(&str, &str)], settings: &[(&str, &str)]| {
            let (_dir, app) = front(env, settings);
            feature(&app, Feature::PlannerReview)
        };
        assert!(!review(&[], &[]), "the default is off");
        assert!(review(&[], &[(OLD, "true")]), "only the legacy row");
        assert!(!review(&[], &[(OLD, "false")]));
        assert!(review(&[], &[(NEW, "true")]));
        assert!(
            !review(&[], &[(NEW, "false"), (OLD, "true")]),
            "the new row wins"
        );
        assert!(review(&[], &[(NEW, "true"), (OLD, "false")]));
        // An untyped new row is no value: the legacy row decides.
        assert!(review(&[], &[(NEW, "yes"), (OLD, "true")]));
        assert!(!review(&[], &[(NEW, "TRUE"), (OLD, "false")]));
        assert!(
            !review(&[], &[(NEW, "1"), (OLD, "on")]),
            "an untyped legacy row is no value either"
        );
        // The env value wins over both rows.
        assert!(!review(&[(ENV, "false")], &[(OLD, "true")]));
        assert!(review(&[(ENV, "on")], &[(NEW, "false"), (OLD, "false")]));
        // Only plannerReview has a legacy name: no other flag reads it.
        let (_dir, app) = front(&[], &[(OLD, "true"), ("feature:codeHarness", "true")]);
        assert!(feature(&app, Feature::CodeHarness));
        assert!(feature(&app, Feature::PlannerReview));
        assert!(!feature(&app, Feature::CodePipeline));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_planner_with_its_flags_off() {
        assert_eq!(offered(&[SANDBOX], &[]), (false, false, false, false));
        assert_eq!(
            offered(
                &[SANDBOX],
                &[
                    ("feature:codeHarness", "false"),
                    ("feature:codePipeline", "true")
                ]
            ),
            (true, false, false, false)
        );
        assert_eq!(
            offered(
                &[SANDBOX, ("NOEVIA_FEATURE_CODE_PIPELINE", "false")],
                &ALL_ON
            ),
            (false, false, false, true)
        );
    }
}
