//! Writing a workflow from a person's words, and trying one without sending anything. Neither saves
//! or runs a stored workflow: the person reads what came back and saves it themselves.

use super::{next_after, today, ServerPorts, Service};
use crate::identity::now_ms;
use serde_json::{json, Value};
use server_workflows::definition::{Definition, Method};
use server_workflows::draft::{self, Answer};
use server_workflows::request::{self, Refusal};
use server_workflows::runner::{self, BoxFut, Ports, StepError};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::watch;

/// Waiting for a quiet model and both tries together.
const DRAFT_TIME: Duration = Duration::from_secs(180);
const DRY_TIME: Duration = Duration::from_secs(180);
/// How long a person has to read a review and save what it showed.
pub(crate) const DIGEST_LIFE: Duration = Duration::from_secs(3600);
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
    /// No workflow can do what was asked, or it has to be asked differently.
    Refused(Refusal),
    /// The model says no workflow can do it, and why.
    Cannot(String),
}

const BUSY_MODEL: &str = "Noevia is busy answering. Try again in a moment.";

/// The timetable a drafted cron means here, or why it cannot be used.
fn timetable(definition: &Definition, cron: Option<&str>, zone: &str) -> Result<Value, String> {
    let Some(cron) = cron else {
        return Ok(Value::Null);
    };
    // An address left empty is asked for on the card; anything else empty the model must fill.
    let addresses = draft::address_inputs(definition);
    if definition
        .inputs
        .iter()
        .any(|i| i.default.trim().is_empty() && !addresses.contains(&i.name.as_str()))
    {
        return Err("With a schedule, every input needs a default.".into());
    }
    let rule = agent_schedule::Cron::parse(cron)
        .map_err(|e| format!("The schedule does not work: {e}."))?;
    let next = next_after(rule.as_str(), zone, now_ms()).ok_or("The schedule never comes up.")?;
    Ok(json!({"cron": rule.as_str(), "timezone": zone, "nextRunAt": next}))
}

/// The cron and zone of a timetable as [`timetable`] gives it.
fn timed(schedule: &Value) -> Option<(&str, &str)> {
    Some((schedule["cron"].as_str()?, schedule["timezone"].as_str()?))
}

impl Service {
    /// What a save must send back: the workflow and its timetable as this person was shown them.
    /// `flow` is the stored workflow an edit is for, with `schedule` the timetable it has now; a
    /// new workflow has none. The digest is keyed with a secret only this process holds, names who
    /// was shown it, and goes stale after [`DIGEST_LIFE`].
    pub fn digest(
        &self,
        user: &str,
        flow: Option<&str>,
        definition: &Definition,
        schedule: Option<(&str, &str)>,
    ) -> String {
        self.digest_at(now_ms(), user, flow, definition, schedule)
    }

    pub(crate) fn digest_at(
        &self,
        now: i64,
        user: &str,
        flow: Option<&str>,
        definition: &Definition,
        schedule: Option<(&str, &str)>,
    ) -> String {
        format!("{now}.{}", self.mac(now, user, flow, definition, schedule))
    }

    /// Whether `given` is a fresh digest of exactly this.
    pub fn digest_ok(
        &self,
        given: &str,
        user: &str,
        flow: Option<&str>,
        definition: &Definition,
        schedule: Option<(&str, &str)>,
    ) -> bool {
        self.digest_ok_at(now_ms(), given, user, flow, definition, schedule)
    }

    pub(crate) fn digest_ok_at(
        &self,
        now: i64,
        given: &str,
        user: &str,
        flow: Option<&str>,
        definition: &Definition,
        schedule: Option<(&str, &str)>,
    ) -> bool {
        let Some((issued, _)) = given.split_once('.') else {
            return false;
        };
        let Ok(issued) = issued.parse::<i64>() else {
            return false;
        };
        let age = now.saturating_sub(issued);
        // A stamp from the future is not one this process made.
        let life = i64::try_from(DIGEST_LIFE.as_millis()).unwrap_or(i64::MAX);
        if !(0..=life).contains(&age) {
            return false;
        }
        let want = self.digest_at(issued, user, flow, definition, schedule);
        server_auth::js::ct_eq(given, &want)
    }

