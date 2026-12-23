//! Native workflows (crates/server-workflows) wired to this server: the local model engine, the
//! public-only web client, a status check and the Noevia feed. Only with
//! `NOEVIA_FEATURE_NATIVE_WORKFLOWS`.
//!
//! A model step uses the chat model that is already loaded, on this machine's engine, and never
//! loads or swaps one. Model calls run one at a time and, like agent runs, only while no chat or
//! Diary turn is being answered. Nothing here reads the Diary, the brain, mail or files.
//!
//! A switched-on workflow also runs by itself: on its schedule (looked at every 20 s; a time
//! missed by more than an hour is not made up) and through its webhook, both only while its
//! owner is still an active administrator.
//!
//! One front runs workflows: the one holding the `UI_DATA_DIR/workflows.lock` flock, taken for as
//! long as the process lives. Only it marks unfinished runs `interrupted` and starts new ones, so
//! a front starting during a cutover never touches the old front's live run.

mod draft;

pub use draft::NoDraft;

use crate::agents_runner::{pick_model, Engine, RouterEngine};
use crate::identity::now_ms;
use crate::mcp_egress::Egress;
use serde_json::{json, Value};
use server_workflows::definition::Method;
use server_workflows::runner::{self, BoxFut, Ports, StepError};
use server_workflows::store::{Store, Workflow};
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

/// The lock file the one front that runs workflows holds.
pub const LOCK_FILE: &str = "workflows.lock";
/// Runs that execute at once; the rest wait as `queued`.
const RUN_SLOTS: usize = 2;
/// The trigger of a run that a webhook call started.
pub(crate) const BY_WEBHOOK: &str = "webhook";
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_CAP: usize = 2 * 1024 * 1024;
const TICK: Duration = Duration::from_secs(20);
/// A scheduled time later than this (Noevia was down) is skipped, not made up.
const LATE_MS: i64 = 60 * 60 * 1000;
const HOOK_PER_MINUTE: u64 = 10;
/// Across every webhook: how many refused calls a minute get a plain 404 before 429.
const HOOK_FAILURES_PER_MINUTE: u64 = 30;
/// Webhook calls whose secret is being checked at once: what bad calls can load the server with.
const HOOK_CHECKS: usize = 4;
/// How many more calls may wait for a check, first come first served, and for how long. Bad calls
/// are checked in milliseconds, so the real caller gets a turn instead of being turned away.
const HOOK_WAITERS: usize = 64;
const HOOK_WAIT: Duration = Duration::from_secs(2);
/// The runner's step limit is what ends a slow answer; this is only the client's ceiling.
const MODEL_TIMEOUT: Duration = Duration::from_secs(600);

/// Why a run did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotFound,
    /// This workflow already has a run going.
    Busy,
    /// Another front still holds the workflows (a release is swapping over).
    Starting,
    Invalid(String),
    Store,
}

/// Whether a person may still have workflows run for them.
pub type MayRun = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Why a webhook call got nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookRefusal {
    /// No such webhook or the wrong secret; the caller is told no more than that.
    Unknown,
    TooMany,
    Unavailable,
}

/// The first time after `now` that a schedule fires.
pub fn next_after(cron: &str, zone: &str, now: i64) -> Option<i64> {
    let rule = agent_schedule::Cron::parse(cron).ok()?;
    agent_schedule::next_run(&rule, agent_schedule::parse_zone(zone)?, now)
}

pub struct Service {
    pub store: Arc<Store>,
    engine: Option<Arc<dyn Engine>>,
    egress: Arc<Egress>,
    /// The agents service: model steps make its background runs step aside, and notes go to its feed.
    agents: Option<Arc<crate::agents_runner::Service>>,
    cancels: Mutex<HashMap<String, watch::Sender<bool>>>,
    slots: Semaphore,
    /// One model call at a time across every workflow.
    model_turn: Semaphore,
    /// One draft or dry run at a time: someone is waiting on the answer.
    drafting: Semaphore,
    /// Known to this process only: a save must carry what this server showed.
    seal: String,
    lock_path: PathBuf,
    lock: Mutex<Option<File>>,
    may_run: MayRun,
    hook_checks: Arc<Semaphore>,
    /// Places for calls being checked or waiting to be.
    hook_places: Arc<Semaphore>,
    hook_rate: Mutex<server_account::rate::RateLimiter>,
    egress_source: std::sync::OnceLock<Arc<crate::egress::TaintSource>>,
}

