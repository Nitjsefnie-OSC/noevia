//! The Planner review of a direct Code task (`features.plannerReview`, core #519): code-harness.cjs
//! `start`'s `reviewed` / `reviewGate`, and the reviewer core index.cjs builds for it
//! (code-review.cjs `createPlannerReview` with the Code role engine, so a review alone pins the
//! task's model for that one task: `reviewInSession` without a session).
//!
//! The flag is read once per task, at its start, by the host ([`decide`]: a reader that panics is
//! off), and the reviewer travels with the start ([`crate::executor::StartRequest::review`]). Off,
//! a task runs exactly as it did without the gate. On, after the run has finished and its workspace
//! has been released (and its grant revoked), the gate reads the change, records
//! `review.requested`, asks the reviewer with the bounded state, records `review.completed` or
//! `review.failed`, and puts the `review_change` card in front of the person; only `approve` or
//! `approve_all` accepts, and a `timeout` or `aborted` card is "not accepted". The task's result
//! carries `review: { reviewed, verdict, accepted, decision, headSha }`. A run cancelled before or
//! during the review returns its result without one.
//!
//! A run that failed was never reviewed until noevia#4687. Now the review is offered when the agent's
//! turn failed (the model did not answer its last call, say) and the task's branch has a new commit:
//! the work may be done although the closing words are missing. The task still ends as `job.failed` with
//! the same sentence; the card and the reviewer are told of it (`Gate::failed`), and the answer is in
//! the failure's result. Never reviewed: a failed run without a commit, a stopped one, one the rules
//! ended, and one whose workspace or network was not given back cleanly (`Executor::review_failed`).
//! Accepting merges nothing here either.
//!
//! Where the host keeps questions in the journal ([`Approvals::park`], the service does), the card
//! waits there without a limit and without this run: the run ends, everything it held is given back,
//! and the answer, tomorrow or after a restart, writes the task's end ([`answered`]). For a run that
//! failed that end is still its failure, whose sentence waits with the card ([`failed`]).
//!
//! Pinned by `tests/fixtures/review-gate-node.v1.json`, recorded from core's own
//! `createCodeHarness` and `createPlannerReview` by `tools/gen-review-gate-fixtures.cjs` (the
//! sha256 of each source is in the fixture and in [`CODE_HARNESS_SHA256`] /
//! [`CODE_REVIEW_SHA256`]).
//!
//! Named differences from Node:
//! - The card's reason no longer says "The Planner’s verdict is advice." (noevia#4702): the page names one
//!   reviewer and says itself that the verdict is advice.
//! - The review of a failed run with a new commit, above. Node reviews no failed run.
//! - A task that left no change ends by itself as completed, with `review.failed` `no_change` and
//!   `review.decision` `none` in its result. Node puts a card with nothing on it in front of the person.
//! - A request that asks for its code to be run ([`asks_to_run`]) is checked against the runs the
//!   task reported (#3490): the reviewer is told them (`execution.runs`), and when no command ran
//!   successfully, a verdict of `approve` becomes `request_changes` with a finding that says the
//!   result was not verified by running it. Node approves on the diff alone. Other requests are
//!   reviewed exactly as Node reviews them.
//! - The reviewer's deadline covers the pin and the call as Node's does, but a pin still under way
//!   when it passes is waited for (Node's pin takes no signal either; its answer is then refused
//!   as `timeout`, as Node refuses it).
//! - A host with the flag on but no Code role engine for this start (a core that gives no `role`
//!   fact) reviews with [`Unconfigured`]: Node's own answer for a reviewer with neither a provider
//!   nor a role engine ("No reviewer model is configured on this server."), so the card says why.
//! - A reviewer the host cannot build for this start (its `make` panics, or the front cannot set up
//!   its HTTP client) reviews with [`Unreachable`]: Node builds its reviewer once at boot and has no
//!   such failure; the nearest Node answer is the one for a review whose role engine throws
//!   (code-review.cjs `reviewInSession`'s catch: `error`, "The reviewer could not be reached."),
//!   which is what the card then says, rather than claiming no reviewer is configured.

