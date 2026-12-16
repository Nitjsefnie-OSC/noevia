//! Writing a workflow from a person's words, and trying one without sending anything. Neither saves
//! or runs a stored workflow: the person reads what came back and saves it themselves.

use super::{next_after, today, ServerPorts, Service};
use crate::identity::now_ms;
use serde_json::{json, Value};
use server_workflows::definition::{Definition, Method};
use server_workflows::draft::{self, Answer};
use server_workflows::runner::{self, BoxFut, Ports, StepError};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::watch;

/// Waiting for a quiet model and both tries together.
const DRAFT_TIME: Duration = Duration::from_secs(180);
const DRY_TIME: Duration = Duration::from_secs(180);
/// Stands where a web answer would be; anything built on it is not asked of the model either.
const UNSENT: &str = "[noevia-dry-run-unsent]";

/// Why there is no draft or dry run; the text is shown to the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoDraft {
    /// One is already being written or tried.
    Busy,
    /// What was sent is wrong.
    Invalid(String),
    /// The model could not be asked, or took too long.
    Unavailable(String),
    /// The model answered, but not with something that can be saved.
    Unusable(String),
}

const BUSY_MODEL: &str = "Noevia is busy answering. Try again in a moment.";

/// The timetable a drafted cron means here, or why it cannot be used.
fn timetable(definition: &Definition, cron: Option<&str>, zone: &str) -> Result<Value, String> {
    let Some(cron) = cron else {
        return Ok(Value::Null);
    };
    if definition
        .inputs
        .iter()
        .any(|i| i.default.trim().is_empty())
    {
        return Err("With a schedule, every input needs a default.".into());
    }
    let rule = agent_schedule::Cron::parse(cron)
        .map_err(|e| format!("The schedule does not work: {e}."))?;
    let next = next_after(rule.as_str(), zone, now_ms()).ok_or("The schedule never comes up.")?;
    Ok(json!({"cron": rule.as_str(), "timezone": zone, "nextRunAt": next}))
}

impl Service {
    /// Asks the local model for a workflow that does what `description` says, checks it, and says
    /// everywhere it would send something.
    pub async fn draft(
        &self,
        user: &str,
        description: &str,
        timezone: Option<&str>,
    ) -> Result<Value, NoDraft> {
        let description = description.trim();
        if description.is_empty() || description.chars().count() > draft::MAX_ASK {
            return Err(NoDraft::Invalid(format!(
                "Say what it should do, in up to {} characters.",
                draft::MAX_ASK
            )));
        }
        let zone = timezone
            .filter(|z| agent_schedule::parse_zone(z).is_some())
            .unwrap_or("UTC");
        let _one = self.drafting.try_acquire().map_err(|_| NoDraft::Busy)?;
        let ports = ServerPorts { svc: self, user };
        let write = async {
            let mut problem: Option<String> = None;
            for _ in 0..2 {
                let answer = ports
                    .ask(
                        draft::SYSTEM,
                        &draft::ask(description, problem.as_deref()),
                        draft::DRAFT_TOKENS,
                        true,
                    )
                    .await
                    .map_err(|e| NoDraft::Unavailable(e.message))?;
                let read = draft::read(&answer).and_then(|answer| match answer {
                    Answer::Cannot(reason) => Ok(Err(reason)),
                    Answer::Draft {
                        definition,
                        schedule,
                    } => timetable(&definition, schedule.as_deref(), zone)
                        .map(|schedule| Ok((definition, schedule))),
                });
                match read {
                    Ok(Ok((definition, schedule))) => {
                        return Ok(json!({
                            "outbound": draft::outbound(&definition, description),
                            "definition": definition,
                            "schedule": schedule,
                        }))
                    }
                    Ok(Err(reason)) => {
                        return Err(NoDraft::Unusable(format!(
                            "Noevia cannot do that yet. {reason}"
                        )))
                    }
                    Err(e) => problem = Some(e),
                }
            }
            Err(NoDraft::Unusable(format!(
                "The model's draft could not be used. Try saying it another way. ({})",
                problem.unwrap_or_default()
            )))
        };
        tokio::time::timeout(DRAFT_TIME, write)
            .await
            .unwrap_or_else(|_| Err(NoDraft::Unavailable(BUSY_MODEL.into())))
    }