impl Service {
    /// `None` when the switch is off, there is no data directory or the store cannot be opened.
    pub fn from_config(
        config: &crate::config::Config,
        agents: Option<Arc<crate::agents_runner::Service>>,
        identity: Arc<crate::identity::IdentityLayer>,
    ) -> Option<Arc<Service>> {
        if !config.native_workflows {
            return None;
        }
        let dir = config.data_dir.as_deref()?;
        let store = match Store::open(dir) {
            Ok(s) => Arc::new(s),
            Err(e) => {
                eprintln!("[flows] store unavailable: {e}");
                return None;
            }
        };
        let engine: Option<Arc<dyn Engine>> = config.maint.router.clone().map(|router| {
            Arc::new(RouterEngine {
                router,
                maint: Arc::clone(&config.maint),
            }) as Arc<dyn Engine>
        });
        let may_run: MayRun = Arc::new(move |user: &str| {
            identity
                .store_blocking()
                .ok()
                .and_then(|store| {
                    store
                        .read(|r| {
                            r.row(
                                "SELECT 1 FROM users WHERE id=?1 AND role='admin' AND disabled_at IS NULL",
                                [user],
                                |_| Ok(()),
                            )
                        })
                        .ok()
                })
                .flatten()
                .is_some()
        });
        let svc = Self::new(store, dir, engine, Egress::new(false)?, agents, may_run);
        if !svc.leads() {
            eprintln!("[flows] another front runs workflows; waiting for it to stop");
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(&svc);
            handle.spawn(async move {
                let mut every = tokio::time::interval(TICK);
                loop {
                    every.tick().await;
                    let Some(svc) = weak.upgrade() else { break };
                    let _ = tokio::task::spawn_blocking(move || svc.tick(now_ms())).await;
                }
            });
        }
        Some(svc)
    }

    pub fn new(
        store: Arc<Store>,
        dir: &Path,
        engine: Option<Arc<dyn Engine>>,
        egress: Arc<Egress>,
        agents: Option<Arc<crate::agents_runner::Service>>,
        may_run: MayRun,
    ) -> Arc<Service> {
        Arc::new(Service {
            store,
            engine,
            egress,
            agents,
            cancels: Mutex::new(HashMap::new()),
            slots: Semaphore::new(RUN_SLOTS),
            model_turn: Semaphore::new(1),
            drafting: Semaphore::new(1),
            seal: server_workflows::store::new_secret(),
            lock_path: dir.join(LOCK_FILE),
            lock: Mutex::new(None),
            may_run,
            hook_checks: Arc::new(Semaphore::new(HOOK_CHECKS)),
            hook_places: Arc::new(Semaphore::new(HOOK_CHECKS + HOOK_WAITERS)),
            hook_rate: Mutex::new(server_account::rate::RateLimiter::new(now_ms())),
            egress_source: std::sync::OnceLock::new(),
        })
    }

    pub fn set_egress_source(&self, source: Arc<crate::egress::TaintSource>) {
        let _ = self.egress_source.set(source);
    }