use crate::executor::{Approvals, Fail, Jobs};
use crate::session::Ended;
use code_acp::Cancel;
use code_pipeline::driver::{Deadline, Session, Signal};
use code_pipeline::review::{review_pin_code, REVIEW_ACTION, REVIEW_CANCELLED_BEFORE};
use code_pipeline::review::{review_timeout_reason, DEFAULT_DEADLINE_MS};
use code_pipeline::sessions::{review_in_session, verdict_value};
use code_pipeline::{Finding, RoleFail, Verdict, MAX_FINDINGS};
use js_json::{to_js_string, wtf16, JValue};
use std::sync::Arc;

/// sha256 of the `server/code-harness.cjs` (its `reviewGate`) the fixture was recorded from.
pub const CODE_HARNESS_SHA256: &str =
    "ec017f978fbe11b4905e7964f5959a251db362de6f41b29c8a13d66cb03f6fe6";
/// sha256 of the `server/code-review.cjs` (`createPlannerReview`) the fixture was recorded from.
pub const CODE_REVIEW_SHA256: &str =
    "4cc944fdffd5d7c374257d8b301252ec947ac1fb729006c53895fe0db293287f";

/// What `review()` answers: the verdict and whether it was `corrected`, or `{ code, reason }`.
pub type Outcome = Result<(Verdict, bool), RoleFail>;

/// code-review.cjs's `review({ state, signal })`: never panics into the task, never accepts.
pub trait Reviewer: Send + Sync {
    fn review(&self, state: &JValue, signal: &Signal) -> Outcome;
}

/// role-engine.cjs `pinModel({ taskId })` for one review: the pinned session, or the pin's
/// `{ code, reason }`.
pub trait ReviewRoles: Send + Sync {
    fn pin(&self, task_id: &str) -> Result<Arc<dyn Session>, RoleFail>;
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

/// `createPlannerReview({ roleEngine, log, deadlineMs })`'s `review` without a session.
pub struct PlannerReview {
    pub roles: Arc<dyn ReviewRoles>,
    pub deadline_ms: u64,
    pub log: Arc<dyn Fn(JValue) + Send + Sync>,
}

impl PlannerReview {
    /// With Node's deadline (`DEFAULT_DEADLINE_MS`).
    pub fn new(roles: Arc<dyn ReviewRoles>, log: Arc<dyn Fn(JValue) + Send + Sync>) -> Self {
        PlannerReview {
            roles,
            deadline_ms: DEFAULT_DEADLINE_MS,
            log,
        }
    }
}

impl Reviewer for PlannerReview {
    fn review(&self, state: &JValue, signal: &Signal) -> Outcome {
        if signal.is_aborted() {
            return Err(REVIEW_CANCELLED_BEFORE.into());
        }
        // One deadline for the pin and the call, as Node's one timer.
        let deadline = Deadline::start(signal, self.deadline_ms);
        let task_id = state.get("taskId").as_str().unwrap_or("");
        let out = match self.roles.pin(task_id) {
            Err(f) => {
                (self.log)(JValue::obj([
                    ("event", s("code.review_failed")),
                    ("code", f.code.clone()),
                ]));
                let code = match f.code.as_str() {
                    Some(c) => s(review_pin_code(c)),
                    None => f.code,
                };
                return Err(RoleFail {
                    code,
                    reason: f.reason,
                });
            }
            Ok(session) => review_in_session(
                &*session,
                state,
                &deadline.signal,
                self.deadline_ms,
                &*self.log,
            ),
        };
        if deadline.finish() {
            return Err(RoleFail {
                code: s("timeout"),
                reason: s(&review_timeout_reason(self.deadline_ms)),
            });
        }
        out
    }
}

/// A reviewer with neither a provider nor a role engine (code-review.cjs's `unavailable`).
pub struct Unconfigured;

impl Reviewer for Unconfigured {
    fn review(&self, _state: &JValue, _signal: &Signal) -> Outcome {
        Err(RoleFail {
            code: s("unavailable"),
            reason: s("No reviewer model is configured on this server."),
        })
    }
}

/// A reviewer that could not be built for this start: code-review.cjs's answer for a role engine
/// that throws.
pub struct Unreachable;

impl Reviewer for Unreachable {
    fn review(&self, _state: &JValue, _signal: &Signal) -> Outcome {
        Err(RoleFail {
            code: s("error"),
            reason: s("The reviewer could not be reached."),
        })
    }
}

/// The review decided once for a start: `enabled` (features.plannerReview; a panic is off), then
/// `make` for the reviewer (a panic is [`Unreachable`]).
pub fn decide(
    enabled: &dyn Fn() -> bool,
    make: &dyn Fn() -> Arc<dyn Reviewer>,
) -> Option<Arc<dyn Reviewer>> {
    let on = std::panic::catch_unwind(std::panic::AssertUnwindSafe(enabled)).unwrap_or(false);
    if !on {
        return None;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(make))
        .ok()
        .or_else(|| Some(Arc::new(Unreachable)))
}

/// Words that ask for the code to be run (#3490), in the languages the app speaks. Matched as
/// whole words, case-insensitively; a request with none of them is reviewed as before.
const RUN_WORDS: &[&str] = &[
    "run",
    "rerun",
    "re-run",
    "execute",
    "exec",
    "ausführen",
    "exécute",
    "exécuter",
    "ejecuta",
    "ejecutar",
    "ejecútalo",
    "esegui",
    "eseguire",
    "eseguilo",
    "executa",
    "executar",
    "rodar",
    "uitvoeren",
    "kör",
    "kjør",
];

/// Whether the person's request asks for the code to be run (#3490).
pub fn asks_to_run(request: &str) -> bool {
    request
        .to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '-'))
        .any(|w| RUN_WORDS.contains(&w))
}

