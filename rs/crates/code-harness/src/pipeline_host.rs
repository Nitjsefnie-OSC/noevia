//! The host side of crate code-pipeline's driver (core code-service.cjs's `pipeline.create` and
//! what index.cjs hands it): the driver's traits over this crate's pieces, for the Planner
//! preparation (`features.codePipeline`, the sandbox, and a host that can build the pipeline).
//!
//! - [`PipeJobs`]: jobs.cjs over the tenant's task store and the lifecycle authority claimed once
//!   when the tenant's store opens; the start's inference lease (code-service.cjs `leased`) is
//!   taken where Node's `jobs.run` takes it, just before `job.started`, and held until the
//!   pipeline's thread ends (the service's watcher drops it); a lease the authority ends stops
//!   the task as a cancel would (`code.lease_lost`). [`Phase`] is jobs.cjs's controller: a cancel
//!   before `job.started` writes `job.cancelled` itself and the start is then refused (409).
//! - [`PipeWorkspaces`]: code-workspace's pipeline reads (Node's default limits).
//! - [`PipeHarness`]: the [`Executor`]'s claim (a resume reclaims), one turn with the brief
//!   (`promptPreparation: 'planner'`), and the release, once per handle.
//! - [`PipeVerify`]: code-verify's adapter, with the workspace's `verify_checkout`.
//! - [`EngineRoles`]: role-engine's pin and session, driven on a [`role_engine::Blocking`].
//! - [`PipeHost`]: the flags, engine key, log and clock.
//!
//! The approval cards are the service's own (`approve_plan`, `review_change`): answered through
//! the same decide route, listed in the same facts, refused as `aborted` on a cancel. They wait
//! without a limit, and without the start's inference lease ([`PipeJobs::leave`]).
//!
//! Named differences from Node:
//! - [`job_value`]: the derived job the driver reads carries `parentId` and `pendingApproval` as
//!   `null` (the Rust fold does not keep them; the pipeline never reads them).
//! - A per-turn `machine` (a Planner pinned on an inference machine) is refused as Node's
//!   `model_mismatch` without a relay: the front refuses a Code role on a machine before any start.
//!   With the relay (noevia#3224, #3257, #3258) `PipeHarness` pins the start's machine target key
//!   and refuses any per-turn `opts.machine` that does not match it before opening a turn, and each
//!   executor turn opens its own relay lease when `run_executor` starts and closes it when the turn
//!   ends (re-checking the pinned machine target on open and on every relayed request), so no lease
//!   stays open while a human decides on a card.

use crate::executor::{
    ClaimRequest, Engine, Executor, Fail as XFail, Gate, Lease, RunHandle, TurnOpener,
};
use crate::executor::{StartRequest, INFERENCE_PAUSED};
use code_acp::Cancel;
use code_pipeline::driver::{self, Connect, Fail, JobCtx, Pin, Signal};
use js_json::{wtf16, JValue};
use server_projects::task_journals::Job;
use server_projects::task_store::{LifecycleAuthority, NewJob, Refusal, Store};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// sha256 of the `server/code-service.cjs` (core 0c294a3, whose Planner branch core main keeps) and
/// `server/code-pipeline.cjs` the service fixture was recorded from.
pub const CODE_SERVICE_SHA256: &str =
    "bdb2292fde574cc9a04b8d1b468155e863578096f956a388fa287f63fa6f8b0c";
pub const CODE_PIPELINE_SHA256: &str =
    "18d7e6ce2f3e779345d0789af10c5aa0bd056501f8ac55659ec6c3c3a0b339b5";

/// code-service.cjs `PLANNER_PREPARATION`.
pub const PLANNER_PREPARATION: (&str, &str, bool, &str) = (
    "planner",
    "Planner",
    true,
    "The Planner plans the task, the coding agent carries it out, the operator\u{2019}s tests verify it and the Planner reviews it, at most twice more, before you accept.",
);
/// code-service.cjs's refusal when the pipeline cannot be built for this start.
pub const NOT_SET_UP: &str = "The Planner pipeline is not set up on this server.";

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

pub(crate) fn from_x(e: XFail) -> Fail {
    Fail {
        message: e.message,
        public_message: e.public_message,
        status: e.status,
        result: e.result,
    }
}