    /// Starts every schedule that has come due. Blocking (SQLite); call inside the runtime.
    pub fn tick(self: &Arc<Self>, now: i64) {
        if !self.leads() {
            return;
        }
        let due = match self.store.due(now) {
            Ok(due) => due,
            Err(e) => {
                eprintln!("[flows] schedules: {e}");
                return;
            }
        };
        for d in due {
            // Moved on first: whatever happens next, this time does not fire again.
            let next = next_after(&d.cron, &d.zone, now);
            if !matches!(self.store.claim(&d.id, d.at, next), Ok(true)) {
                continue;
            }
            let skipped = if now.saturating_sub(d.at) > LATE_MS {
                Some("missed")
            } else if !(self.may_run)(&d.user) {
                Some("not_allowed")
            } else {
                match self.store.get(&d.user, &d.id) {
                    Ok(Some(workflow)) => self
                        .start(
                            &d.user,
                            workflow,
                            "schedule",
                            &HashMap::new(),
                            Some(&d.zone),
                        )
                        .err()
                        .map(|why| match why {
                            Refusal::Busy => "still_running",
                            _ => "refused",
                        }),
                    _ => Some("unreadable"),
                }
            };
            match skipped {
                Some(why) => eprintln!("[flows] schedule of {} skipped: {why}", d.id),
                None => eprintln!("[audit] flows.scheduled user_id={} id={}", d.user, d.id),
            }
        }
    }

    /// A turn to check one call's secret, waiting a moment for one. `None` when too many calls
    /// are already waiting or no turn came in time.
    pub async fn hook_slot(&self) -> Option<(OwnedSemaphorePermit, OwnedSemaphorePermit)> {
        let place = Arc::clone(&self.hook_places).try_acquire_owned().ok()?;
        let turn = Arc::clone(&self.hook_checks).acquire_owned();
        let turn = tokio::time::timeout(HOOK_WAIT, turn).await.ok()?.ok()?;
        Some((place, turn))
    }

    /// Whose workflow this webhook call may run: the secret is compared in constant time, and
    /// both refusals and runs are rate limited. Blocking (SQLite).
    pub fn check_hook(&self, id: &str, secret: &str, now: i64) -> Result<String, HookRefusal> {
        let hook = self.store.hook(id).map_err(|_| HookRefusal::Unavailable)?;
        let digest = server_auth::js::digest(secret);
        // An unknown id costs the same comparison as a known one.
        let expected = hook.as_ref().map_or("", |h| h.hash.as_str());
        let matches = server_auth::js::ct_eq(&digest, expected);
        let user = hook
            .filter(|h| matches && (self.may_run)(&h.user))
            .map(|h| h.user);
        let mut rate = self
            .hook_rate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match user {
            None if rate.limited("refused", HOOK_FAILURES_PER_MINUTE, 60_000, now) => {
                Err(HookRefusal::TooMany)
            }
            None => Err(HookRefusal::Unknown),
            Some(_) if rate.limited(id, HOOK_PER_MINUTE, 60_000, now) => Err(HookRefusal::TooMany),
            Some(user) => Ok(user),
        }
    }

    /// Whether this front runs workflows. It takes the lock when it is free and only then marks
    /// the runs a stopped front left unfinished; until then it starts nothing.
    pub fn leads(&self) -> bool {
        let mut held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_some() {
            return true;
        }
        let Some(file) = try_lock(&self.lock_path) else {
            return false;
        };
        match self.store.recover(now_ms()) {
            Ok(0) => {}
            Ok(n) => eprintln!("[flows] {n} unfinished runs marked interrupted"),
            Err(e) => {
                eprintln!("[flows] recover failed: {e}");
                return false;
            }
        }
        *held = Some(file);
        true
    }

    /// Whether this workflow has a run that only the other front can stop.
    pub fn runs_elsewhere(&self, user: &str, workflow_id: &str) -> bool {
        !self.leads()
            && self
                .store
                .runs(user, Some(workflow_id), 1)
                .unwrap_or_default()
                .first()
                .is_some_and(|r| r.state == "queued" || r.state == "running")
    }