    /// Runs a definition with nothing leaving this server and nothing kept: web requests and feed
    /// notes are only reported, the local model and status check answer for real.
    pub async fn dry_run(
        &self,
        user: &str,
        definition: &Definition,
        given: &HashMap<String, String>,
        timezone: Option<&str>,
    ) -> Result<Value, NoDraft> {
        definition.check().map_err(|e| NoDraft::Invalid(e.0))?;
        let inputs = runner::inputs_for(definition, given).map_err(|e| NoDraft::Invalid(e.0))?;
        let _one = self.drafting.try_acquire().map_err(|_| NoDraft::Busy)?;
        let ports = DryPorts(ServerPorts { svc: self, user });
        let steps: Mutex<Vec<(String, Value)>> = Mutex::new(Vec::new());
        let report = |step: runner::StepReport<'_>| {
            let mut all = steps.lock().unwrap_or_else(PoisonError::into_inner);
            let view = step_view(&step);
            match all.iter_mut().find(|(id, _)| *id == step.step.id) {
                Some(known) => known.1 = view,
                None => all.push((step.step.id.clone(), view)),
            }
        };
        let today = today(now_ms(), timezone);
        let run = runner::Run {
            definition,
            inputs: &inputs,
            today: &today,
        };
        let (_stop, cancel) = watch::channel(false);
        let outcome =
            tokio::time::timeout(DRY_TIME, runner::execute(run, &ports, cancel, &report)).await;
        let (state, error) = match outcome {
            Ok(outcome) => (outcome.state.code(), outcome.error),
            Err(_) => ("failed", Some("The dry run took too long.".to_owned())),
        };
        let steps: Vec<Value> = steps
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .into_iter()
            .map(|(_, view)| view)
            .collect();
        Ok(json!({ "state": state, "error": error, "steps": steps }))
    }
}

/// One step as the person sees it. A request that was not sent is given as its parts, and
/// anything built from a missing web answer is marked rather than shown.
fn step_view(step: &runner::StepReport<'_>) -> Value {
    let mut view = json!({
        "stepId": step.step.id,
        "name": step.step.name,
        "kind": step.step.action.kind(),
        "state": step.state.code(),
        "error": step.error,
    });
    let output = step.output.unwrap_or_default();
    let (key, value) = match output.strip_prefix(UNSENT) {
        Some(request) if step.step.action.kind() == "http" => {
            let (line, body) = request.split_once('\n').unwrap_or((request, ""));
            let (method, url) = line.split_once(' ').unwrap_or(("GET", line));
            (
                "request",
                json!({"method": method, "url": url, "body": body}),
            )
        }
        _ if output.contains(UNSENT) => ("needsWeb", Value::Bool(true)),
        _ => ("output", json!(step.output)),
    };
    if let Some(map) = view.as_object_mut() {
        map.insert(key.into(), value);
    }
    view
}

struct DryPorts<'s>(ServerPorts<'s>);

impl Ports for DryPorts<'_> {
    fn model<'a>(
        &'a self,
        system: &'a str,
        prompt: &'a str,
        max_tokens: u32,
    ) -> BoxFut<'a, Result<String, StepError>> {
        if system.contains(UNSENT) || prompt.contains(UNSENT) {
            return Box::pin(async { Ok(UNSENT.to_owned()) });
        }
        self.0.model(system, prompt, max_tokens)
    }

    fn http<'a>(
        &'a self,
        method: Method,
        url: &'a str,
        body: &'a str,
    ) -> BoxFut<'a, Result<String, StepError>> {
        let (verb, body) = match method {
            Method::Get => ("GET", ""),
            Method::Post => ("POST", body),
        };
        Box::pin(async move { Ok(format!("{UNSENT}{verb} {url}\n{body}")) })
    }

    fn system_check(&self) -> BoxFut<'_, Result<String, StepError>> {
        self.0.system_check()
    }

    fn notify<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFut<'a, Result<(), StepError>> {
        Box::pin(async { Ok(()) })
    }
}