pub(crate) fn to_x(e: Fail) -> XFail {
    XFail {
        status: e.status,
        message: e.message,
        public_message: e.public_message,
        result: e.result,
    }
}

fn refused(r: Refusal) -> Fail {
    Fail {
        status: r.status,
        ..Fail::new(r.message)
    }
}

/// A [`Signal`] reaching a code-acp [`Cancel`] (or anything else) while `f` runs.
fn linked<T>(signal: &Signal, hook: impl FnOnce() + Send + 'static, f: impl FnOnce() -> T) -> T {
    let id = signal.on_abort(Box::new(hook));
    let out = f();
    if let Some(id) = id {
        signal.off(id);
    }
    out
}

/// jobs.cjs `get`'s derived job as a JS value.
pub fn job_value(job: &Job) -> JValue {
    let mut v = vec![
        ("id", job.id.clone()),
        ("kind", job.kind.clone()),
        ("projectId", job.project_id.clone()),
        ("parentId", JValue::Null),
        ("capabilities", job.capabilities.clone()),
        ("status", job.status.clone()),
        ("stage", job.stage.clone()),
        ("steps", JValue::Arr(job.steps.clone())),
        ("artifacts", JValue::Arr(job.artifacts.clone())),
        ("plan", job.plan.clone()),
        ("assistantOutput", job.assistant_output.clone()),
        ("checkpoint", job.checkpoint.clone()),
        ("pendingApproval", JValue::Null),
        ("uncertain", JValue::Arr(job.uncertain.clone())),
        ("result", job.result.clone()),
        ("error", job.error.clone()),
        ("createdAt", job.created_at.clone()),
        ("updatedAt", job.updated_at.clone()),
    ];
    match &job.authoritative {
        Some(a) => v.extend([
            ("lifecycle", a.lifecycle.clone()),
            ("revision", a.revision.clone()),
            ("stages", JValue::Arr(a.stages.clone())),
        ]),
        None => v.push(("lifecycle", JValue::Null)),
    }
    if let Some(r) = &job.review {
        v.push(("review", r.clone()));
    }
    JValue::obj(v)
}

/// The tasks the pipeline runs in this process, by id: what a cancel reaches.
pub type Live = Arc<Mutex<HashMap<String, Arc<StartState>>>>;

/// Where a pipeline task is in jobs.cjs `run`: whether it has a controller a cancel aborts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Created, its workspace being claimed: no controller yet, so jobs.cjs `cancel` writes
    /// `job.cancelled` at once and the later `job.started` is refused (the work never runs).
    #[default]
    Queued,
    /// `job.started` written: a cancel aborts the signal and the run records the rest.
    Running,
    /// Cancelled while queued.
    Cancelled,
}

/// One start's state the job store holds: the task's signal, its lease and the gate it comes from.
pub struct StartState {
    pub signal: Signal,
    /// Held while `job.started` is written and while a queued task's cancel is, so the two never
    /// cross (Node's single thread).
    pub phase: Mutex<Phase>,
    /// The job, once created.
    pub task: Mutex<Option<String>>,
    /// The whole message the task was started with: kept in the job's first row that can hold it.
    pub request: String,
    pub gate: Option<Gate>,
    pub lease: Mutex<Option<Lease>>,
    pub log: Arc<dyn Fn(JValue) + Send + Sync>,
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
}

/// jobs.cjs over the tenant's store, for one start.
pub struct PipeJobs {
    pub store: Arc<Store>,
    pub authority: Arc<LifecycleAuthority>,
    pub live: Live,
    pub start: Arc<StartState>,
}

/// How often a planned task asks for its lease again after an answer that came during a tune.
const LEASE_LOOK: std::time::Duration = std::time::Duration::from_secs(5);

impl PipeJobs {
    /// Gives the start's lease back while a person is asked.
    pub(crate) fn leave(&self) {
        let lease = self
            .start
            .lease
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(lease);
    }

    /// Takes the lease again after [`PipeJobs::leave`]. A tune that began meanwhile is waited for,
    /// until the task is stopped.
    pub(crate) fn enter_again(&self, signal: &Signal) -> Result<(), Fail> {
        let id = self
            .start
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_default();
        loop {
            match self.hold(&id) {
                Err(e) if e.status == Some(503) => {
                    if signal.wait(LEASE_LOOK) {
                        return Ok(());
                    }
                }
                other => return other.map_err(from_x),
            }
        }
    }