    fn cancels(&self) -> MutexGuard<'_, HashMap<String, watch::Sender<bool>>> {
        self.cancels.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a run and starts it in the background. Call from inside the runtime. `trigger`: who started
    /// it (`manual`, `schedule`, [`BY_WEBHOOK`]).
    pub fn start(
        self: &Arc<Self>,
        user: &str,
        workflow: Workflow,
        trigger: &str,
        given: &HashMap<String, String>,
        timezone: Option<&str>,
    ) -> Result<String, Refusal> {
        workflow
            .definition
            .check()
            .map_err(|e| Refusal::Invalid(e.0))?;
        let inputs =
            runner::inputs_for(&workflow.definition, given).map_err(|e| Refusal::Invalid(e.0))?;
        let input_json = serde_json::to_string(&inputs).map_err(|_| Refusal::Store)?;
        if !self.leads() {
            return Err(Refusal::Starting);
        }
        let run_id = self
            .store
            .create_run(user, &workflow.id, trigger, &input_json, now_ms())
            .map_err(|_| Refusal::Store)?
            .ok_or(Refusal::Busy)?;
        let (stop, cancel) = watch::channel(false);
        self.cancels().insert(run_id.clone(), stop);
        let today = today(now_ms(), timezone);
        let svc = Arc::clone(self);
        // For the Diary lock a webhook's run belongs to nobody. Its text comes from a caller nobody signed in,
        // who may hold another account's locked key, so a lock on any account stops its outside calls. Every
        // other run is its owner's, and only that account's lock counts.
        let owner_for_ctx = (trigger != BY_WEBHOOK).then(|| user.to_owned());
        let (user, id, trigger) = (user.to_owned(), run_id.clone(), trigger.to_owned());
        let fut = async move {
            svc.run(user, id, trigger, workflow, inputs, today, cancel)
                .await;
        };
        if let Some(src) = self.egress_source.get().cloned() {
            crate::egress::spawn_for_source(src, owner_for_ctx, fut);
        } else {
            crate::egress::spawn_in_context(fut);
        }
        Ok(run_id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run(
        self: Arc<Self>,
        user: String,
        run_id: String,
        trigger: String,
        workflow: Workflow,
        inputs: HashMap<String, String>,
        today: String,
        mut cancel: watch::Receiver<bool>,
    ) {
        let slot = tokio::select! {
            biased;
            _ = cancel.wait_for(|c| *c) => None,
            slot = self.slots.acquire() => slot.ok(),
        };
        let outcome = match slot {
            None => runner::Outcome {
                state: runner::State::Cancelled,
                output: None,
                error: None,
            },
            Some(_slot) => {
                if let Err(e) = self.store.start_run(&run_id) {
                    eprintln!("[flows] run {run_id}: {e}");
                }
                let ports = ServerPorts {
                    svc: &self,
                    user: &user,
                    trigger: &trigger,
                };
                let report = |step: runner::StepReport<'_>| {
                    if let Err(e) = self.store.put_step(&run_id, &step, now_ms()) {
                        eprintln!("[flows] run {run_id}: {e}");
                    }
                };
                let run = runner::Run {
                    definition: &workflow.definition,
                    inputs: &inputs,
                    today: &today,
                };
                runner::execute(run, &ports, cancel, &report).await
            }
        };
        if let Err(e) = self.store.finish_run(
            &run_id,
            outcome.state,
            outcome.output.as_deref(),
            outcome.error.as_deref(),
            now_ms(),
        ) {
            eprintln!("[flows] run {run_id}: {e}");
        }
        self.cancels().remove(&run_id);
    }

    /// Stops this workflow's unfinished run, if it has one (a workflow runs once at a time), so
    /// that deleting it also ends what it is doing.
    pub fn cancel_workflow(&self, user: &str, workflow_id: &str) {
        let newest = self
            .store
            .runs(user, Some(workflow_id), 1)
            .unwrap_or_default();
        if let Some(run) = newest.first() {
            self.cancel(user, &run.id);
        }
    }

    /// Asks a run of this person's to stop; `false` when there is no such run going.
    pub fn cancel(&self, user: &str, run_id: &str) -> bool {
        if !matches!(self.store.run(user, run_id), Ok(Some(_))) {
            return false;
        }
        self.cancels()
            .get(run_id)
            .is_some_and(|stop| stop.send(true).is_ok())
    }
}

fn try_lock(path: &Path) -> Option<File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .ok()?;
    rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive).ok()?;
    Some(file)
}

