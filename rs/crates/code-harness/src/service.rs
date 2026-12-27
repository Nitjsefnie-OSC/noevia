//! core code-service.cjs (`createCodeService`) in Rust: Code mode as a project feature. Start a
//! task in a repository the operator registered, answer its approval cards, cancel it, and say
//! what the panel needs (`facts`). One store per tenant directory, opened (and recovered) once.
//!
//! Questions wait for the person as long as it takes, and an unanswered one is never a yes:
//! - "Accept the finished change?" of a direct task waits in the task's journal
//!   (`approval.requested` with `parked`). Nothing lives for it, no lease is held, and it does not
//!   count as the project's running task. The answer writes the task's end, also after a restart.
//! - A question in the middle of a direct task's run waits in memory for four fifths of
//!   [`APPROVAL_TIMEOUT`], because an agent program stands behind it (a place and memory in the
//!   sandbox, whose own bridge gives up after five minutes). Then the task is put to sleep: the
//!   program ends, the work is saved on the task's branch, and the question waits in the journal like
//!   the other. The answer starts a new turn in the same workspace ([`Service::decide_with`]); a yes
//!   allows that one action once, if the agent asks for exactly it again. (Without a harness user the
//!   workspace is a git worktree, whose release saves only commits: there the question is refused as
//!   `timeout` as before.)
//! - The Planner preparation's own cards wait in memory without a limit and without the inference
//!   lease. Its driver lives in memory, so a restart ends the task, and a question of its agent is
//!   refused after [`APPROVAL_TIMEOUT`].
//!
//! The Planner preparation ([`PLANNER_PREPARATION`]) is offered, as in Node, only when the host
//! gave a pipeline ([`Options::pipeline`]) whose `enabled()` says so (features.codeHarness and
//! features.codePipeline) and Code mode runs in the sandbox; otherwise the list is exactly the
//! three entries and `planner` is an unknown preparation. A Planner start runs crate
//! code-pipeline's driver over [`crate::pipeline_host`]'s adapters, its cancel reaches the
//! pipeline's signal (or, while its workspace is still being claimed and the run has no
//! controller yet, writes `job.cancelled` at once as jobs.cjs `cancel` does, and the run never
//! starts), and its cards are this service's. The run's watcher is started before the pipeline,
//! so a start that cannot have one is refused before anything begins; a host trait that panics
//! inside the start fails the job it created (`Code pipeline could not start.`). When the host cannot build the pipeline
//! for a start ([`Setup::create`] answers `None`, or the lifecycle authority was already claimed
//! for the tenant's directory) the start is refused with Node's [`NOT_SET_UP`] (409).
//!
//! The Planner review of a direct task (`features.plannerReview`, [`crate::review_gate`]) is decided
//! once per direct start from the host's [`Setup::review_enabled`] (a panic is off; no pipeline
//! host is off) with its [`Setup::reviewer`]; its `review_change` card is this service's, answered
//! through the same decide route and refused as `aborted` on a cancel.

use crate::executor::{
    coded, Approvals, Deps, Egress, Engine, Executor, Fail, Jobs, Lease, Resume, StartRequest,
    PARKED_ASLEEP,
};
use crate::pipeline_host::{to_x, Live, Phase, PipeHarness, PipeJobs, PipeWorkspaces, StartState};
pub use crate::pipeline_host::{Parts, Setup, NOT_SET_UP, PLANNER_PREPARATION};
use crate::review_gate::{answered, failed, PARKED_REVIEW};
use crate::session::Ended;
use code_acp::Transport;
use code_pipeline::driver::{self, Pipeline, Signal};
use code_workspace::git::js_trim;
use code_workspace::{Ids, Options as WsOptions, Workspaces};
use js_json::{js_len, to_js_string, wtf16, JValue};
use server_projects::task_journals::{code_view, Job, Parked};
use server_projects::task_store::LifecycleAuthority;
use server_projects::task_store::{NewJob, Options as StoreOptions, Refusal, Store};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// `APPROVAL_TIMEOUT_MS`: how long a question may hold an agent program. A task that can sleep does so
/// after four fifths of it, before the sandbox's bridge refuses for itself at the same five minutes.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_millis(5 * 60 * 1000);
/// `EXPIRED_MEMORY_MS`: how long a timed-out card is remembered, to tell a late answer why.
const EXPIRED_MEMORY_MS: f64 = 60_000.0;
/// How long an answer waits for a task that is just being put to sleep.
const DOZE: Duration = Duration::from_secs(30);
const RETAIN_MS: f64 = 14.0 * 86_400_000.0;
const MAX_JOBS: usize = 50;
/// The most files one `changes` answer holds, the most of one file's patch, and the most in all.
pub const CHANGES_FILES: usize = 200;
pub const CHANGES_FILE_BYTES: usize = 128 * 1024;
pub const CHANGES_BYTES: usize = 1024 * 1024;
/// code-pipeline.cjs's failure for a run that could not start.
const COULD_NOT_START: &str = "Code pipeline could not start.";

/// `GRANTABLE`: what a task may be granted at all (code-actions.cjs `ACTIONS`).
pub const GRANTABLE: [&str; 7] = [
    "read_repository",
    "edit_file",
    "execute_command",
    "install_dependency",
    "network",
    "delete",
    "git_push",
];
/// `DEFAULT_CAPABILITIES`.
pub const DEFAULT_CAPABILITIES: [&str; 3] = ["read_repository", "edit_file", "execute_command"];
const OFFLINE: [&str; 2] = ["network", "install_dependency"];

/// `PROMPT_PREPARATION`: `(id, label, available, reason)`.
pub const PROMPT_PREPARATION: [(&str, &str, bool, &str); 3] = [
    ("direct", "Direct", true, "Your request goes to the model as you wrote it."),
    ("local", "Local architect", false, "Not offered yet: as an architect the 4B returned 0 of 18 usable execution prompts (list fields came back as strings). Direct stays the default until that changes."),
    ("frontier", "Frontier architect", false, "Not built: it needs a provider, official authentication and the outbound allowlist enforced in code (spec §2)."),
];

/// A repository the operator registered (`CODE_REPOS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub id: String,
    pub path: String,
}

/// `parseRepos`: `name|/path,other|/path2`; an entry whose path is not absolute, does not resolve,
/// or has no `.git` is dropped, and a repeated name keeps its first path.
pub fn parse_repos(raw: &str) -> Vec<Repo> {
    let mut out: Vec<Repo> = Vec::new();
    for entry in raw.split(',').map(js_trim).filter(|e| !e.is_empty()) {
        let mut parts = entry.split('|');
        let name = js_trim(parts.next().unwrap_or(""));
        let location = js_trim(parts.next().unwrap_or(""));
        if name.is_empty() || location.is_empty() || !location.starts_with('/') {
            continue;
        }
        let Ok(resolved) = std::fs::canonicalize(location) else {
            continue;
        };
        let Some(resolved) = resolved.to_str().map(str::to_string) else {
            continue;
        };
        if !Path::new(&resolved).join(".git").exists() {
            continue;
        }
        if !out.iter().any(|r| r.id == name) {
            out.push(Repo {
                id: name.to_string(),
                path: resolved,
            });
        }
    }
    out
}

/// `parseUser`: `CODE_HARNESS_USER=1000:1000`, up to seven digits each.
pub fn parse_user(raw: Option<&str>) -> Option<Ids> {
    let raw = js_trim(raw.unwrap_or(""));
    let (uid, gid) = raw.split_once(':')?;
    let digits = |s: &str| (1..=7).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(uid) || !digits(gid) {
        return None;
    }
    Some(Ids {
        uid: uid.parse().ok()?,
        gid: gid.parse().ok()?,
    })
}

/// One coding harness this deployment runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Harness {
    pub id: String,
    pub label: String,
    pub version: Option<String>,
}