    /// One lease from the gate, held by the start; its loss stops the task.
    fn hold(&self, id: &str) -> Result<(), XFail> {
        let Some(gate) = &self.start.gate else {
            return Ok(());
        };
        let mut lease = gate()?;
        let (signal, log, now, task) = (
            self.start.signal.clone(),
            self.start.log.clone(),
            self.start.now.clone(),
            id.to_string(),
        );
        lease.on_lost(Box::new(move || {
            if !signal.is_aborted() {
                log(JValue::obj([
                    ("at", JValue::Num(now())),
                    ("taskId", s(&task)),
                    ("event", s("code.lease_lost")),
                ]));
                signal.abort();
            }
        }));
        *self
            .start
            .lease
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(lease);
        Ok(())
    }

    /// code-service.cjs `leased`: the lease before `job.started`; a refusal fails the job.
    fn enter(&self, id: &str) -> Result<(), Fail> {
        match self.hold(id) {
            Ok(()) => Ok(()),
            Err(e) => {
                let refusal = if e.status == Some(503) {
                    XFail::new(Some(503), INFERENCE_PAUSED)
                } else {
                    e
                };
                let text = refusal
                    .public_message
                    .clone()
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| refusal.message.clone());
                let _ = self.store.append(
                    id,
                    "job.failed",
                    JValue::obj([
                        ("error", s(&wtf16::slice(&text, 500))),
                        ("request", s(&self.start.request)),
                    ]),
                );
                Err(from_x(refusal))
            }
        }
    }
}

impl driver::Jobs for PipeJobs {
    fn create(&self, req: &JValue) -> Result<String, Fail> {
        let capabilities: Vec<String> = match req.get("capabilities") {
            JValue::Arr(a) => a
                .iter()
                .filter_map(|c| c.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        };
        let id = self
            .store
            .create(NewJob {
                kind: "code",
                project_id: req.get("projectId").as_str(),
                parent_id: None,
                capabilities: &capabilities,
            })
            .map_err(refused)?;
        // Live from its creation, so a cancel never misses it.
        *self
            .start
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(id.clone());
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), self.start.clone());
        Ok(id)
    }
    fn append(&self, id: &str, kind: &str, mut data: JValue) -> Result<(), Fail> {
        let queued = || {
            *self
                .start
                .phase
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                == Phase::Queued
        };
        // A job that fails before it starts has no `job.started` to hold the message.
        if kind == "job.started" || (kind == "job.failed" && queued()) {
            if let JValue::Obj(items) = &mut data {
                wtf16::set(items, "request", s(&self.start.request));
            }
        }
        if kind == "job.started" {
            self.enter(id)?;
            let mut phase = self
                .start
                .phase
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if *phase == Phase::Cancelled {
                // jobs.cjs `append` on the cancelled job: its 409, so the work never runs.
                return Err(Fail {
                    status: Some(409),
                    ..Fail::new("Job already finished")
                });
            }
            self.store.append(id, kind, data).map_err(refused)?;
            *phase = Phase::Running;
            return Ok(());
        }
        self.store
            .append(id, kind, data)
            .map(|_| ())
            .map_err(refused)
    }
    fn append_authority(&self, id: &str, kind: &str, data: JValue) -> Result<(), Fail> {
        self.store
            .append_authority(id, kind, data, &self.authority)
            .map(|_| ())
            .map_err(refused)
    }
    fn get(&self, id: &str) -> Result<JValue, Fail> {
        match self.store.get(id).map_err(refused)? {
            Some(job) => Ok(job_value(&job)),
            None => Ok(JValue::Null),
        }
    }
}

fn ws_fail(e: code_workspace::Error) -> Fail {
    Fail {
        status: e.status,
        ..Fail::new(e.message)
    }
}

/// code-workspace.cjs's pipeline reads, with Node's default limits.
pub struct PipeWorkspaces(pub Arc<code_workspace::Workspaces>);