    fn mac(
        &self,
        issued: i64,
        user: &str,
        flow: Option<&str>,
        definition: &Definition,
        schedule: Option<(&str, &str)>,
    ) -> String {
        use hmac::{Hmac, Mac};
        use std::fmt::Write;
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(self.seal.as_bytes())
            .unwrap_or_else(|_| unreachable!("a key of any length is accepted"));
        let what = json!([issued, user, flow, definition, schedule]);
        mac.update(what.to_string().as_bytes());
        let mut out = String::with_capacity(64);
        for b in mac.finalize().into_bytes() {
            let _ = write!(out, "{b:02x}");
        }
        out
    }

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
        // What the person's words settle is settled before the model is asked.
        if let Some(why) = request::missing(description) {
            return Err(NoDraft::Refused(why));
        }
        let cron = request::timing(description).map_err(NoDraft::Refused)?;
        let _one = self.drafting.try_acquire().map_err(|_| NoDraft::Busy)?;
        let ports = ServerPorts { svc: self, user, trigger: "manual" };
        let write = async {
            let mut problem: Option<String> = None;
            let mut refusal = None;
            // A draft that would do, kept while a better one is asked for.
            let mut spare = None;
            for attempt in 0..2 {
                let answer = ports
                    .ask(
                        draft::SYSTEM,
                        &draft::ask(description, problem.as_deref()),
                        draft::DRAFT_TOKENS,
                        true,
                    )
                    .await
                    .map_err(|e| NoDraft::Unavailable(e.message))?;
                let (mut definition, proposed) = match draft::read(&answer) {
                    Ok(Answer::Cannot(reason)) => return Err(NoDraft::Cannot(reason)),
                    Ok(Answer::Draft {
                        definition,
                        schedule,
                    }) => (definition, schedule),
                    Err(e) => {
                        problem = Some(e);
                        refusal = None;
                        continue;
                    }
                };
                if let Err((why, e)) = draft::judge(&mut definition, description) {
                    problem = Some(e);
                    refusal = Some(why);
                    continue;
                }
                let schedule = match timetable(&definition, cron.as_deref(), zone) {
                    Ok(schedule) => schedule,
                    Err(e) => {
                        problem = Some(e);
                        refusal = None;
                        continue;
                    }
                };
                let dropped = cron.is_none() && proposed.is_some();
                let weak = draft::second_look(&definition, description);
                let found = (definition, schedule, dropped);
                match weak {
                    Some(e) if attempt == 0 => {
                        problem = Some(e);
                        spare = Some(found);
                    }
                    _ => return Ok(found),
                }
            }
            match spare {
                Some(found) => Ok(found),
                None => Err(refusal.map_or_else(
                    || {
                        NoDraft::Unusable(format!(
                            "The model's draft could not be used. Try saying it another way. ({})",
                            problem.unwrap_or_default()
                        ))
                    },
                    NoDraft::Refused,
                )),
            }
        };
        let (mut definition, schedule, dropped) = tokio::time::timeout(DRAFT_TIME, write)
            .await
            .unwrap_or_else(|_| Err(NoDraft::Unavailable(BUSY_MODEL.into())))?;
        let outbound = draft::vet(&mut definition, description, cron.is_some());
        let digest = self.digest(user, None, &definition, timed(&schedule));
        Ok(json!({
            "digest": digest,
            "outbound": outbound,
            "definition": definition,
            "schedule": schedule,
            "timeDropped": dropped,
        }))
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
        let ports = DryPorts(ServerPorts { svc: self, user, trigger: "manual" });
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