/// The commands the run reported (`meta.commands`, one per exit code) and how many of them failed.
fn command_runs(result: &JValue) -> (u64, u64) {
    let n = |k: &str| match result.get("meta").get(k) {
        JValue::Num(v) if v.is_finite() && *v >= 0.0 => *v as u64,
        _ => 0,
    };
    let commands = n("commands");
    (commands, n("failedCommands").min(commands))
}

/// #3490: a request that asked for its code to be run, where no command ran successfully, is not
/// approved: the verdict gets a finding saying so and `approve` becomes `request_changes`. `None`
/// when the runs back the verdict (or the request did not ask for one).
fn unverified_run(
    asked: bool,
    commands: u64,
    failed: u64,
    capabilities: &[String],
) -> Option<String> {
    if !asked || commands > failed {
        return None;
    }
    Some(if !capabilities.iter().any(|c| c == "execute_command") {
        "The request asks for the code to be run, but this task was not allowed to run commands, so the result was not verified by running it.".to_string()
    } else if commands == 0 {
        "The request asks for the code to be run, but this task reported no command run, so the result was not verified by running it.".to_string()
    } else {
        format!("The request asks for the code to be run, but every command that ran failed ({failed} of {commands}), so the result was not verified by running it.")
    })
}

/// A log entry's own keys (the executor puts `at` and `taskId` first).
pub(crate) type Entry<'k> = Vec<(&'k str, JValue)>;

/// What the gate is given about the task.
pub(crate) struct Gate<'a> {
    pub task_id: &'a str,
    pub jobs: &'a dyn Jobs,
    pub workspaces: &'a code_workspace::Workspaces,
    pub approvals: &'a dyn Approvals,
    pub log: &'a dyn for<'k> Fn(Entry<'k>),
    pub reviewer: &'a dyn Reviewer,
    pub prompt: &'a str,
    pub tenant_id: Option<&'a str>,
    pub capabilities: &'a [String],
    pub branch: JValue,
    pub base_sha: JValue,
    /// `handle.released?.headSha ?? null`.
    pub head_sha: JValue,
    pub engine_key: Option<String>,
    pub grant_token: JValue,
    /// What the run failed with, when it did not finish.
    pub failed: Option<Failure<'a>>,
    pub cancel: &'a Arc<Cancel>,
}