impl driver::Workspaces for PipeWorkspaces {
    fn project_snapshot(&self, task_id: &str) -> Result<JValue, Fail> {
        self.0
            .project_snapshot(task_id, 400, 8 * 1024)
            .map_err(ws_fail)
    }
    fn change(&self, task_id: &str) -> Result<JValue, Fail> {
        self.0.change(task_id, 200).map_err(ws_fail)
    }
    fn branch_tip(&self, task_id: &str) -> Result<JValue, Fail> {
        Ok(self.0.branch_tip(task_id).map_or(JValue::Null, JValue::Str))
    }
    fn merge_preflight(&self, task_id: &str, head_sha: &str) -> Result<JValue, Fail> {
        Ok(self.0.merge_preflight(task_id, head_sha))
    }
    fn merge_verified(&self, task_id: &str, head_sha: &str) -> Result<JValue, Fail> {
        Ok(self.0.merge_verified(task_id, head_sha))
    }
}

fn strings(v: &JValue) -> Vec<String> {
    match v {
        JValue::Arr(a) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// Extract the stable machine target key (`id|baseUrl|model`) from either a pinned key string
/// (from `role_engine::Session::machine`) or a machine target object
/// (`{ machine: { id }, baseUrl, model }`).
pub fn machine_key(v: &JValue) -> Option<String> {
    if let Some(key) = v.as_str().filter(|s| !s.is_empty()) {
        return Some(key.to_string());
    }
    if v.is_object() {
        let id = v
            .get("machine")
            .get("id")
            .as_str()
            .filter(|s| !s.is_empty())?;
        let base = v.get("baseUrl").as_str().filter(|s| !s.is_empty())?;
        let model = v.get("model").as_str().filter(|s| !s.is_empty())?;
        return Some(format!("{id}|{base}|{model}"));
    }
    None
}

/// code-harness.cjs `claimRun` / `runExecutor` / `releaseRun` over the tenant's executor, for one
/// start (its engine is the one the host resolved for it).
pub struct PipeHarness {
    pub executor: Arc<Executor>,
    pub engine: Option<Engine>,
    /// The start's engine is a relay lease on the Code role's machine (noevia#3224, #3257, #3258):
    /// every per-turn `machine` must match `relayed_machine` and is opened through `turn_opener`
    /// for the duration of that turn only.
    relayed: bool,
    /// Pinned machine target key (`id|baseUrl|model`) for this relayed start (noevia#3257).
    relayed_machine: Option<String>,
    turn_opener: Option<TurnOpener>,
    policy: Option<crate::executor::PolicyLookup>,
    grants: Option<Arc<dyn crate::executor::Egress>>,
    handles: Mutex<HashMap<u64, RunHandle>>,
    next: AtomicU64,
}

impl PipeHarness {
    pub fn new(executor: Arc<Executor>, engine: Option<Engine>, relayed: bool) -> PipeHarness {
        PipeHarness {
            executor,
            engine,
            relayed,
            relayed_machine: None,
            turn_opener: None,
            policy: None,
            grants: None,
            handles: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
        }
    }

    /// Pin the machine target key (`id|baseUrl|model`) that this relayed start belongs to
    /// (noevia#3257). When `relayed` is true, every per-turn `opts.machine` must match it.
    pub fn with_relayed_machine(mut self, machine: Option<String>) -> Self {
        self.relayed_machine = machine.filter(|m| !m.is_empty());
        self
    }

    /// Attach a per-turn engine opener (Code engine relay) so each executor turn opens and closes
    /// its own relay lease instead of keeping one open across Planner cards (noevia#3258).
    pub fn with_turn_opener(mut self, opener: Option<TurnOpener>) -> Self {
        self.turn_opener = opener;
        self
    }

    /// Attach the person's permission profile (#4089), so every turn of this start follows it.
    pub fn with_policy(mut self, policy: Option<crate::executor::PolicyLookup>) -> Self {
        self.policy = policy;
        self
    }

    /// Attach who asks for this start's network grant, also when the run is claimed long after the start.
    pub fn with_grants(mut self, grants: Option<Arc<dyn crate::executor::Egress>>) -> Self {
        self.grants = grants;
        self
    }

    /// Enforce that a per-turn `opts.machine` matches this start's pinned relay machine (or is
    /// absent when not relayed, noevia#3257).
    fn validate_turn_machine(&self, turn_machine: &JValue) -> Result<(), Fail> {
        if self.relayed {
            let expected = self.relayed_machine.as_deref();
            let got = turn_machine
                .truthy()
                .then(|| machine_key(turn_machine))
                .flatten();
            if expected.is_none() || got.as_deref() != expected {
                let message = "The Code role moved to another machine or model during this task, and one task runs on one model. Start the task again.";
                return Err(Fail {
                    status: Some(409),
                    message: message.into(),
                    public_message: Some(message.into()),
                    result: JValue::obj([("code", s("model_mismatch"))]),
                });
            }
        } else if turn_machine.truthy() {
            let message = "The Code role moved back to this machine during this task, and one task runs on one model. Start the task again.";
            return Err(Fail {
                status: Some(409),
                message: message.into(),
                public_message: Some(message.into()),
                result: JValue::obj([("code", s("model_mismatch"))]),
            });
        }
        Ok(())
    }
    fn run(&self, h: driver::RunHandle) -> Option<RunHandle> {
        self.handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&h.0)
            .cloned()
    }
}

impl driver::Harness for PipeHarness {
    fn claim_run(&self, req: &JValue) -> Result<driver::RunHandle, Fail> {
        let task_id = req.get("taskId").as_str().unwrap_or("");
        let (capabilities, domains) = (
            strings(req.get("capabilities")),
            strings(req.get("domains")),
        );
        let resume = req.get("resume") == &JValue::Bool(true);
        let claim = ClaimRequest {
            repo_path: if resume {
                None
            } else {
                Some(req.get("repoPath").as_str().unwrap_or(""))
            },
            harness: req.get("harness").as_str().unwrap_or("opencode"),
            capabilities: &capabilities,
            domains: &domains,
            grants: self.grants.as_deref(),
        };
        let run = self.executor.claim_run(task_id, &claim).map_err(from_x)?;
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        self.handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(n, run);
        Ok(driver::RunHandle(n))
    }
    fn handle(&self, handle: driver::RunHandle) -> JValue {
        self.run(handle)
            .map_or(JValue::Undefined, |r| self.executor.run_facts(&r))
    }
    fn run_executor(
        &self,
        job: &JobCtx,
        handle: driver::RunHandle,
        opts: &JValue,
        _connect: &Connect,
    ) -> Result<(), Fail> {
        let Some(run) = self.run(handle) else {
            return Err(Fail::new("No such run"));
        };
        if let Err(err) = self.validate_turn_machine(opts.get("machine")) {
            self.executor.release_run(&run);
            return Err(err);
        }
        let text = |k: &str| opts.get(k).as_str().unwrap_or("").to_string();
        let req = StartRequest {
            prompt: text("prompt"),
            capabilities: strings(opts.get("capabilities")),
            domains: strings(opts.get("domains")),
            harness: text("harness"),
            model: opts.get("model").as_str().map(str::to_string),
            sandbox_kind: text("sandboxKind"),
            prompt_preparation: text("promptPreparation"),
            context: text("context"),
            engine: self.engine.clone(),
            turn_opener: self.turn_opener.clone(),
            policy: self.policy.clone(),
            machine: opts
                .get("machine")
                .truthy()
                .then(|| opts.get("machine").clone()),
            ..StartRequest::default()
        };
        let cancel = Cancel::new();
        let c = cancel.clone();
        let guarded = opts.get("guarded") == &JValue::Bool(true);
        linked(
            job.signal(),
            move || c.cancel(),
            || {
                self.executor
                    .run_turn(&run, &req, &text("label"), guarded, &cancel)
            },
        )
        .map(|_| ())
        .map_err(from_x)
    }
    fn release_run(&self, handle: driver::RunHandle) {
        if let Some(run) = self.run(handle) {
            self.executor.release_run(&run);
        }
    }
}

/// code-pipeline-verify.cjs over code-verify, with the workspace naming the commit to verify.
pub struct PipeVerify {
    pub adapter: Arc<code_verify::Adapter>,
    pub workspaces: Arc<code_workspace::Workspaces>,
}

impl driver::Verify for PipeVerify {
    fn available(&self) -> bool {
        self.adapter.available()
    }
    fn run(
        &self,
        req: &JValue,
        emit: &mut dyn FnMut(&str, JValue) -> Result<(), Fail>,
        signal: &Signal,
    ) -> Result<JValue, Fail> {
        let ws = self.workspaces.clone();
        let checkout = move |task: &str, sha: &str| match ws.verify_checkout(task, sha) {
            Ok(v) => Ok(v.get("source").as_str().unwrap_or("").to_string()),
            Err(e) => Err(code_verify::CheckoutError {
                code: e.code.map(str::to_string),
                message: Some(e.message),
            }),
        };
        let cancel = Cancel::new();
        let request = code_verify::Request {
            task_id: req.get("taskId").as_str().unwrap_or(""),
            repo: req.get("repo").as_str().unwrap_or(""),
            head_sha: req.get("headSha").as_str().unwrap_or(""),
            revision: req.get("revision").as_num().unwrap_or(f64::NAN),
            verify_checkout: &checkout,
            cancel: Some(&cancel),
        };
        // Node's emit throws into the verifier; the first failure is kept and thrown after.
        let mut thrown: Option<Fail> = None;
        let c = cancel.clone();
        let outcome = linked(
            signal,
            move || c.cancel(),
            || {
                self.adapter
                    .run(&request, &mut |e: &code_verify::Event<'_>| {
                        if thrown.is_none() {
                            thrown = emit(e.kind(), e.data()).err();
                        }
                    })
            },
        );
        match thrown {
            Some(f) => Err(f),
            None => Ok(outcome.to_json()),
        }
    }
}

