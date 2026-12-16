//! Native workflows (crates/server-workflows) wired to this server: the local model engine, the
//! public-only web client, a status check and the Noevia feed. Only with
//! `NOEVIA_FEATURE_NATIVE_WORKFLOWS`.
//!
//! A model step uses the chat model that is already loaded, on this machine's engine, and never
//! loads or swaps one. Nothing here reads the Diary, the brain, mail or files.

use crate::agents_runner::{pick_model, Engine, RouterEngine};
use crate::identity::now_ms;
use crate::mcp_egress::Egress;
use serde_json::{json, Value};
use server_workflows::definition::Method;
use server_workflows::runner::{self, BoxFut, Ports, StepError};
use server_workflows::store::{Store, Workflow};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{watch, Semaphore};

/// Runs that execute at once; the rest wait as `queued`.
const RUN_SLOTS: usize = 2;
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_CAP: usize = 2 * 1024 * 1024;
/// The runner's step limit is what ends a slow answer; this is only the client's ceiling.
const MODEL_TIMEOUT: Duration = Duration::from_secs(600);

/// Why a run did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotFound,
    /// This workflow already has a run going.
    Busy,
    Invalid(String),
    Store,
}

pub struct Service {
    pub store: Arc<Store>,
    engine: Option<Arc<dyn Engine>>,
    egress: Arc<Egress>,
    /// The agents service: model steps make its background runs step aside, and notes go to its feed.
    agents: Option<Arc<crate::agents_runner::Service>>,
    cancels: Mutex<HashMap<String, watch::Sender<bool>>>,
    slots: Semaphore,
}

impl Service {
    /// `None` when the switch is off, there is no data directory or the store cannot be opened.
    pub fn from_config(
        config: &crate::config::Config,
        agents: Option<Arc<crate::agents_runner::Service>>,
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
        match store.recover(now_ms()) {
            Ok(0) => {}
            Ok(n) => eprintln!("[flows] {n} unfinished runs marked interrupted"),
            Err(e) => eprintln!("[flows] recover failed: {e}"),
        }
        let engine: Option<Arc<dyn Engine>> = config.maint.router.clone().map(|router| {
            Arc::new(RouterEngine {
                router,
                maint: Arc::clone(&config.maint),
            }) as Arc<dyn Engine>
        });
        Some(Self::new(store, engine, Egress::new(false)?, agents))
    }

    pub fn new(
        store: Arc<Store>,
        engine: Option<Arc<dyn Engine>>,
        egress: Arc<Egress>,
        agents: Option<Arc<crate::agents_runner::Service>>,
    ) -> Arc<Service> {
        Arc::new(Service {
            store,
            engine,
            egress,
            agents,
            cancels: Mutex::new(HashMap::new()),
            slots: Semaphore::new(RUN_SLOTS),
        })
    }

    fn cancels(&self) -> MutexGuard<'_, HashMap<String, watch::Sender<bool>>> {
        self.cancels.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a run and starts it in the background. Call from inside the runtime.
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
        let run_id = self
            .store
            .create_run(user, &workflow.id, trigger, &input_json, now_ms())
            .map_err(|_| Refusal::Store)?
            .ok_or(Refusal::Busy)?;
        let (stop, cancel) = watch::channel(false);
        self.cancels().insert(run_id.clone(), stop);
        let today = today(now_ms(), timezone);
        let svc = Arc::clone(self);
        let (user, id) = (user.to_owned(), run_id.clone());
        tokio::spawn(async move {
            svc.run(user, id, workflow, inputs, today, cancel).await;
        });
        Ok(run_id)
    }

    async fn run(
        self: Arc<Self>,
        user: String,
        run_id: String,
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
}

impl Ports for ServerPorts<'_> {
    fn model<'a>(
        &'a self,
        system: &'a str,
        prompt: &'a str,
        max_tokens: u32,
    ) -> BoxFut<'a, Result<String, StepError>> {
        Box::pin(async move {
            let engine = self
                .svc
                .engine
                .as_ref()
                .ok_or_else(|| StepError::fixed("No local model engine is set up."))?;
            let _guard = self.svc.agents.as_ref().map(|a| a.interactive_guard());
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
            let body = json!({
                "model": model,
                "messages": messages,
                "max_tokens": max_tokens,
                "stream": false,
                // Thinking would be spent out of the step's answer budget.
                "chat_template_kwargs": {"enable_thinking": false},
            });
            let answer = engine
                .complete(body, MODEL_TIMEOUT)
                .await
                .map_err(|()| StepError::transient("The model could not answer just now."))?;
            answer_text(&answer)
        })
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
                    now_ms(),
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