/// What a run failed with: the recorded error, which can be raw text, and the id of its cause where the run
/// knew better. The error itself goes nowhere but into the journal's own note and the task's end.
#[derive(Clone, Copy)]
pub(crate) struct Failure<'a> {
    pub error: &'a str,
    pub cause: Option<&'a str>,
}

/// What the gate leaves the run with.
pub(crate) enum Gated {
    Done(JValue),
    /// The card's row for the journal, where it waits without this run ([`answered`] ends it).
    Waits(JValue),
}

/// code-workspace's word for a task that left no change.
const NO_CHANGE: &str = "no_change";
/// The `decision` of a task that had nothing to accept: nobody was asked.
const NOTHING_ASKED: &str = "none";

/// The `parked.kind` of a finished change that waits for a yes or a no.
pub(crate) const PARKED_REVIEW: &str = "review";

/// Only the person's own yes accepts.
fn with_review(
    result: JValue,
    reviewed: JValue,
    verdict: JValue,
    head: JValue,
    answer: &str,
) -> JValue {
    let mut out = match result {
        JValue::Obj(items) => items,
        _ => Vec::new(),
    };
    let accepted = answer == "approve" || answer == "approve_all";
    wtf16::set(
        &mut out,
        "review",
        JValue::obj([
            ("reviewed", reviewed),
            ("verdict", verdict),
            ("accepted", JValue::Bool(accepted)),
            ("decision", s(answer)),
            ("headSha", head),
        ]),
    );
    JValue::Obj(out)
}

/// The task's result once a parked card (its `parked` note) is answered.
pub(crate) fn answered(note: &JValue, answer: &str) -> JValue {
    with_review(
        note.get("result").clone(),
        note.get("reviewed").clone(),
        note.get("verdict").clone(),
        note.get("headSha").clone(),
        answer,
    )
}

/// The sentence the run of a parked card failed with: whatever the answer, the task then ends as failed.
pub(crate) fn failed(note: &JValue) -> Option<&str> {
    note.get("failed").as_str()
}

/// `runSummary(result)`.
fn run_summary(result: &JValue) -> String {
    let n = |k: &str| match result.get(k) {
        JValue::Num(v) if v.is_finite() && v.fract() == 0.0 => {
            to_js_string(&JValue::Num(*v)).unwrap_or_else(|_| "0".into())
        }
        _ => "0".into(),
    };
    format!(
        "{} tool calls; {} allowed, {} declined by the person, {} refused by noevia.",
        n("tools"),
        n("allowed"),
        n("refused"),
        n("denied")
    )
}

fn paths(change: &JValue) -> Vec<JValue> {
    match change.get("files") {
        JValue::Arr(files) => files.iter().map(|f| f.get("path").clone()).collect(),
        _ => Vec::new(),
    }
}