/// "Tuesday, December 15, 2026" in the person's zone (UTC when unknown).
fn today(now: i64, timezone: Option<&str>) -> String {
    let zone = timezone
        .and_then(agent_schedule::parse_zone)
        .unwrap_or(agent_schedule::Tz::UTC);
    chrono::DateTime::from_timestamp_millis(now)
        .map(|t| t.with_timezone(&zone).format("%A, %B %-d, %Y").to_string())
        .unwrap_or_default()
}

struct ServerPorts<'s> {
    svc: &'s Service,
    user: &'s str,
    trigger: &'s str,
}

impl ServerPorts<'_> {
    /// One answer from the loaded model, waiting its turn behind chats and other steps. `json`
    /// holds the engine to a JSON object.
    fn ask<'a>(
        &'a self,
        system: &'a str,
        prompt: &'a str,
        max_tokens: u32,
        json: bool,
    ) -> BoxFut<'a, Result<String, StepError>> {
        Box::pin(async move {
            let engine = self
                .svc
                .engine
                .as_ref()
                .ok_or_else(|| StepError::fixed("No local model engine is set up."))?;
            // The agents service is what knows when a chat or Diary turn is being answered.
            let agents = self.svc.agents.as_ref().ok_or_else(|| {
                StepError::fixed("Model steps need agents, which are switched off on this server.")
            })?;
            let _turn = self
                .svc
                .model_turn
                .acquire()
                .await
                .map_err(|_| StepError::transient("The model could not answer just now."))?;
            // The step's time limit covers the waiting too.
            loop {
                agents.wait_until_quiet().await;
                let rows = engine
                    .models()
                    .await
                    .ok_or_else(|| StepError::transient("The model engine did not answer."))?;
                let model = pick_model(&rows, engine.preferred().as_deref()).ok_or_else(|| {
                    StepError::transient(
                        "No model is loaded right now. Send a message in a chat to load one, then run this again.",
                    )
                })?;
                let mut messages = Vec::new();
                if !system.trim().is_empty() {
                    messages.push(json!({"role": "system", "content": system}));
                }
                messages.push(json!({"role": "user", "content": prompt}));
                let mut body = json!({
                    "model": model,
                    "messages": messages,
                    "max_tokens": max_tokens,
                    "stream": false,
                    // Thinking would be spent out of the step's answer budget.
                    "chat_template_kwargs": {"enable_thinking": false},
                });
                if json {
                    if let Some(o) = body.as_object_mut() {
                        o.insert("response_format".to_owned(), json!({"type": "json_object"}));
                    }
                }
                // A chat turn drops this request (the engine stops generating); it is asked again
                // once things are quiet.
                let answer = tokio::select! {
                    biased;
                    () = agents.interactive_arrives() => continue,
                    answer = engine.complete(body, MODEL_TIMEOUT) => answer,
                };
                let answer = answer
                    .map_err(|()| StepError::transient("The model could not answer just now."))?;
                return answer_text(&answer);
            }
        })
    }
}