/// `defaultHarnesses`: `CODE_HARNESS_NAME` (default `opencode`) and `CODE_HARNESS_VERSION`.
pub fn default_harnesses(name: Option<&str>, version: Option<&str>) -> Vec<Harness> {
    let named = js_trim(name.filter(|n| !n.is_empty()).unwrap_or("opencode"));
    let id = if named.is_empty() { "opencode" } else { named };
    let label = match id {
        "opencode" => "OpenCode",
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "pi" => "pi",
        "qwen-code" => "Qwen Code",
        "deepseek" => "DeepSeek Harness",
        other => other,
    };
    vec![Harness {
        id: id.to_string(),
        label: label.to_string(),
        version: version.filter(|v| !v.is_empty()).map(str::to_string),
    }]
}

/// The model manager's maintenance gate (`{ enter(), paused() }`).
pub trait Inference: Send + Sync {
    fn enter(&self) -> Result<Lease, Fail>;
    fn paused(&self) -> bool;
}

/// `createCodeService`'s dependencies.
pub struct Options {
    /// #3867: state the turn times in front of each step's prompt, with this zone for a requester who named none (the recorded Node replays compare the prompt byte for byte: `None` there).
    pub turn_times: Option<String>,
    pub repos: Vec<Repo>,
    pub harnesses: Vec<Harness>,
    /// `sandboxKind === 'sandbox'` (CODE_HARNESS_ENDPOINT set).
    pub sandboxed: bool,
    pub transport: Option<Transport>,
    pub tree_root: Option<String>,
    pub harness_user: Option<Ids>,
    pub egress: Option<Arc<dyn Egress>>,
    pub engine: Arc<dyn Fn() -> Engine + Send + Sync>,
    pub inference: Option<Arc<dyn Inference>>,
    /// features.executorGuard.
    pub guard: Arc<dyn Fn() -> bool + Send + Sync>,
    pub log: Arc<dyn Fn(JValue) + Send + Sync>,
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub timeout: Duration,
    pub base_path: Option<String>,
    pub base_lang: Option<String>,
    /// The job and approval ids (`crypto.randomUUID`).
    pub new_id: Arc<dyn Fn() -> String + Send + Sync>,
    /// This process, for the workspaces' recovery.
    pub epoch: String,
    /// core index.cjs's `pipeline` (`{ enabled(), create(...) }`); `None`: no Planner.
    pub pipeline: Option<Arc<dyn Setup>>,
}

/// The project a request is for: its id and its record (for `sharedContext`).
pub struct Project<'a> {
    pub id: &'a str,
    pub record: &'a JValue,
}

/// What the host resolved for one start: the engine and the gate (else the service's own), and the
/// project's shared context for Code.
#[derive(Default)]
pub struct Resolved {
    pub engine: Option<Engine>,
    /// Optional per-turn engine opener (Code engine relay, noevia#3258): opens a lease when an
    /// executor turn actually starts and revokes it as soon as the turn ends.
    pub turn_opener: Option<crate::executor::TurnOpener>,
    /// The signed-in person's Always / Ask / Never profile (#4089), read when a task asks to act.
    pub policy: Option<crate::executor::PolicyLookup>,
    /// Asks for this start's network grant as the person who started it ([`Options::egress`] otherwise).
    pub grants: Option<Arc<dyn Egress>>,
    pub inference: Option<Arc<dyn Inference>>,
    pub context: String,
    /// Whatever else the host learned for this start (the front: core's engine facts), for its
    /// [`Setup::create`].
    pub facts: Option<JValue>,
}

struct Slot {
    decision: Mutex<Option<String>>,
    settled: Condvar,
}

struct Waiting {
    id: String,
    task_id: String,
    request: JValue,
    slot: Arc<Slot>,
    /// Its program is being stopped: the card stays, and an answer waits for the journal's row.
    dozing: bool,
}

/// How long a card waits here.
#[derive(Clone, Copy)]
enum Limit {
    /// Until it is answered or the task is stopped: no program stands behind it.
    None,
    /// Refused as `timeout` then.
    Refuse(Duration),
    /// Put to sleep then.
    Sleep(Duration),
}

/// `pending` and `expired`.
struct Registry {
    pending: Mutex<Vec<Waiting>>,
    expired: Mutex<HashMap<String, f64>>,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    new_id: Arc<dyn Fn() -> String + Send + Sync>,
    timeout: Duration,
}

impl Registry {
    fn holds(&self, id: &str, task_id: &str) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|w| w.id == id && w.task_id == task_id)
    }

    fn dozes(&self, id: &str) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|w| w.id == id && w.dozing)
    }

    /// `finish(decision)` of one card: the first answer settles it, later ones change nothing
    /// (false).
    fn finish(&self, id: &str, decision: &str) -> bool {
        let taken = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            // One whose program is being stopped stays: only the end of the run takes it.
            pending
                .iter()
                .position(|w| w.id == id && !w.dozing)
                .map(|i| pending.remove(i))
        };
        let Some(waiting) = taken else {
            return false;
        };
        if decision == "timeout" {
            let now = (self.now)();
            let mut expired = self.expired.lock().unwrap_or_else(PoisonError::into_inner);
            expired.insert(id.to_string(), now + EXPIRED_MEMORY_MS);
            if expired.len() > 200 {
                expired.retain(|_, until| *until > now);
            }
        }
        let mut slot = waiting
            .slot
            .decision
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let settled = slot.is_none();
        if settled {
            *slot = Some(decision.to_string());
        }
        waiting.slot.settled.notify_all();
        settled
    }

    /// Whether the card is still unanswered when its program is to be stopped; then it dozes.
    fn doze(&self, id: &str) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let card = pending.iter_mut().find(|w| w.id == id);
        card.map(|w| w.dozing = true).is_some()
    }

    /// Waits (at most [`DOZE`]) while the card's task is being put to sleep. False: it still is.
    fn settled(&self, id: &str) -> bool {
        let deadline = Instant::now() + DOZE;
        loop {
            if !self.dozes(id) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn abort_task(&self, task_id: &str) {
        let ids: Vec<String> = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|w| w.task_id == task_id)
            .map(|w| w.id.clone())
            .collect();
        for id in ids {
            let _ = self.finish(&id, "aborted");
        }
        self.forget(task_id);
    }

    /// None of the task's cards waits here any longer, a dozing one neither.
    fn forget(&self, task_id: &str) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|w| w.task_id != task_id);
    }
}

/// `askApproval`: a card with a random id, refused as `aborted` once the task ends.
struct Asker(Arc<Registry>);

impl Approvals for Asker {
    fn ask(&self, request: &JValue, ended: &Arc<Ended>) -> String {
        let limit = Limit::Refuse(self.0.timeout);
        self.wait(request, limit, &|abort| ended.on_end(abort), &|| {
            ended.is_ended()
        })
        .unwrap_or_else(|_| "timeout".into())
    }
    fn ask_or_sleep(&self, request: &JValue, ended: &Arc<Ended>) -> Result<String, String> {
        let limit = Limit::Sleep(self.0.timeout.saturating_mul(4) / 5);
        self.wait(request, limit, &|abort| ended.on_end(abort), &|| {
            ended.is_ended()
        })
    }
    fn park(&self) -> Option<String> {
        Some((self.0.new_id)())
    }
    fn done(&self, task_id: &str) {
        self.0.forget(task_id);
    }
}

/// The pipeline's cards: refused as `aborted` once the task's signal fires.
impl driver::Approvals for Asker {
    fn ask(&self, request: &JValue, signal: &Signal) -> Result<JValue, driver::Fail> {
        let hook = std::sync::Mutex::new(None);
        let answer = self.wait(
            request,
            Limit::None,
            &|abort| {
                *hook.lock().unwrap_or_else(PoisonError::into_inner) = signal.on_abort(abort);
            },
            &|| signal.is_aborted(),
        );
        if let Some(id) = hook.into_inner().unwrap_or_else(PoisonError::into_inner) {
            signal.off(id);
        }
        Ok(JValue::Str(answer.unwrap_or_else(|_| "timeout".into())))
    }
}