impl Gate<'_> {
    fn event(&self, kind: &str, data: JValue) -> Result<(), Fail> {
        self.jobs.append(self.task_id, kind, data)
    }

    /// `reviewGate(ctx, result)`: the result with its `review`, or as it was when the task was
    /// cancelled meanwhile.
    pub(crate) fn run(&self, result: JValue) -> Result<Gated, Fail> {
        let shas = || {
            vec![
                ("baseSha".to_string(), self.base_sha.clone()),
                ("headSha".to_string(), self.head_sha.clone()),
            ]
        };
        // Whether `files` is not all of them (noevia#4607): the list ends at 200, and a change that
        // could not be read has none. A task that committed nothing really changed none.
        // Only this is said of the failure, to the person and to the reviewer (noevia#4701).
        let told = self
            .failed
            .map(|f| server_projects::task_failure::told(f.error, f.cause));
        let files_cut;
        let (change, mut outcome) = match self.workspaces.change(self.task_id, 200) {
            Ok(c) => {
                files_cut = *c.get("truncated") != JValue::Bool(false);
                (Some(c), None)
            }
            Err(e) => {
                files_cut = e.code != Some(NO_CHANGE);
                // One that says nothing of itself is not taken for "no change": then he is asked.
                // Without a code it is the system's own text, which nobody is shown.
                let coded = e.code.filter(|c| !c.is_empty());
                let code = coded.unwrap_or("unreadable");
                let reason = if coded.is_none() || e.message.is_empty() {
                    "The change could not be read."
                } else {
                    &e.message
                };
                let fail = RoleFail {
                    code: s(code),
                    reason: s(&wtf16::slice(reason, 300)),
                };
                (None, Some(Err(fail)))
            }
        };
        // Commits that take each other back leave nothing either.
        if change.as_ref().is_some_and(|c| paths(c).is_empty()) && !files_cut {
            outcome = Some(Err(RoleFail {
                code: s(NO_CHANGE),
                reason: s(
                    "What the task changed was taken back again, so there is nothing to review.",
                ),
            }));
        }
        let nothing = matches!(&outcome, Some(Err(f)) if f.code.as_str() == Some(NO_CHANGE));
        let files = change.as_ref().map(paths);
        let asked = asks_to_run(self.prompt);
        let (commands, failed) = command_runs(&result);
        let mut requested = shas();
        let count = files
            .as_ref()
            .map_or(JValue::Null, |f| JValue::Num(f.len() as f64));
        requested.push(("files".into(), count));
        self.event("review.requested", JValue::Obj(requested))?;
        // The task's signal, for the reviewer and the card.
        let signal = Signal::new();
        let ended = Arc::new(Ended::default());
        {
            let (signal, ended) = (signal.clone(), ended.clone());
            self.cancel.on_cancel(Box::new(move || {
                signal.abort();
                ended.end();
            }));
        }
        if let (None, Some(change)) = (&outcome, &change) {
            let job = self.jobs.get(self.task_id).unwrap_or(JValue::Null);
            let plan = match job.get("plan").get("subQuestions") {
                JValue::Arr(steps) if !steps.is_empty() => JValue::obj([(
                    "steps",
                    JValue::Arr(
                        steps
                            .iter()
                            .map(|e| JValue::obj([("do", e.clone())]))
                            .collect(),
                    ),
                )]),
                _ => JValue::Undefined,
            };
            let changed = JValue::Arr(files.clone().unwrap_or_default());
            let mut summary = run_summary(&result);
            if let Some((why, _)) = &told {
                summary.push_str(&format!(" The run did not finish: {why}"));
            }
            let mut execution = vec![
                ("headSha".to_string(), self.head_sha.clone()),
                ("changedFiles".to_string(), changed),
                ("summary".to_string(), s(&summary)),
            ];
            if asked {
                // What the reviewer needs to judge a request to run the code (#3490).
                execution.push((
                    "runs".to_string(),
                    JValue::obj([
                        ("commands", JValue::Num(commands as f64)),
                        ("failed", JValue::Num(failed as f64)),
                        ("succeeded", JValue::Num((commands - failed) as f64)),
                    ]),
                ));
            }
            let state = JValue::obj([
                ("taskId", s(self.task_id)),
                ("tenantId", self.tenant_id.map_or(JValue::Null, s)),
                ("request", s(self.prompt)),
                (
                    "capabilities",
                    JValue::Arr(self.capabilities.iter().map(|c| s(c)).collect()),
                ),
                ("plan", plan),
                ("execution", JValue::Obj(execution)),
                ("change", change.clone()),
                (
                    "credentials",
                    self.engine_key
                        .as_deref()
                        .filter(|k| !k.is_empty())
                        .map_or(JValue::Undefined, |k| JValue::obj([("engine", s(k))])),
                ),
                (
                    "tokens",
                    if self.grant_token.truthy() {
                        JValue::Arr(vec![self.grant_token.clone()])
                    } else {
                        JValue::Undefined
                    },
                ),
            ]);
            let reviewer = self.reviewer;
            let answered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                reviewer.review(&state, &signal)
            }));
            outcome = Some(answered.unwrap_or_else(|_| {
                Err(RoleFail {
                    code: s("error"),
                    reason: s("The reviewer could not be reached."),
                })
            }));
        }
        if self.cancel.is_cancelled() {
            return Ok(Gated::Done(result));
        }
        let outcome = outcome.unwrap_or_else(|| {
            Err(RoleFail {
                code: s("error"),
                reason: s("The reviewer could not be reached."),
            })
        });
        let outcome = match outcome {
            Ok((mut verdict, corrected)) => {
                if let Some(message) = unverified_run(asked, commands, failed, self.capabilities) {
                    add_unverified_finding(&mut verdict, &message);
                    (self.log)(vec![
                        ("event", s("code.review_unverified_run")),
                        ("commands", JValue::Num(commands as f64)),
                        ("failed", JValue::Num(failed as f64)),
                    ]);
                }
                Ok((verdict, corrected))
            }
            other => other,
        };
        let reviewed = outcome.is_ok();
        let reason = match &outcome {
            Ok((verdict, corrected)) => {
                let mut data = shas();
                if let JValue::Obj(items) = verdict_value(verdict) {
                    for (k, v) in items {
                        wtf16::set(&mut data, &k, v);
                    }
                }
                wtf16::set(&mut data, "corrected", JValue::Bool(*corrected));
                self.event("review.completed", JValue::Obj(data))?;
                "Accepting records this reviewed head as accepted; nothing is merged automatically."
                    .to_string()
            }
            Err(f) => {
                let mut data = shas();
                data.push(("code".into(), f.code.clone()));
                data.push(("reason".into(), f.reason.clone()));
                self.event("review.failed", JValue::Obj(data))?;
                format!(
                    "Not reviewed: {} Review the change on its branch yourself before accepting it.",
                    to_js_string(&f.reason).unwrap_or_default()
                )
            }
        };
        let reason = match &told {
            Some((why, _)) => format!(
                "The task did not finish: {why} What it saved before that is on its branch. {reason}"
            ),
            None => reason,
        };
        if nothing {
            // Nothing was changed (he declined it all, say): there is nothing to ask, so the task ends
            // here and holds up nobody. The review on file says why.
            return Ok(Gated::Done(with_review(
                result,
                JValue::Bool(false),
                JValue::Null,
                self.head_sha.clone(),
                NOTHING_ASKED,
            )));
        }
        let recorded = self
            .jobs
            .get(self.task_id)
            .map(|j| j.get("review").clone())
            .filter(JValue::truthy)
            .unwrap_or(JValue::Null);
        let files = JValue::Arr(files.unwrap_or_default());
        let first: Vec<JValue> = match &files {
            JValue::Arr(f) => f.iter().take(50).cloned().collect(),
            _ => Vec::new(),
        };
        let mut request = vec![
            ("taskId", s(self.task_id)),
            ("action", s(REVIEW_ACTION)),
            ("title", s("Accept this change")),
            ("kind", s("review")),
            ("command", s("")),
            ("paths", JValue::Arr(first)),
            ("reason", s(&reason)),
            (
                "arguments",
                JValue::obj([
                    ("branch", self.branch.clone()),
                    ("baseSha", self.base_sha.clone()),
                    ("headSha", self.head_sha.clone()),
                    ("files", files),
                ]),
            ),
            ("diff", JValue::Null),
            ("review", recorded),
            ("filesCut", JValue::Bool(files_cut)),
        ];
        // The same as in the task's own answer once it has ended.
        request.extend(told.map(|(_, failure)| ("failure", failure)));
        let request = JValue::obj(request);
        let verdict = match &outcome {
            Ok((v, _)) => s(v.verdict),
            Err(_) => JValue::Null,
        };
        // The work is done and given back: nothing has to stay alive for the answer.
        if let (Some(id), JValue::Obj(mut row)) = (self.approvals.park(), request.clone()) {
            let note = JValue::obj([
                ("id", s(&id)),
                ("kind", s(PARKED_REVIEW)),
                ("failed", self.failed.map_or(JValue::Null, |f| s(f.error))),
                (
                    "cause",
                    self.failed.and_then(|f| f.cause).map_or(JValue::Null, s),
                ),
                ("reviewed", JValue::Bool(reviewed)),
                ("verdict", verdict),
                ("headSha", self.head_sha.clone()),
                ("result", result),
            ]);
            row.push(("parked".into(), note));
            return Ok(Gated::Waits(JValue::Obj(row)));
        }
        self.event("approval.requested", request.clone())?;
        let answer = self.approvals.ask(&request, &ended);
        self.event(
            "approval.decided",
            JValue::obj([("decision", s(&answer)), ("action", s(REVIEW_ACTION))]),
        )?;
        (self.log)(vec![
            ("event", s("code.review_decided")),
            ("decision", s(&answer)),
            ("reviewed", JValue::Bool(reviewed)),
        ]);
        Ok(Gated::Done(with_review(
            result,
            JValue::Bool(reviewed),
            verdict,
            self.head_sha.clone(),
            &answer,
        )))
    }
}