/// The pipeline's flags (features.cjs), read when the driver asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    /// features.codeMerge.
    Merge,
    /// features.constrainedPlanDecoding (the audit write-up's and the Planner's).
    Constrain,
    /// features.executorGuard.
    Guard,
}

/// What the service hands the host's pipeline for one start (Node's `create({ jobs, workspaces,
/// harness, askApproval })`), each over the tenant's own store, worktrees, executor and cards.
pub struct Parts {
    pub jobs: Arc<dyn driver::Jobs>,
    pub workspaces: Arc<dyn driver::Workspaces>,
    pub harness: Arc<dyn driver::Harness>,
    pub approvals: Arc<dyn driver::Approvals>,
    /// The tenant's worktrees, for [`PipeVerify`].
    pub tree: Arc<code_workspace::Workspaces>,
}

/// core index.cjs's `pipeline: { enabled, create }`.
pub trait Setup: Send + Sync {
    /// features.codeHarness and features.codePipeline (a panic is false).
    fn enabled(&self) -> bool;
    /// `create(...)` for one start, with what the host resolved for it: the driver's dependencies,
    /// or `None` when this start cannot have a pipeline (refused as [`NOT_SET_UP`]).
    fn create(&self, parts: Parts, resolved: &crate::service::Resolved) -> Option<driver::Deps>;
    /// features.plannerReview (index.cjs's `codeReview.enabled()`), read once per direct start (a
    /// panic is off). Off unless the host says so.
    fn review_enabled(&self) -> bool {
        false
    }
    /// The reviewer of one direct start with the review on: `createPlannerReview` over this
    /// start's Code role engine ([`crate::review_gate::PlannerReview`] on [`EngineRoles`]).
    fn reviewer(
        &self,
        _resolved: &crate::service::Resolved,
    ) -> Arc<dyn crate::review_gate::Reviewer> {
        Arc::new(crate::review_gate::Unconfigured)
    }
}