impl Ports for ServerPorts<'_> {
    fn model<'a>(
        &'a self,
        system: &'a str,
        prompt: &'a str,
        max_tokens: u32,
    ) -> BoxFut<'a, Result<String, StepError>> {
        self.ask(system, prompt, max_tokens, false)
    }

    fn http<'a>(
        &'a self,
        method: Method,
        url: &'a str,
        body: &'a str,
    ) -> BoxFut<'a, Result<String, StepError>> {
        Box::pin(async move {
            let verb = match method {
                Method::Get => reqwest::Method::GET,
                Method::Post => reqwest::Method::POST,
            };
            let mut request = self
                .svc
                .egress
                .request(verb, url)
                .header("accept", "text/html,application/json,text/plain,*/*");
            if method == Method::Post {
                let kind = if serde_json::from_str::<Value>(body).is_ok() {
                    "application/json"
                } else {
                    "text/plain; charset=utf-8"
                };
                request = request.header("content-type", kind).body(body.to_owned());
            }
            let reply = self
                .svc
                .egress
                .send(request, url, HTTP_TIMEOUT, HTTP_CAP)
                .await
                .map_err(|_| {
                    StepError::transient(
                        "That address could not be fetched. It may be down, redirect somewhere else, or not be public.",
                    )
                })?;
            if !reply.ok() {
                let message = format!("The address answered with an error ({}).", reply.status);
                return Err(if reply.status >= 500 || reply.status == 429 {
                    StepError::transient(message)
                } else {
                    StepError::fixed(message)
                });
            }
            reply
                .text
                .ok_or_else(|| StepError::fixed("The answer was too large to read."))
        })
    }

    fn system_check(&self) -> BoxFut<'_, Result<String, StepError>> {
        Box::pin(async move {
            let rows = match &self.svc.engine {
                Some(engine) => engine
                    .models()
                    .await
                    .map(|rows| (pick_model(&rows, engine.preferred().as_deref()), rows.len())),
                None => None,
            };
            Ok(status_report(rows))
        })
    }

    fn notify<'a>(&'a self, title: &'a str, body: &'a str) -> BoxFut<'a, Result<(), StepError>> {
        Box::pin(async move {
            let agents = self
                .svc
                .agents
                .as_ref()
                .ok_or_else(|| StepError::fixed("The Noevia feed is switched off."))?;
            let now = now_ms();
            // r3-MED-1: User-clicked `"manual"` flow runs are never autonomous and must bypass
            // the Decide-Then-Speak gate even during quiet hours or when autonomous agents are paused.
            if self.trigger != "manual" && agents.decide_speak_v1() {
                match agents.decide_gate_feed_post(
                    self.user,
                    "tasks",
                    "flow_notify",
                    "flow-note",
                    false,
                    title,
                    body,
                    now,
                ) {
                    Ok(true) => {}
                    Ok(false) => return Ok(()),
                    Err(_) => {
                        return Err(StepError::fixed(
                            "The note was blocked by Decide-Then-Speak policy.",
                        ));
                    }
                }
            }
            let body = json!({ "body": body });
            agents
                .store
                .add_feed(
                    self.user,
                    server_agents::NewFeed {
                        run_id: None,
                        kind: "update",
                        channel: "",
                        title,
                        body: &body,
                    },
                    now,
                )
                .map(|_| ())
                .map_err(|_| StepError::transient("The note could not be saved to the feed."))
        })
    }
}

fn answer_text(answer: &Value) -> Result<String, StepError> {
    let choice = answer.pointer("/choices/0");
    let text = choice
        .and_then(|c| c.pointer("/message/content"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty());
    match text {
        Some(text) => Ok(text.to_owned()),
        None if choice
            .and_then(|c| c.get("finish_reason"))
            .and_then(Value::as_str)
            == Some("length") =>
        {
            Err(StepError::fixed(
                "The answer was cut off before it began. Allow this step more tokens.",
            ))
        }
        None => Err(StepError::transient("The model gave no answer.")),
    }
}

/// `models`: the loaded chat model (if any) and how many the engine lists; `None` when it is down.
fn status_report(models: Option<(Option<String>, usize)>) -> String {
    let (ok, engine) = match models {
        Some((Some(loaded), count)) => (
            true,
            format!("OK    Local model engine ({count} models, loaded: {loaded})"),
        ),
        Some((None, count)) => (
            true,
            format!("OK    Local model engine ({count} models, none loaded right now)"),
        ),
        None => (false, "DOWN  Local model engine".to_owned()),
    };
    let headline = if ok { "All good" } else { "Something is down" };
    format!("{headline}\nOK    Noevia web app\n{engine}")
}

#[cfg(test)]
mod tests;