/// Adds the "not verified by running it" finding and turns `approve` into `request_changes`.
/// A verdict holds at most `MAX_FINDINGS` findings (a stored review with more does not read back),
/// so when the reviewer already returned that many, the least severe one (the last of the lowest
/// severity) makes room for this one.
fn add_unverified_finding(verdict: &mut Verdict, message: &str) {
    if verdict.findings.len() >= MAX_FINDINGS {
        let rank = |s: &str| match s {
            "blocker" => 0,
            "major" => 1,
            "minor" => 2,
            _ => 3,
        };
        // `max_by_key` keeps the last of equal keys: the last of the least severe findings.
        if let Some(worst) = verdict
            .findings
            .iter()
            .enumerate()
            .max_by_key(|(_, f)| rank(f.severity))
            .map(|(i, _)| i)
        {
            verdict.findings.remove(worst);
        }
        verdict.findings.truncate(MAX_FINDINGS - 1);
    }
    verdict.findings.push(Finding {
        severity: "major",
        file: None,
        message: message.encode_utf16().collect(),
    });
    if verdict.verdict == "approve" {
        verdict.verdict = "request_changes";
    }
}

#[cfg(test)]
mod unverified_tests {
    use super::*;

    fn finding(severity: &'static str, m: &str) -> Finding {
        Finding {
            severity,
            file: None,
            message: m.encode_utf16().collect(),
        }
    }