/// The Planner preparation's own cards: no engine work is done while one waits, so the start's
/// inference lease is given back (a tune need not wait for a person) and taken again after the
/// answer.
struct PipeCards {
    asker: Asker,
    jobs: Arc<PipeJobs>,
}

impl driver::Approvals for PipeCards {
    fn ask(&self, request: &JValue, signal: &Signal) -> Result<JValue, driver::Fail> {
        self.jobs.leave();
        let answer = driver::Approvals::ask(&self.asker, request, signal)?;
        // Only an approved plan is followed by work on the engine.
        if request.get("kind").as_str() == Some("plan")
            && matches!(answer.as_str(), Some("approve" | "approve_all"))
        {
            self.jobs.enter_again(signal)?;
        }
        Ok(answer)
    }
}

type Abort = Box<dyn Fn() + Send + Sync>;

impl Asker {
    /// One card: `on_end` is given the hook that refuses it as `aborted`.
    /// `Err(card id)`: the task is to be put to sleep.
    fn wait(
        &self,
        request: &JValue,
        limit: Limit,
        on_end: &dyn Fn(Abort),
        ended: &dyn Fn() -> bool,
    ) -> Result<String, String> {
        let registry = &self.0;
        let id = (registry.new_id)();
        let slot = Arc::new(Slot {
            decision: Mutex::new(None),
            settled: Condvar::new(),
        });
        registry
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Waiting {
                id: id.clone(),
                task_id: request.get("taskId").as_str().unwrap_or("").to_string(),
                request: request.clone(),
                slot: slot.clone(),
                dozing: false,
            });
        {
            let registry = registry.clone();
            let id = id.clone();
            on_end(Box::new(move || {
                let _ = registry.finish(&id, "aborted");
            }));
        }
        if ended() {
            let _ = registry.finish(&id, "aborted");
        }
        let deadline = match limit {
            Limit::None => None,
            Limit::Refuse(after) | Limit::Sleep(after) => Some(Instant::now() + after),
        };
        let mut decision = slot.decision.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(d) = decision.as_ref() {
                return Ok(d.clone());
            }
            let Some(deadline) = deadline else {
                decision = slot
                    .settled
                    .wait(decision)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(decision);
                if matches!(limit, Limit::Sleep(_)) {
                    if registry.doze(&id) {
                        return Err(id);
                    }
                    // An answer (or the task's end) took the card first: it is written at once.
                    decision = slot.decision.lock().unwrap_or_else(PoisonError::into_inner);
                    while decision.is_none() {
                        decision = slot
                            .settled
                            .wait(decision)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                    continue;
                }
                let _ = registry.finish(&id, "timeout");
                return Ok(slot
                    .decision
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
                    .unwrap_or_else(|| "timeout".into()));
            }
            decision = slot
                .settled
                .wait_timeout(decision, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// jobs.cjs over server-projects' task store.
pub struct StoreJobs(pub Arc<Store>);

fn refused(r: Refusal) -> Fail {
    Fail::new(r.status, r.message)
}

impl Jobs for StoreJobs {
    fn create(&self, project_id: Option<&str>, capabilities: &[String]) -> Result<String, Fail> {
        self.0
            .create(NewJob {
                kind: "code",
                project_id,
                parent_id: None,
                capabilities,
            })
            .map_err(refused)
    }
    fn append(&self, id: &str, kind: &str, data: JValue) -> Result<(), Fail> {
        self.0.append(id, kind, data).map(|_| ()).map_err(refused)
    }
    fn status(&self, id: &str) -> Option<String> {
        self.0
            .get(id)
            .ok()
            .flatten()
            .and_then(|j| j.status.as_str().map(str::to_string))
    }
    fn get(&self, id: &str) -> Option<JValue> {
        self.0
            .get(id)
            .ok()
            .flatten()
            .map(|j| crate::pipeline_host::job_value(&j))
    }
}

/// The `approval.decided` row of a parked question. A sleeping one names its card, because a question
/// asked beside it may still write its own refusal.
fn decided_row(parked: &Parked, answer: &str) -> JValue {
    let mut row = vec![
        ("decision".to_string(), s(answer)),
        ("action".to_string(), parked.card().get("action").clone()),
    ];
    if parked.kind() == PARKED_ASLEEP {
        row.push(("id".into(), s(parked.id())));
    }
    JValue::Obj(row)
}

/// Ends the task of a parked question: the answer (unless it is on file already), then what the task
/// comes to with it. `aborted` is a stop.
fn close(store: &Store, task_id: &str, parked: &Parked, answer: &str) -> Result<(), Fail> {
    if parked.decision.is_none() {
        store
            .append(task_id, "approval.decided", decided_row(parked, answer))
            .map_err(refused)?;
    }
    let review = parked.kind() == PARKED_REVIEW;
    let failed = failed(parked.note()).filter(|_| review);
    let kind = match failed {
        _ if answer == "aborted" => "job.cancelled",
        // His yes accepts what the run saved; it does not make a failed run a finished one.
        Some(_) => "job.failed",
        None => "job.completed",
    };
    let mut data = Vec::new();
    if let Some(error) = failed.filter(|_| kind == "job.failed") {
        data.push(("error".to_string(), s(error)));
        if let cause @ JValue::Str(_) = parked.note().get("cause") {
            data.push(("cause".to_string(), cause.clone()));
        }
    }
    if review {
        data.push(("result".to_string(), answered(parked.note(), answer)));
    }
    let data = JValue::Obj(data);
    store.append(task_id, kind, data).map_err(refused)?;
    Ok(())
}

/// What the agent is told when its task goes on. Its own words are quoted back to it, cut.
fn resume_note(card: &JValue, yes: bool) -> String {
    let what = match card.get("command").as_str().filter(|c| !c.is_empty()) {
        Some(command) => command,
        None => card.get("title").as_str().unwrap_or(""),
    };
    let what = wtf16::slice(what, 2000);
    let said = if yes {
        "The person allowed it. If it is still needed, ask for exactly the same action again and it will run; then go on with the task."
    } else {
        "The person declined it. Do not do it; go on without it, or finish and say what is missing."
    };
    format!("You already worked on this task. It was put aside while a question waited for the person, and what you did so far is in this folder. Files that git ignores, such as installed packages and build output, are gone. You had asked to do this:\n{what}\n\n{said}")
}

struct Tenant {
    store: Arc<Store>,
    executor: Arc<Executor>,
    workspaces: Arc<Workspaces>,
    /// The lifecycle authority, claimed once when the store opens (with a pipeline only).
    authority: Option<Arc<LifecycleAuthority>>,
    /// The pipeline's live tasks.
    pipelines: Live,
    /// One start at a time, from the one-task check to the job (Node's are one synchronous step).
    starting: Mutex<()>,
}

/// One Code service per process.
/// Authenticated client interface to the sealed `code-worktree-helper` sidecar (#4317).
/// Used when `WEB_HARDENING_MODE=unprivileged` and Code mode is enabled so `web` runs as
/// `10001:10001` with zero Linux capabilities.
pub trait WorktreeHelper: Send + Sync {
    fn chown_worktree(&self, run_id: &str, target: &str) -> std::io::Result<()>;
    fn seal_git(&self, run_id: &str, scope: &str) -> std::io::Result<()>;
    fn cleanup_worktree(&self, run_id: &str, target: &str) -> std::io::Result<()>;
}

pub struct Service {
    options: Options,
    worktree_helper: Option<Arc<dyn WorktreeHelper>>,
    registry: Arc<Registry>,
    stores: Mutex<HashMap<String, Arc<Tenant>>>,
}

/// The start of `patch` that fits in `max` bytes, in whole lines, and whether something was left out.
fn cut_patch(patch: &str, max: usize) -> (&str, bool) {
    if patch.len() <= max {
        return (patch, false);
    }
    let mut end = max;
    while !patch.is_char_boundary(end) {
        end -= 1;
    }
    let head = patch.get(..end).unwrap_or("");
    let whole = head.rfind('\n').and_then(|at| head.get(..at));
    (whole.unwrap_or(""), true)
}

/// `Workspaces::change`'s answer within the limits. Every file stays named, also one whose patch no longer fits.
fn bounded_change(change: &JValue) -> JValue {
    let mut left = CHANGES_BYTES;
    let files = match change.get("files") {
        JValue::Arr(files) => files.as_slice(),
        _ => &[],
    };
    let files = files
        .iter()
        .map(|f| {
            let patch = f.get("patch").as_str().unwrap_or("");
            let (shown, cut) = cut_patch(patch, CHANGES_FILE_BYTES.min(left));
            left = left.saturating_sub(shown.len());
            JValue::obj([
                ("path", f.get("path").clone()),
                ("patch", s(shown)),
                ("truncated", JValue::Bool(cut)),
            ])
        })
        .collect();
    JValue::obj([
        ("available", JValue::Bool(true)),
        ("baseSha", change.get("baseSha").clone()),
        ("headSha", change.get("headSha").clone()),
        ("files", JValue::Arr(files)),
        ("truncated", change.get("truncated").clone()),
    ])
}

fn fail(status: u16, message: &str) -> Fail {
    Fail {
        status: Some(status),
        message: message.to_string(),
        public_message: Some(message.to_string()),
        result: JValue::Undefined,
    }
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn strings(list: &[&str]) -> JValue {
    JValue::Arr(list.iter().map(|x| s(x)).collect())
}

/// `String(x || '')`.
fn text_of(v: &JValue) -> String {
    if v.truthy() {
        to_js_string(v).unwrap_or_default()
    } else {
        String::new()
    }
}

/// `/^[a-z0-9.-]+\.[a-z]{2,}$/`.
fn domain_like(d: &str) -> bool {
    let class = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-';
    let Some(dot) = d.rfind('.') else {
        return false;
    };
    let (head, tld) = (&d[..dot], &d[dot + 1..]);
    !head.is_empty()
        && head.chars().all(class)
        && tld.len() >= 2
        && tld.chars().all(|c| c.is_ascii_lowercase())
}

/// shared-context.cjs `read(project).code`.
pub fn shares_code(project: &JValue) -> bool {
    project.get("sharedContext").is_object()
        && project.get("sharedContext").get("code").as_bool() == Some(true)
}

impl Service {
    pub fn new(options: Options) -> Arc<Service> {
        Service::new_with_worktree_helper(options, None)
    }

    /// Creates a `Service` optionally delegating privileged worktree operations to a sealed
    /// `code-worktree-helper` sidecar (`WEB_HARDENING_MODE=unprivileged`, #4317). When `None`,
    /// reduced-root in-process `chown_tree`/`seal_tree`/`remove_all` is used unchanged.
    pub fn new_with_worktree_helper(
        options: Options,
        worktree_helper: Option<Arc<dyn WorktreeHelper>>,
    ) -> Arc<Service> {
        let registry = Arc::new(Registry {
            pending: Mutex::new(Vec::new()),
            expired: Mutex::new(HashMap::new()),
            now: options.now.clone(),
            new_id: options.new_id.clone(),
            timeout: options.timeout,
        });
        Arc::new(Service {
            options,
            worktree_helper,
            registry,
            stores: Mutex::new(HashMap::new()),
        })
    }

    /// `storeFor`: the tenant's store, recovered from a previous process the first time.
    fn tenant(&self, dir: &str) -> Result<Arc<Tenant>, Fail> {
        let mut stores = self.stores.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(t) = stores.get(dir) {
            return Ok(t.clone());
        }
        let o = &self.options;
        let now = o.now.clone();
        let new_id = o.new_id.clone();
        let store = Arc::new(Store::with(
            Path::new(dir),
            StoreOptions {
                kinds: Some(vec!["code".into()]),
                durable: false,
                retain_ms: RETAIN_MS,
                max_jobs: MAX_JOBS,
            },
            Box::new(move || now()),
            Box::new(move || new_id()),
        ));
        for id in store.ids() {
            // Answered, and the process ended before it wrote the task's end: the answer counts.
            let Ok(Some(job)) = store.get(&id) else {
                continue;
            };
            let open = !server_projects::task_journals::terminal(&job.status);
            if let Some(parked) = job
                .parked
                .as_ref()
                .filter(|p| open && p.kind() == PARKED_REVIEW)
            {
                if let Some(answer) = &parked.decision {
                    let _ = close(&store, &id, parked, answer);
                }
            }
        }
        // A question in the journal needs no program: the restart changes nothing for it.
        store
            .recover(&|id| matches!(store.get(id), Ok(Some(job)) if job.rests()))
            .map_err(refused)?;
        let authority = o
            .pipeline
            .as_ref()
            .and_then(|_| store.claim_lifecycle_authority().ok().map(Arc::new));
        let now = o.now.clone();
        let ws_opts = WsOptions {
            dir: dir.to_string(),
            tree_root: o.tree_root.clone(),
            owner: o.harness_user,
            noevia: None,
            mode: None,
            epoch: o.epoch.clone(),
            change_max_buffer: None,
        };
        let workspaces = if let Some(helper) = self.worktree_helper.clone() {
            let trees_root = o
                .tree_root
                .clone()
                .unwrap_or_else(|| format!("{dir}/code-workspaces"));
            let home_root = format!("{trees_root}/.harness-home");
            let helper_chown = helper.clone();
            let tr_chown = trees_root.clone();
            let hr_chown = home_root.clone();
            let helper_seal = helper.clone();
            let tr_seal = trees_root.clone();
            let helper_clean = helper;
            let tr_clean = trees_root;
            let hr_clean = home_root;
            Arc::new(
                Workspaces::with(
                    ws_opts,
                    Box::new(move || now()),
                    code_workspace::git::Git::default(),
                    Box::new(move |target, _ids| {
                        let (run_id, kind) = split_worktree_target(target, &tr_chown, &hr_chown)?;
                        helper_chown.chown_worktree(run_id, kind)
                    }),
                )
                .with_seal(Box::new(move |target, _ids| {
                    let (run_id, kind) = split_worktree_target(target, &tr_seal, "")?;
                    if kind != "tree" {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "seal target must be a worktree directory",
                        ));
                    }
                    helper_seal.seal_git(run_id, "tree")
                }))
                .with_cleaner(Box::new(move |target| {
                    let (run_id, kind) = split_worktree_target(target, &tr_clean, &hr_clean)?;
                    helper_clean.cleanup_worktree(run_id, kind)
                }))
                .with_defer_handover(true),
            )
        } else {
            Arc::new(Workspaces::with(
                ws_opts,
                Box::new(move || now()),
                code_workspace::git::Git::default(),
                Box::new(code_workspace::chown_tree),
            ))
        };
        workspaces
            .recover()
            .map_err(|e| Fail::new(e.status, e.message))?;
        for id in store.ids() {
            // The server ended while a sleeping task was taking its workspace up again: no program had
            // it yet, so it is given back and the question can still be answered.
            let asleep = matches!(store.get(&id), Ok(Some(job)) if job.waits().is_some());
            let cut = |r: &JValue| r.get("status").as_str() == Some("interrupted");
            if asleep && workspaces.get(&id).is_ok_and(|r| cut(&r)) {
                let _ = workspaces.release(&id, false);
            }
        }
        let (engine, log, now, guard, inference) = (
            o.engine.clone(),
            o.log.clone(),
            o.now.clone(),
            o.guard.clone(),
            o.inference.clone(),
        );
        let executor = Executor::new(Deps {
            turn_times: o.turn_times.clone(),
            jobs: Arc::new(StoreJobs(store.clone())),
            workspaces: workspaces.clone(),
            egress: o.egress.clone(),
            approvals: Arc::new(Asker(self.registry.clone())),
            engine: Box::new(move || engine()),
            transport: o.transport.clone(),
            log: Box::new(move |e| log(e)),
            now: Box::new(move || now()),
            inference: inference.map(|gate| {
                Box::new(move || gate.enter()) as Box<dyn Fn() -> Result<Lease, Fail> + Send + Sync>
            }),
            guard: Box::new(move || guard()),
            owner: o.harness_user.map(|i| code_harness_config::Owner {
                uid: i.uid,
                gid: i.gid,
            }),
            base_path: o.base_path.clone(),
            base_lang: o.base_lang.clone(),
        });
        let tenant = Arc::new(Tenant {
            store,
            executor,
            workspaces,
            authority,
            pipelines: Arc::new(Mutex::new(HashMap::new())),
            starting: Mutex::new(()),
        });
        stores.insert(dir.to_string(), tenant.clone());
        Ok(tenant)
    }

    fn network(&self) -> bool {
        self.options.egress.as_ref().is_some_and(|e| e.available())
    }

    /// `pipelineOn()`: a pipeline whose `enabled()` is true, and the sandbox.
    fn pipeline_on(&self) -> bool {
        self.options.sandboxed
            && self.options.pipeline.as_ref().is_some_and(|p| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.enabled()))
                    .unwrap_or(false)
            })
    }

    /// `preparations()`.
    fn offered(&self) -> Vec<(&'static str, &'static str, bool, &'static str)> {
        let mut list = PROMPT_PREPARATION.to_vec();
        if self.pipeline_on() {
            list.push(PLANNER_PREPARATION);
        }
        list
    }

    fn preparations(&self) -> JValue {
        JValue::Arr(
            self.offered()
                .iter()
                .map(|(id, label, available, reason)| {
                    JValue::obj([
                        ("id", s(id)),
                        ("label", s(label)),
                        ("available", JValue::Bool(*available)),
                        ("reason", s(reason)),
                    ])
                })
                .collect(),
        )
    }

    /// `repositories()`.
    pub fn repositories(&self) -> JValue {
        JValue::Arr(
            self.options
                .repos
                .iter()
                .map(|r| JValue::obj([("id", s(&r.id))]))
                .collect(),
        )
    }

    /// `facts(workspace)`: what the task reads need besides the journals. Opening the store
    /// recovers the tenant's tasks first; only this tenant's waiting cards are named.
    pub fn facts(&self, dir: &str) -> Result<JValue, Fail> {
        let tenant = self.tenant(dir)?;
        let mut approvals: Vec<(String, JValue)> = Vec::new();
        let waiting: Vec<(String, String, JValue)> = self
            .registry
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|w| (w.id.clone(), w.task_id.clone(), w.request.clone()))
            .collect();
        for (id, task, request) in waiting {
            if approvals.iter().any(|(k, _)| *k == task) {
                continue;
            }
            let own = matches!(tenant.store.get(&task), Ok(Some(job)) if job.kind.as_str() == Some("code"));
            if own {
                let mut card = vec![("id".to_string(), s(&id))];
                if let JValue::Obj(items) = request {
                    for (k, v) in items {
                        wtf16::set(&mut card, &k, v);
                    }
                }
                approvals.push((task, JValue::Obj(card)));
            }
        }
        let harnesses = JValue::Arr(
            self.options
                .harnesses
                .iter()
                .map(|h| {
                    JValue::obj([
                        ("id", s(&h.id)),
                        ("label", s(&h.label)),
                        ("version", h.version.as_deref().map_or(JValue::Null, s)),
                    ])
                })
                .collect(),
        );
        let state = match &self.options.egress {
            None => "unconfigured",
            Some(e) if e.available() => "ready",
            Some(_) => "unavailable",
        };
        Ok(JValue::obj([
            ("repositories", self.repositories()),
            ("capabilities", strings(&GRANTABLE)),
            ("defaultCapabilities", strings(&DEFAULT_CAPABILITIES)),
            ("harnesses", harnesses),
            ("promptPreparation", self.preparations()),
            ("sandboxed", JValue::Bool(self.options.sandboxed)),
            ("network", JValue::Bool(self.network())),
            ("networkState", s(state)),
            ("approvals", JValue::Obj(approvals)),
        ]))
    }

    /// `owned`: a task of another kind or project is not found, never forbidden.
    fn owned(&self, tenant: &Tenant, project_id: &str, task_id: &str) -> Result<Job, Fail> {
        match tenant.store.get(task_id).map_err(refused)? {
            Some(job)
                if job.kind.as_str() == Some("code")
                    && job.project_id.as_str() == Some(project_id) =>
            {
                Ok(job)
            }
            _ => Err(fail(404, "Task not found")),
        }
    }

    /// `start(workspace, project, body)`: 202's body.
    pub fn start(
        &self,
        dir: &str,
        user_id: Option<&str>,
        project: &Project<'_>,
        resolve: &dyn Fn() -> Result<Resolved, Fail>,
        body: &JValue,
    ) -> Result<JValue, Fail> {
        // `body.repository` of a JSON null is Node's TypeError: the route's 500.
        if matches!(body, JValue::Null) {
            return Err(Fail::new(None, "Cannot read properties of null"));
        }
        let wanted = text_of(body.get("repository"));
        let Some(repo) = self.options.repos.iter().find(|r| r.id == wanted) else {
            return Err(fail(
                400,
                "Choose a repository the operator registered on this server.",
            ));
        };
        let prompt = js_trim(&text_of(body.get("prompt"))).to_string();
        if prompt.is_empty() {
            return Err(fail(400, "Describe the task."));
        }
        if js_len(&prompt) > 8000 {
            return Err(fail(400, "That task description is too long."));
        }
        let asked: Vec<JValue> = match body.get("capabilities") {
            JValue::Arr(a) => a.clone(),
            _ => DEFAULT_CAPABILITIES.iter().map(|c| s(c)).collect(),
        };
        let egress = self.options.egress.is_some();
        let capabilities: Vec<String> = GRANTABLE
            .iter()
            .filter(|c| asked.contains(&s(c)) && (egress || !OFFLINE.contains(c)))
            .map(|c| c.to_string())
            .collect();
        let first = self
            .options
            .harnesses
            .first()
            .map(|h| h.id.clone())
            .unwrap_or_default();
        let harness = match body.get("harness") {
            v if v.truthy() => text_of(v),
            _ => first,
        };
        if !self.options.harnesses.iter().any(|h| h.id == harness) {
            return Err(fail(
                400,
                "That coding harness is not configured on this server.",
            ));
        }
        let preparation = match body.get("promptPreparation") {
            v if v.truthy() => text_of(v),
            _ => "direct".to_string(),
        };
        let offered = self.offered();
        let Some((prep_id, _, available, reason)) =
            offered.iter().find(|(id, ..)| *id == preparation)
        else {
            return Err(fail(400, "Unknown prompt preparation."));
        };
        if !available {
            return Err(fail(409, reason));
        }
        let domains: Vec<String> = match body.get("domains") {
            JValue::Arr(a) => a
                .iter()
                .map(|d| js_trim(&text_of(d)).to_lowercase())
                .filter(|d| domain_like(d))
                .take(20)
                .collect(),
            _ => Vec::new(),
        };
        let tenant = self.tenant(dir)?;
        let _one = tenant
            .starting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.active(&tenant, project.id) {
            return Err(fail(409, "This project already has a task running."));
        }
        // What the host learns for this start (the engine, the gate, the shared context), where
        // Node first reads them: after the checks above.
        let resolved = resolve()?;
        let gate = resolved
            .inference
            .clone()
            .or_else(|| self.options.inference.clone());
        if gate.as_ref().is_some_and(|g| g.paused()) {
            return Err(fail(503, crate::executor::INFERENCE_PAUSED));
        }
        let model = match body.get("model") {
            v if v.truthy() => Some(text_of(v)),
            _ => None,
        };
        let started = if *prep_id == PLANNER_PREPARATION.0 {
            self.start_pipeline(
                &tenant,
                resolved,
                gate,
                driver::Task {
                    project_id: Some(project.id.to_string()),
                    repo_id: repo.id.clone(),
                    repo_path: repo.path.clone(),
                    prompt,
                    capabilities: capabilities.clone(),
                    domains: domains.clone(),
                    harness: Some(harness.clone()),
                    connect: Some(Arc::new(())),
                    model,
                    sandbox_kind: Some("sandbox".into()),
                    context: String::new(),
                    tenant_id: user_id.map(str::to_string),
                    approve_plan: *body.get("approvePlan") == JValue::Bool(true),
                },
            )?
        } else {
            // Planner review (#519) is decided once, here, for the life of this task.
            let review = self.options.pipeline.as_ref().and_then(|p| {
                crate::review_gate::decide(&|| p.review_enabled(), &|| p.reviewer(&resolved))
            });
            tenant.executor.start(StartRequest {
                project_id: Some(project.id.to_string()),
                repo_path: repo.path.clone(),
                prompt,
                capabilities: capabilities.clone(),
                domains: domains.clone(),
                harness: harness.clone(),
                model,
                sandbox_kind: if self.options.sandboxed {
                    "sandbox".into()
                } else {
                    "spawn".into()
                },
                prompt_preparation: prep_id.to_string(),
                context: resolved.context,
                tenant_id: user_id.map(str::to_string),
                engine: resolved.engine,
                turn_opener: resolved.turn_opener,
                policy: resolved.policy,
                grants: resolved.grants,
                machine: None,
                inference: resolved
                    .inference
                    .map(|g| Arc::new(move || g.enter()) as crate::executor::Gate),
                review,
                sleeps: true,
                resume: None,
                client_sent_at: chat_prepare::turn_times::client_sent(body.get("clientSentAt")),
                time_zone: body
                    .get("clientTimeZone")
                    .as_str()
                    .filter(|z| chat_prepare::time::zone(z).is_some())
                    .map(str::to_string),
                received_ms: Some((self.options.now)() as i64),
            })?
        };
        let mut out = match started {
            JValue::Obj(items) => items,
            _ => Vec::new(),
        };
        let list = |v: &[String]| JValue::Arr(v.iter().map(|x| s(x)).collect());
        for (k, v) in [
            ("repository", s(&repo.id)),
            ("capabilities", list(&capabilities)),
            ("domains", list(&domains)),
            ("harness", s(&harness)),
            ("promptPreparation", s(prep_id)),
            ("sharedContext", JValue::Bool(shares_code(project.record))),
        ] {
            wtf16::set(&mut out, k, v);
        }
        Ok(JValue::Obj(out))
    }

    /// The `PLANNER_PREPARATION` branch: `pipelineRun.start(...)`'s `{ taskId, branch, workspace }`.
    /// The pipeline is built for this start (its engine is this start's); its lease is entered
    /// just before `job.started` and held until its thread ends.
    fn start_pipeline(
        &self,
        tenant: &Arc<Tenant>,
        resolved: Resolved,
        gate: Option<Arc<dyn Inference>>,
        mut task: driver::Task,
    ) -> Result<JValue, Fail> {
        let not_set_up = || fail(409, NOT_SET_UP);
        let (Some(setup), Some(authority)) = (&self.options.pipeline, &tenant.authority) else {
            return Err(not_set_up());
        };
        task.context = resolved.context.clone();
        let start = Arc::new(StartState {
            signal: Signal::new(),
            phase: Mutex::new(Phase::Queued),
            task: Mutex::new(None),
            request: task.prompt.clone(),
            gate: gate.map(|g| Arc::new(move || g.enter()) as crate::executor::Gate),
            lease: Mutex::new(None),
            log: self.options.log.clone(),
            now: self.options.now.clone(),
        });
        let jobs = Arc::new(PipeJobs {
            store: tenant.store.clone(),
            authority: authority.clone(),
            live: tenant.pipelines.clone(),
            start: start.clone(),
        });
        let parts = Parts {
            jobs: jobs.clone(),
            workspaces: Arc::new(PipeWorkspaces(tenant.workspaces.clone())),
            harness: Arc::new({
                let relayed = resolved
                    .facts
                    .as_ref()
                    .is_some_and(|f| f.get("machine").as_bool() == Some(true));
                let relayed_machine = relayed
                    .then(|| {
                        resolved.facts.as_ref().and_then(|f| {
                            crate::pipeline_host::machine_key(f.get("role").get("machine"))
                                .or_else(|| crate::pipeline_host::machine_key(f.get("machineKey")))
                        })
                    })
                    .flatten();
                PipeHarness::new(tenant.executor.clone(), resolved.engine.clone(), relayed)
                    .with_relayed_machine(relayed_machine)
                    .with_turn_opener(resolved.turn_opener.clone())
                    .with_policy(resolved.policy.clone())
                    .with_grants(resolved.grants.clone())
            }),
            approvals: Arc::new(PipeCards {
                asker: Asker(self.registry.clone()),
                jobs,
            }),
            tree: tenant.workspaces.clone(),
        };
        let deps = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            setup.create(parts, &resolved)
        }))
        .ok()
        .flatten()
        .ok_or_else(not_set_up)?;
        let live = tenant.pipelines.clone();
        let store = tenant.store.clone();
        let state = start.clone();
        // The task stops being live, and its lease is given back, once its thread has ended (or
        // at once when there is none).
        let finish = move || {
            let id = state
                .task
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(id) = id {
                live.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
            }
            state
                .lease
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
        };
        // The watcher is up before the pipeline begins: when it cannot be, nothing has started
        // (no job, no claim) and the start is refused, so a run never goes on without the lease
        // being held until it ends. It gets the run's thread, or nothing (no thread, a refused
        // or panicked start), and then finishes.
        let (hand, thread_of) = std::sync::mpsc::channel::<std::thread::JoinHandle<()>>();
        let watcher = std::thread::Builder::new()
            .name("code pipeline watcher".into())
            .spawn(move || {
                if let Ok(thread) = thread_of.recv() {
                    let _ = thread.join();
                }
                finish();
            });
        if watcher.is_err() {
            return Err(Fail::new(None, COULD_NOT_START));
        }
        let started = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Pipeline::new(deps).start(task, start.signal.clone())
        }));
        let started = match started {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return Err(to_x(e)),
            // A host trait panicked inside the start (jobs.create, the claim): the job it created,
            // still queued, fails as jobs.run's catch fails it; the watcher (its sender dropped)
            // takes the task out of `live`.
            Err(_) => {
                let id = start
                    .task
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                if let Some(id) = id {
                    if matches!(store.get(&id), Ok(Some(job)) if job.status.as_str() == Some("queued"))
                    {
                        let _ = store.append(
                            &id,
                            "job.failed",
                            JValue::obj([("error", s(COULD_NOT_START))]),
                        );
                    }
                }
                return Err(Fail::new(None, COULD_NOT_START));
            }
        };
        let out = JValue::obj([
            ("taskId", s(&started.task_id)),
            ("branch", started.branch.clone()),
            ("workspace", started.workspace.clone()),
        ]);
        if let Some(thread) = started.thread {
            // The watcher is waiting on this: it cannot have gone away.
            let _ = hand.send(thread);
        }
        Ok(out)
    }

    /// `jobs.list({ projectId, kind: 'code', active: true }).length`: an unreadable journal counts,
    /// as jobs.cjs lists it whatever the filter. A task that only waits in the journal does not: it
    /// has no program and no workspace, and its work is on a branch of its own.
    fn active(&self, tenant: &Tenant, project_id: &str) -> bool {
        tenant
            .store
            .ids()
            .iter()
            .any(|id| match tenant.store.get(id) {
                Ok(Some(job)) => {
                    job.project_id.as_str() == Some(project_id)
                        && job.kind.as_str() == Some("code")
                        && job.waits().is_none()
                        && !matches!(
                            job.status.as_str(),
                            Some("completed" | "failed" | "cancelled" | "interrupted")
                        )
                }
                Ok(None) => false,
                Err(_) => true,
            })
    }

    /// [`Service::decide_with`] for a caller that cannot start a program: a sleeping task's question
    /// is then left as it is.
    pub fn decide(
        &self,
        dir: &str,
        project_id: &str,
        task_id: &str,
        decision: &str,
        approval_id: &str,
    ) -> Result<JValue, Fail> {
        self.decide_with(
            dir,
            None,
            project_id,
            task_id,
            decision,
            approval_id,
            &|_| {
                Err(fail(
                    503,
                    "Code tasks are unavailable right now. Try again shortly.",
                ))
            },
        )
    }

    /// The answer to a question that waits in the journal. `None`: this one does not.
    #[allow(clippy::too_many_arguments)]
    fn answer_parked(
        &self,
        tenant: &Arc<Tenant>,
        user_id: Option<&str>,
        project_id: &str,
        task_id: &str,
        decision: &str,
        approval_id: &str,
        resolve: &dyn Fn(Option<&str>) -> Result<Resolved, Fail>,
    ) -> Option<Result<(), Fail>> {
        let waits = || match tenant.store.get(task_id) {
            Ok(Some(job)) if job.waits().is_some_and(|p| p.id() == approval_id) => Some(job),
            _ => None,
        };
        let job = waits()?;
        let parked = job.waits()?;
        if parked.kind() != PARKED_ASLEEP {
            // Under the lock a run ends with, so two answers, or an answer and a stop, are one.
            let closed = tenant.executor.idle(task_id, || {
                waits().map(|_| close(&tenant.store, task_id, parked, decision))
            });
            let closed = closed.flatten();
            if matches!(closed, Some(Ok(()))) {
                (self.options.log)(JValue::obj([
                    ("at", JValue::Num((self.options.now)())),
                    ("taskId", s(task_id)),
                    ("event", s("code.review_decided")),
                    ("decision", s(decision)),
                    ("reviewed", parked.note().get("reviewed").clone()),
                ]));
            }
            return closed;
        }
        // One start at a time, a sleeping task's too.
        let _one = tenant
            .starting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        waits()?;
        Some(self.wake(
            tenant,
            user_id,
            project_id,
            task_id,
            &job,
            parked,
            decision,
            resolve,
            &|| waits().is_some(),
        ))
    }

    /// Whether the open question holds all that a yes would allow ([`crate::whole::whole`]). One that is
    /// open nowhere is answered as such later.
    fn asks_whole(&self, tenant: &Tenant, task_id: &str, approval_id: &str) -> bool {
        let here = self
            .registry
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|w| w.id == approval_id && w.task_id == task_id)
            .map(|w| crate::whole::whole(&w.request));
        here.unwrap_or_else(|| match tenant.store.get(task_id) {
            Ok(Some(job)) => job
                .waits()
                .filter(|p| p.id() == approval_id)
                .is_none_or(|p| crate::whole::whole(&p.card())),
            _ => true,
        })
    }

    /// Goes on with a sleeping task: a new turn of the agent in the same workspace, told what was
    /// asked and what the person said. Whatever refuses it leaves the question waiting.
    #[allow(clippy::too_many_arguments)]
    fn wake(
        &self,
        tenant: &Arc<Tenant>,
        user_id: Option<&str>,
        project_id: &str,
        task_id: &str,
        job: &Job,
        parked: &Parked,
        decision: &str,
        resolve: &dyn Fn(Option<&str>) -> Result<Resolved, Fail>,
        still: &dyn Fn() -> bool,
    ) -> Result<(), Fail> {
        if self.active(tenant, project_id) {
            return Err(coded(
                "busy",
                "Another task of this project is working right now. Your question still waits; answer it when that task has finished.",
            ));
        }
        let note = parked.note();
        let list = |v: &JValue| -> Vec<String> {
            match v {
                JValue::Arr(a) => a
                    .iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            }
        };
        let text = |k: &str| note.get(k).as_str().unwrap_or("").to_string();
        let model = note.get("model").as_str().map(str::to_string);
        let resolved = resolve(model.as_deref())?;
        let gate = resolved
            .inference
            .clone()
            .or_else(|| self.options.inference.clone());
        if gate.as_ref().is_some_and(|g| g.paused()) {
            return Err(fail(503, crate::executor::WAKE_PAUSED));
        }
        let card = parked.card();
        let yes = matches!(decision, "approve" | "approve_all");
        let mut standing = list(note.get("standing"));
        if decision == "approve_all" && note.get("canStand").as_bool() == Some(true) {
            standing.extend(card.get("action").as_str().map(str::to_string));
        }
        let review = (note.get("review").as_bool() == Some(true))
            .then(|| match &self.options.pipeline {
                Some(p) => crate::review_gate::decide(&|| true, &|| p.reviewer(&resolved)),
                None => Some(Arc::new(crate::review_gate::Unconfigured)
                    as Arc<dyn crate::review_gate::Reviewer>),
            })
            .flatten();
        let req = StartRequest {
            project_id: Some(project_id.to_string()),
            prompt: text("prompt"),
            capabilities: list(&job.capabilities),
            domains: list(note.get("domains")),
            harness: text("harness"),
            model,
            sandbox_kind: if self.options.sandboxed {
                "sandbox".into()
            } else {
                "spawn".into()
            },
            prompt_preparation: text("promptPreparation"),
            context: resolved.context,
            tenant_id: user_id.map(str::to_string),
            engine: resolved.engine,
            turn_opener: resolved.turn_opener,
            policy: resolved.policy,
            grants: resolved.grants,
            inference: resolved
                .inference
                .map(|g| Arc::new(move || g.enter()) as crate::executor::Gate),
            review,
            sleeps: true,
            resume: Some(Resume {
                note: resume_note(&card, yes),
                standing,
                once: yes.then(|| crate::session::exactly(&card)),
                so_far: Some(note.get("soFar").clone()),
            }),
            time_zone: note.get("timeZone").as_str().map(str::to_string),
            received_ms: Some((self.options.now)() as i64),
            ..StartRequest::default()
        };
        let guarded = note.get("guarded").as_bool() == Some(true);
        let decided = decided_row(parked, decision);
        tenant.executor.wake(task_id, req, guarded, still, decided)
    }

    /// `decide(workspace, project, taskId, decision, approvalId)`. `resolve` learns what a start
    /// learns, for the model the task names: a sleeping task goes on with it.
    #[allow(clippy::too_many_arguments)]
    pub fn decide_with(
        &self,
        dir: &str,
        user_id: Option<&str>,
        project_id: &str,
        task_id: &str,
        decision: &str,
        approval_id: &str,
        resolve: &dyn Fn(Option<&str>) -> Result<Resolved, Fail>,
    ) -> Result<JValue, Fail> {
        let tenant = self.tenant(dir)?;
        self.owned(&tenant, project_id, task_id)?;
        if !matches!(decision, "approve" | "approve_all" | "deny") {
            return Err(fail(400, "Unknown decision"));
        }
        if approval_id.is_empty() {
            return Err(fail(400, "Which approval is this answer for?"));
        }
        if !self.registry.settled(approval_id) {
            return Err(fail(
                503,
                "The task is just being put aside. Try again in a moment.",
            ));
        }
        // What the page would offer no "Allow" for is allowed by nobody; the question goes on waiting.
        if decision != "deny" && !self.asks_whole(&tenant, task_id, approval_id) {
            return Err(coded(
                "not_whole",
                "This question does not show all that it would allow, so it cannot be allowed. Decline it, or stop the task.",
            ));
        }
        let mut waiting = self.registry.holds(approval_id, task_id);
        if !waiting {
            let parked = self.answer_parked(
                &tenant,
                user_id,
                project_id,
                task_id,
                decision,
                approval_id,
                resolve,
            );
            if let Some(answered) = parked {
                return answered.map(|()| JValue::obj([("ok", JValue::Bool(true))]));
            }
        } else if !self.registry.finish(approval_id, decision) {
            // It fell asleep, or was answered, at this very moment.
            if self.registry.dozes(approval_id) {
                return self.decide_with(
                    dir,
                    user_id,
                    project_id,
                    task_id,
                    decision,
                    approval_id,
                    resolve,
                );
            }
            waiting = false;
        }
        // Settled by this answer, or by a timeout or cancel that came first: then it is 409 too.
        if !waiting {
            let now = (self.options.now)();
            let was_expired = self
                .registry
                .expired
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(approval_id)
                .is_some_and(|until| *until > now);
            // Settled by another answer, or gone with its task.
            let ended = matches!(tenant.store.get(task_id), Ok(Some(job))
                if matches!(job.status.as_str(), Some("cancelled" | "failed" | "interrupted")));
            return Err(Fail {
                result: JValue::obj([("code", s(if ended { "ended" } else { "answered" }))]),
                ..fail(
                    409,
                    if was_expired {
                        "This approval expired before anyone answered it."
                    } else {
                        "That approval is no longer waiting."
                    },
                )
            });
        }
        Ok(JValue::obj([("ok", JValue::Bool(true))]))
    }

    /// What a task of this tenant's project changed, for reading only: `git diff base..head` of the two
    /// commits its own workspace record names, as the reviewer reads it, cut to [`CHANGES_FILES`],
    /// [`CHANGES_FILE_BYTES`] and [`CHANGES_BYTES`] (a cut always says so). A task whose change cannot be
    /// shown (still running, nothing changed, too large) is `{ available: false, code }`, not a failure.
    pub fn changes(&self, dir: &str, project_id: &str, task_id: &str) -> Result<JValue, Fail> {
        let tenant = self.tenant(dir)?;
        self.owned(&tenant, project_id, task_id)?;
        match tenant.workspaces.change(task_id, CHANGES_FILES) {
            Ok(change) => Ok(bounded_change(&change)),
            Err(e) => match e.code {
                Some(code) => Ok(JValue::obj([
                    ("available", JValue::Bool(false)),
                    ("code", s(code)),
                ])),
                None => Err(Fail::new(None, e.message)),
            },
        }
    }

    /// `cancel(workspace, project, taskId)`: every card still waiting is refused, the run is
    /// stopped (or an idle task recorded cancelled), and the task's view answers. A live run's view
    /// is the one before the cancel took effect, as Node's (whose effects all come later).
    pub fn cancel(&self, dir: &str, project_id: &str, task_id: &str) -> Result<JValue, Fail> {
        let tenant = self.tenant(dir)?;
        self.owned(&tenant, project_id, task_id)?;
        let view_now = || -> Result<JValue, Fail> {
            Ok(match tenant.store.get(task_id).map_err(refused)? {
                Some(job) => {
                    let mut view = code_view(&job, &JValue::Null);
                    // It may have failed before the stop came: in words, as in every other answer.
                    server_projects::task_failure::tell(&job, &mut view);
                    view
                }
                None => JValue::Null,
            })
        };
        // A question in the journal: nothing runs, so the stop is written here.
        let closed = tenant
            .executor
            .idle(task_id, || match tenant.store.get(task_id) {
                Ok(Some(job)) => job
                    .waits()
                    .map(|p| close(&tenant.store, task_id, p, "aborted")),
                _ => None,
            });
        if let Some(closed) = closed.flatten() {
            closed?;
            return view_now();
        }
        let mut before: Option<Result<JValue, Fail>> = None;
        // A pipeline task: its signal (jobs.cjs `cancel` of a live run); the run records the rest.
        let pipeline = tenant
            .pipelines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(task_id)
            .cloned();
        if let Some(start) = pipeline {
            let mut phase = start.phase.lock().unwrap_or_else(PoisonError::into_inner);
            if *phase == Phase::Queued {
                // No controller yet (the workspace is being claimed): jobs.cjs `cancel` writes
                // `job.cancelled` at once, and the run's `job.started` is then refused.
                self.registry.abort_task(task_id);
                match tenant
                    .store
                    .append(task_id, "job.cancelled", JValue::Obj(Vec::new()))
                {
                    Err(e) if !(e.status == Some(409) && e.message == "Job already finished") => {
                        return Err(refused(e));
                    }
                    _ => {}
                }
                *phase = Phase::Cancelled;
                drop(phase);
                return view_now();
            }
            drop(phase);
            before = Some(view_now());
            // The signal first, then the waiting cards (Node's order: the cards answer `aborted`
            // because the signal fired). The other way round the driver could wake on an aborted
            // card, see a live signal and stop as "The plan was not approved." instead of
            // "Cancelled" (a race seen on a slow runner).
            start.signal.abort();
            self.registry.abort_task(task_id);
            return before.unwrap_or_else(view_now);
        }
        tenant.executor.cancel_with(task_id, &mut || {
            before = Some(view_now());
            self.registry.abort_task(task_id);
        })?;
        self.registry.abort_task(task_id);
        before.unwrap_or_else(view_now)
    }
}