/// Flags, engine key, log and clock.
pub struct PipeHost {
    pub flag: Arc<dyn Fn(Flag) -> bool + Send + Sync>,
    pub engine_key: Option<String>,
    pub log: Arc<dyn Fn(JValue) + Send + Sync>,
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
}

impl driver::Host for PipeHost {
    fn merge(&self) -> bool {
        (self.flag)(Flag::Merge)
    }
    fn constrain(&self) -> bool {
        (self.flag)(Flag::Constrain)
    }
    fn guard(&self) -> bool {
        (self.flag)(Flag::Guard)
    }
    fn plan_constrain(&self) -> bool {
        (self.flag)(Flag::Constrain)
    }
    fn engine_key(&self) -> Option<String> {
        self.engine_key.clone()
    }
    fn log(&self, entry: JValue) {
        (self.log)(entry);
    }
    fn now(&self) -> f64 {
        (self.now)()
    }
}

/// role-engine.cjs `pinModel` over [`role_engine::RoleEngine`], driven on one [`role_engine::Blocking`].
pub struct EngineRoles<D: role_engine::Deps + 'static> {
    pub engine: Arc<role_engine::RoleEngine<D>>,
    pub blocking: Arc<role_engine::Blocking>,
}

/// One pinned session's `call`.
struct EngineSession<D: role_engine::Deps + 'static> {
    session: role_engine::Session<D>,
    blocking: Arc<role_engine::Blocking>,
}

