//! Runs a checked definition: each step in dependency order, one at a time, through the
//! server's [`Ports`]. A step's text is filled just before it runs.

use crate::definition::{
    public_https, Action, Definition, Invalid, Method, Op, Reshape, Step, DEFAULT_TOKENS,
    MAX_MODEL_CHARS, MAX_TEXT,
};
use crate::template::{self, Values};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;
use tokio::sync::watch;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The most of a step's output that later steps see.
pub const MAX_PASSED_CHARS: usize = 100_000;
/// A fetched page is kept whole, up to what a fetch may return, so that `page_text` sees all of
/// it. Everything else that reads it takes the first `MAX_PASSED_CHARS`.
const MAX_PAGE_CHARS: usize = 2 * 1024 * 1024;
/// A whole run, however many steps.
pub const MAX_RUN: Duration = Duration::from_secs(20 * 60);
const MODEL_TIMEOUT_SECS: u64 = 300;
const STEP_TIMEOUT_SECS: u64 = 30;
const RETRY_DELAY: Duration = Duration::from_secs(5);

/// Why a step failed, in words for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepError {
    pub message: String,
    /// It may pass if tried again.
    pub retryable: bool,
}

impl StepError {
    pub fn fixed(message: impl Into<String>) -> Self {
        StepError {
            message: message.into(),
            retryable: false,
        }
    }
    pub fn transient(message: impl Into<String>) -> Self {
        StepError {
            message: message.into(),
            retryable: true,
        }
    }
}

/// Everything a run can do outside itself. The server binds the person and the run.
///
/// Rule for new methods: a run that can read private stores (Diary, brain, memory, mail, files)
/// must never also be able to use `http`, or a definition could send what it read anywhere.
pub trait Ports: Send + Sync {
    fn model<'a>(
        &'a self,
        system: &'a str,
        prompt: &'a str,
        max_tokens: u32,
    ) -> BoxFut<'a, Result<String, StepError>>;
    /// `url` is https; the server still resolves and refuses anything not public.
    fn http<'a>(
        &'a self,
        method: Method,
        url: &'a str,
        body: &'a str,
    ) -> BoxFut<'a, Result<String, StepError>>;
    fn system_check(&self) -> BoxFut<'_, Result<String, StepError>>;
    fn notify<'a>(&'a self, title: &'a str, body: &'a str) -> BoxFut<'a, Result<(), StepError>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
}

impl State {
    pub fn code(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Succeeded => "succeeded",
            State::Failed => "failed",
            State::Skipped => "skipped",
            State::Cancelled => "cancelled",
        }
    }
}

/// One step as it stands; sent when it starts and again when it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepReport<'a> {
    /// Position in the run, from 0.
    pub seq: usize,
    pub step: &'a Step,
    pub state: State,
    pub attempts: u32,
    pub output: Option<&'a str>,
    pub error: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub state: State,
    /// The last succeeded step's output.
    pub output: Option<String>,
    pub error: Option<String>,
}

/// The values for one run: each declared input, the given one or its default.
pub fn inputs_for(
    definition: &Definition,
    given: &HashMap<String, String>,
) -> Result<HashMap<String, String>, Invalid> {
    if given
        .keys()
        .any(|k| !definition.inputs.iter().any(|i| &i.name == k))
    {
        return Err(Invalid("This workflow does not take that input.".into()));
    }
    definition
        .inputs
        .iter()
        .map(|input| {
            let value = given
                .get(&input.name)
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(&input.default);
            if value.chars().count() > crate::definition::MAX_INPUT_CHARS {
                return Err(Invalid(format!(
                    "The input \"{}\" is too long.",
                    input.name
                )));
            }
            Ok((input.name.clone(), value.clone()))
        })
        .collect()
}

/// Waits until the run is cancelled; never resolves if nobody can cancel it any more.
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    if cancel.wait_for(|c| *c).await.is_err() {
        std::future::pending::<()>().await;
    }
}

pub struct Run<'a> {
    pub definition: &'a Definition,
    pub inputs: &'a HashMap<String, String>,
    /// The person's date in words, for `{{today}}`.
    pub today: &'a str,
}