    #[test]
    fn a_full_verdict_stays_within_the_limit_and_drops_the_least_severe_finding() {
        let mut findings: Vec<Finding> = (0..MAX_FINDINGS - 1)
            .map(|i| finding("major", &format!("m{i}")))
            .collect();
        findings.insert(3, finding("note", "the note"));
        let mut verdict = Verdict {
            verdict: "approve",
            summary: "ok".encode_utf16().collect(),
            findings,
        };
        assert_eq!(verdict.findings.len(), MAX_FINDINGS);
        add_unverified_finding(&mut verdict, "not verified by running it");
        assert_eq!(verdict.findings.len(), MAX_FINDINGS);
        assert_eq!(verdict.verdict, "request_changes");
        let texts: Vec<String> = verdict
            .findings
            .iter()
            .map(|f| String::from_utf16_lossy(&f.message))
            .collect();
        assert!(!texts.iter().any(|t| t == "the note"), "{texts:?}");
        assert_eq!(
            texts.last().map(String::as_str),
            Some("not verified by running it")
        );
    }

    #[test]
    fn a_short_verdict_keeps_every_finding() {
        let mut verdict = Verdict {
            verdict: "approve",
            summary: Vec::new(),
            findings: vec![finding("minor", "a")],
        };
        add_unverified_finding(&mut verdict, "x");
        assert_eq!(verdict.findings.len(), 2);
        assert_eq!(verdict.verdict, "request_changes");
    }
}