fn role_cancel(signal: &Signal) -> (role_engine::Cancel, Option<u64>) {
    let cancel = role_engine::Cancel::new();
    let c = cancel.clone();
    (cancel, signal.on_abort(Box::new(move || c.cancel())))
}

impl<D: role_engine::Deps + 'static> driver::Roles for EngineRoles<D> {
    fn pin_model(&self, req: &JValue, signal: &Signal) -> Result<Pin, Fail> {
        let (cancel, hook) = role_cancel(signal);
        let pin = role_engine::PinRequest {
            task_id: req.get("taskId").as_str().unwrap_or("").to_string(),
            model: req.get("model").as_str().map(str::to_string),
            thinking: req.get("thinking") == &JValue::Bool(true),
            roles: Some(strings(req.get("roles"))),
            cancel: Some(cancel),
        };
        let pinned = self.blocking.block_on(self.engine.pin_model(pin));
        if let Some(id) = hook {
            signal.off(id);
        }
        Ok(match pinned {
            Ok(session) => Pin::Pinned {
                model: s(&session.model),
                machine: session.machine.as_deref().map_or(JValue::Null, s),
                session: Arc::new(EngineSession {
                    session,
                    blocking: self.blocking.clone(),
                }),
            },
            Err(f) => Pin::Refused {
                reason: s(&f.reason),
            },
        })
    }
}

/// A review alone: `pinModel({ taskId })` (the pipeline's roles), with no signal, as Node's.
impl<D: role_engine::Deps + 'static> crate::review_gate::ReviewRoles for EngineRoles<D> {
    fn pin(&self, task_id: &str) -> Result<Arc<dyn driver::Session>, code_pipeline::RoleFail> {
        let pin = role_engine::PinRequest {
            task_id: task_id.to_string(),
            model: None,
            thinking: false,
            roles: None,
            cancel: None,
        };
        match self.blocking.block_on(self.engine.pin_model(pin)) {
            Ok(session) => Ok(Arc::new(EngineSession {
                session,
                blocking: self.blocking.clone(),
            })),
            Err(f) => Err(code_pipeline::RoleFail {
                code: s(&f.code),
                reason: s(&f.reason),
            }),
        }
    }
}

impl<D: role_engine::Deps + 'static> driver::Session for EngineSession<D> {
    fn call(&self, req: &JValue, signal: &Signal) -> Result<JValue, Fail> {
        let (cancel, hook) = role_cancel(signal);
        let num = |k: &str| req.get(k).as_num();
        let call = role_engine::CallRequest {
            role: req.get("role").as_str().unwrap_or("").to_string(),
            state: req.get("state").clone(),
            instructions: req.get("instructions").as_str().unwrap_or("").to_string(),
            schema: req.get("schema").clone(),
            constrain: req.get("constrain") == &JValue::Bool(true),
            schema_name: req.get("schemaName").as_str().map(str::to_string),
            max_tokens: num("maxTokens"),
            max_bytes: num("maxBytes"),
            cancel: Some(cancel),
        };
        let answer = self.blocking.block_on(self.session.call(call));
        if let Some(id) = hook {
            signal.off(id);
        }
        Ok(match answer {
            Ok(a) => a.to_json(),
            Err(f) => f.to_json(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn machine_key_accepts_key_string_and_target_object_only() {
        let pinned = "qa-m|http://127.0.0.1:8080|qa-code";
        assert_eq!(machine_key(&s(pinned)).as_deref(), Some(pinned));
        let obj = JValue::obj([
            (
                "machine",
                JValue::obj([("id", s("qa-m")), ("name", s("QA"))]),
            ),
            ("baseUrl", s("http://127.0.0.1:8080")),
            ("model", s("qa-code")),
        ]);
        assert_eq!(machine_key(&obj).as_deref(), Some(pinned));
        for bad in [
            JValue::Null,
            JValue::Undefined,
            JValue::Bool(true),
            s(""),
            JValue::Obj(Vec::new()),
            JValue::obj([("machine", JValue::obj([("id", s("qa-m"))]))]),
        ] {
            assert_eq!(machine_key(&bad), None, "{bad:?}");
        }
    }
}