/// Runs every step. `report` must not block for long: it persists what it is given.
pub async fn execute(
    run: Run<'_>,
    ports: &dyn Ports,
    mut cancel: watch::Receiver<bool>,
    report: &(dyn Fn(StepReport<'_>) + Send + Sync),
) -> Outcome {
    let order = match run.definition.check() {
        Ok(order) => order,
        Err(e) => {
            return Outcome {
                state: State::Failed,
                output: None,
                error: Some(e.0),
            }
        }
    };
    let started = tokio::time::Instant::now();
    let mut outputs: HashMap<String, String> = HashMap::new();
    let mut skipped: HashSet<&str> = HashSet::new();
    let mut last: Option<String> = None;
    let mut failure: Option<String> = None;
    let mut stopped = false;
    for (seq, index) in order.into_iter().enumerate() {
        let Some(step) = run.definition.steps.get(index) else {
            continue;
        };
        let wanted = step
            .when
            .as_ref()
            .is_none_or(|w| outputs.get(&w.step).is_some_and(|o| (o == "true") == w.is));
        let blocked = run
            .definition
            .waits_for(index)
            .iter()
            .any(|id| skipped.contains(id));
        if stopped || failure.is_some() || !wanted || blocked {
            skipped.insert(&step.id);
            report(StepReport {
                seq,
                step,
                state: State::Skipped,
                attempts: 0,
                output: None,
                error: None,
            });
            continue;
        }
        let mut attempts = 0;
        let result = loop {
            attempts += 1;
            report(StepReport {
                seq,
                step,
                state: State::Running,
                attempts,
                output: None,
                error: None,
            });
            let values = Values {
                inputs: run.inputs,
                steps: &outputs,
                today: run.today,
            };
            let limit = Duration::from_secs(step.timeout_secs.unwrap_or(match step.action {
                Action::Model { .. } => MODEL_TIMEOUT_SECS,
                _ => STEP_TIMEOUT_SECS,
            }))
            .min(MAX_RUN.saturating_sub(started.elapsed()));
            let result = tokio::select! {
                biased;
                () = cancelled(&mut cancel) => break None,
                result = tokio::time::timeout(limit, perform(&step.action, &values, ports)) => {
                    result.unwrap_or_else(|_| Err(StepError::transient("It took too long.")))
                }
            };
            match result {
                Err(e)
                    if e.retryable && attempts <= step.retries && started.elapsed() < MAX_RUN =>
                {
                    tokio::select! {
                        biased;
                        () = cancelled(&mut cancel) => break None,
                        () = tokio::time::sleep(RETRY_DELAY) => {}
                    }
                }
                other => break Some(other),
            }
        };
        let (state, output, error) = match result {
            None => {
                stopped = true;
                (State::Cancelled, None, None)
            }
            Some(Ok(output)) => {
                let keep = match step.action {
                    Action::Http { .. } => MAX_PAGE_CHARS,
                    _ => MAX_PASSED_CHARS,
                };
                let output = template::cap(output, keep);
                (State::Succeeded, Some(output), None)
            }
            Some(Err(e)) => (State::Failed, None, Some(e.message)),
        };
        report(StepReport {
            seq,
            step,
            state,
            attempts,
            output: output.as_deref(),
            error: error.as_deref(),
        });
        if let Some(output) = output {
            if !matches!(step.action, Action::Condition { .. }) {
                last = Some(template::cap(output.clone(), MAX_PASSED_CHARS));
            }
            outputs.insert(step.id.clone(), output);
        }
        if let Some(error) = error {
            failure = Some(format!("{}: {error}", step.name));
        }
    }
    let state = if stopped {
        State::Cancelled
    } else if failure.is_some() {
        State::Failed
    } else {
        State::Succeeded
    };
    Outcome {
        state,
        output: last,
        error: failure,
    }
}

async fn perform(
    action: &Action,
    values: &Values<'_>,
    ports: &dyn Ports,
) -> Result<String, StepError> {
    let fill = |text: &str| template::fill(text, values, MAX_PASSED_CHARS);
    match action {
        Action::Model {
            prompt,
            system,
            max_tokens,
        } => {
            let (system, prompt) = (fill(system), fill(prompt));
            if system.chars().count() + prompt.chars().count() > MAX_MODEL_CHARS {
                return Err(StepError::fixed(format!(
                    "The text for the model is over {MAX_MODEL_CHARS} characters. Shorten it first, \
                     for example with a transform step that keeps the first part."
                )));
            }
            ports
                .model(&system, &prompt, max_tokens.unwrap_or(DEFAULT_TOKENS))
                .await
        }
        Action::Http { method, url, body } => {
            let url = fill(url);
            let url = url.trim();
            if !public_https(url) {
                return Err(StepError::fixed(
                    "Only public https:// addresses can be used.",
                ));
            }
            // A body written as JSON stays JSON whatever the values hold.
            let body = if template::is_json(body) {
                let filled = template::fill_json(body, values);
                if filled.chars().count() > MAX_PASSED_CHARS {
                    return Err(StepError::fixed("There is too much to send."));
                }
                filled
            } else {
                fill(body)
            };
            ports.http(*method, url, &body).await
        }
        Action::Condition { value, op, other } => {
            Ok(compare(&fill(value), *op, &fill(other)).to_string())
        }
        Action::Transform {
            op,
            input,
            max_chars,
        } => {
            let out = match op {
                Reshape::Text => fill(input),
                Reshape::PageText => {
                    template::page_text(&template::fill(input, values, MAX_PAGE_CHARS))
                }
            };
            if out.trim().is_empty() {
                return Err(StepError::fixed("There was no readable text."));
            }
            Ok(template::cap(out, max_chars.unwrap_or(MAX_TEXT)))
        }
        Action::SystemCheck => ports.system_check().await,
        Action::Notify { title, body } => {
            let body = fill(body);
            ports.notify(&fill(title), &body).await?;
            Ok(body)
        }
    }
}

fn compare(value: &str, op: Op, other: &str) -> bool {
    let (value, other) = (value.trim(), other.trim());
    let numbers = || Some((value.parse::<f64>().ok()?, other.parse::<f64>().ok()?));
    match op {
        Op::Equals => value.eq_ignore_ascii_case(other),
        Op::Contains => value.to_lowercase().contains(&other.to_lowercase()),
        Op::NotEmpty => !value.is_empty(),
        Op::GreaterThan => numbers().is_some_and(|(a, b)| a > b),
        Op::LessThan => numbers().is_some_and(|(a, b)| a < b),
    }
}