fn split_worktree_target<'a>(
    target: &'a Path,
    trees_root: &str,
    home_root: &str,
) -> std::io::Result<(&'a str, &'static str)> {
    let parent = target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "worktree path has no parent",
        )
    })?;
    let run_id = target
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|id| is_canonical_uuid(id))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid run id"))?;
    if parent == Path::new(trees_root) {
        Ok((run_id, "tree"))
    } else if !home_root.is_empty() && parent == Path::new(home_root) {
        Ok((run_id, "home"))
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path outside configured worktree root",
        ))
    }
}

fn is_canonical_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, &b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod changes_tests {
    use super::*;

    #[test]
    fn a_patch_is_cut_at_a_whole_line_and_never_inside_a_character() {
        assert_eq!(cut_patch("a\nb", 3), ("a\nb", false));
        assert_eq!(cut_patch("one\ntwo\nthree", 9), ("one\ntwo", true));
        // `é` is two bytes: the limit falls inside it.
        assert_eq!(cut_patch("one\nxé", 6), ("one", true));
        assert_eq!(cut_patch("no line end here", 4), ("", true));
        assert_eq!(cut_patch("x", 0), ("", true));
    }

    #[test]
    fn a_change_stays_within_its_limits_and_every_cut_file_is_still_named() {
        let big = "+line\n".repeat(CHANGES_FILE_BYTES);
        let file = |n: usize| JValue::obj([("path", s(&format!("f{n}"))), ("patch", s(&big))]);
        let change = JValue::obj([
            ("baseSha", s("aaaaaaa")),
            ("headSha", s("bbbbbbb")),
            ("files", JValue::Arr((0..12).map(file).collect())),
            ("truncated", JValue::Bool(false)),
        ]);
        let out = bounded_change(&change);
        let JValue::Arr(files) = out.get("files") else {
            unreachable!("no files");
        };
        assert_eq!(files.len(), 12);
        let sizes: Vec<usize> = files
            .iter()
            .map(|f| f.get("patch").as_str().unwrap().len())
            .collect();
        assert!(sizes.iter().all(|n| *n <= CHANGES_FILE_BYTES), "{sizes:?}");
        assert!(sizes.iter().sum::<usize>() <= CHANGES_BYTES, "{sizes:?}");
        assert!(files
            .iter()
            .all(|f| *f.get("truncated") == JValue::Bool(true)));
        assert_eq!(files[11].get("path").as_str(), Some("f11"));
    }
}
