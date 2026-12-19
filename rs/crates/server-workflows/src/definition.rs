//! A workflow as it is stored and edited, and the checks it must pass before it is saved. The
//! checks give one plain sentence, because a person (or the agent drafting for them) reads it.

use crate::template;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const MAX_STEPS: usize = 20;
pub const MAX_INPUTS: usize = 10;
pub const MAX_NAME: usize = 80;
pub const MAX_DESCRIPTION: usize = 400;
pub const MAX_TEXT: usize = 8000;
/// The most a model step's filled prompt and instructions may hold together.
pub const MAX_MODEL_CHARS: usize = 16_000;
pub const MAX_INPUT_CHARS: usize = 8000;
pub const MAX_TOKENS: u32 = 4000;
pub const DEFAULT_TOKENS: u32 = 600;
pub const MAX_TIMEOUT_SECS: u64 = 600;
pub const MAX_RETRIES: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Definition {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub inputs: Vec<Input>,
    pub steps: Vec<Step>,
}

/// A value the person may give when running; without one the default is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub default: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub action: Action,
    /// The steps this one waits for. Absent: the step listed just before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Vec<String>>,
    /// Run only when a condition step came out this way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Extra attempts after a failure that may pass by itself (busy, unreachable, too slow).
    #[serde(default)]
    pub retries: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct When {
    pub step: String,
    pub is: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Action {
    /// One answer from the local model.
    Model {
        prompt: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        system: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_tokens: Option<u32>,
    },
    /// Fetch from, or send to, a public https address.
    Http {
        method: Method,
        url: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        body: String,
    },
    /// Outputs `true` or `false`, for later steps' `when`.
    Condition {
        value: String,
        op: Op,
        #[serde(default)]
        other: String,
    },
    /// Reshape text without a model.
    Transform {
        op: Reshape,
        input: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_chars: Option<usize>,
    },
    /// Whether Noevia and its local model engine answer.
    SystemCheck,
    /// Put a note in the person's Noevia feed.
    Notify { title: String, body: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Equals,
    Contains,
    NotEmpty,
    GreaterThan,
    LessThan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reshape {
    /// The input with its templates filled in.
    Text,
    /// The readable text of a web page.
    PageText,
}

impl Action {
    pub fn kind(&self) -> &'static str {
        match self {
            Action::Model { .. } => "model",
            Action::Http { .. } => "http",
            Action::Condition { .. } => "condition",
            Action::Transform { .. } => "transform",
            Action::SystemCheck => "system_check",
            Action::Notify { .. } => "notify",
        }
    }

    /// Every text of the step that may hold templates.
    fn texts(&self) -> Vec<&str> {
        match self {
            Action::Model { prompt, system, .. } => vec![prompt, system],
            Action::Http { url, body, .. } => vec![url, body],
            Action::Condition { value, other, .. } => vec![value, other],
            Action::Transform { input, .. } => vec![input],
            Action::SystemCheck => Vec::new(),
            Action::Notify { title, body } => vec![title, body],
        }
    }
}

/// Why a definition cannot be saved, as one sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid(pub String);

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn no(message: impl Into<String>) -> Invalid {
    Invalid(message.into())
}

/// An `https://` address that names something on the public internet. A name is only judged by
/// its shape here; whoever fetches it must still resolve it and refuse private answers.
pub fn public_https(url: &str) -> bool {
    if !url.starts_with("https://") {
        return false;
    }
    let Ok(accepted) = ssrf_policy::check_url(url, ssrf_policy::Mode::Fetch, false) else {
        return false;
    };
    let host = accepted.host.as_str();
    accepted.kind == ssrf_policy::Kind::Ip
        || (host.contains('.')
            && ![".localhost", ".local", ".internal", ".lan", ".home.arpa"]
                .iter()
                .any(|end| host.ends_with(end)))
}

/// The input's name, when the whole address is that one input.
pub(crate) fn whole_input(url: &str) -> Option<&str> {
    let inner = url.strip_prefix("{{")?.strip_suffix("}}")?;
    if inner.contains(['{', '}']) {
        return None;
    }
    match template::references(url).ok()?.as_slice() {
        [template::Reference::Input(name)] => Some(name),
        _ => None,
    }
}

/// The host, when the address's own text settles it whatever is filled in later.
pub(crate) fn fixed_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let authority = rest.get(..end)?;
    // Nothing filled in, no `user@` in front, and not the empty authority of `https:////host`.
    if authority.is_empty()
        || authority.contains(['{', '}', '@'])
        || authority.contains(|c: char| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let origin = format!("https://{authority}/");
    if !public_https(&origin) {
        return None;
    }
    ssrf_policy::check_url(&origin, ssrf_policy::Mode::Fetch, false)
        .ok()
        .map(|accepted| accepted.host)
}

fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// The steps a step waits for, `needs` filled in.
fn needs_of(steps: &[Step], index: usize) -> Vec<&str> {
    let Some(step) = steps.get(index) else {
        return Vec::new();
    };
    match &step.needs {
        Some(list) => list.iter().map(String::as_str).collect(),
        None => index
            .checked_sub(1)
            .and_then(|i| steps.get(i))
            .map(|s| vec![s.id.as_str()])
            .unwrap_or_default(),
    }
}

impl Definition {
    /// Checks everything and returns the order to run in (indexes into `steps`).
    pub fn check(&self) -> Result<Vec<usize>, Invalid> {
        let order = self.check_shape()?;
        self.check_defaults()?;
        Ok(order)
    }

    /// Everything but the addresses offered as defaults, which drafting takes out itself
    /// (`draft::vet`) so the person can be told what was there.
    pub(crate) fn check_shape(&self) -> Result<Vec<usize>, Invalid> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return Err(no(format!(
                "Give the workflow a name of up to {MAX_NAME} characters."
            )));
        }
        if self.description.chars().count() > MAX_DESCRIPTION {
            return Err(no(format!(
                "Keep the description under {MAX_DESCRIPTION} characters."
            )));
        }
        if self.inputs.len() > MAX_INPUTS {
            return Err(no(format!(
                "A workflow can ask for at most {MAX_INPUTS} inputs."
            )));
        }
        let mut inputs = HashSet::new();
        for input in &self.inputs {
            if !id_ok(&input.name) || !inputs.insert(input.name.as_str()) {
                return Err(no("Each input needs its own short name in lower case."));
            }
            if input.default.chars().count() > MAX_INPUT_CHARS
                || input.label.chars().count() > MAX_NAME
            {
                return Err(no(format!("The input \"{}\" is too long.", input.name)));
            }
        }
        if self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            return Err(no(format!("A workflow needs 1 to {MAX_STEPS} steps.")));
        }
        let mut ids = HashMap::new();
        for (i, step) in self.steps.iter().enumerate() {
            if !id_ok(&step.id) || ids.insert(step.id.as_str(), i).is_some() {
                return Err(no("Each step needs its own short id in lower case."));
            }
        }
        let order = self.order(&ids)?;
        for (i, step) in self.steps.iter().enumerate() {
            let label = step.name.trim();
            if label.is_empty() || label.chars().count() > MAX_NAME {
                return Err(no(format!(
                    "Name every step (up to {MAX_NAME} characters)."
                )));
            }
            self.check_step(step, label)?;
            let before = self.ancestors(i, &ids);
            if let Some(when) = &step.when {
                let target = ids
                    .get(when.step.as_str())
                    .filter(|t| before.contains(*t))
                    .and_then(|t| self.steps.get(*t));
                if !matches!(target.map(|s| &s.action), Some(Action::Condition { .. })) {
                    return Err(no(format!(
                        "\"{label}\" can only depend on a condition step that runs before it."
                    )));
                }
            }
            for text in step.action.texts() {
                for reference in template::references(text).map_err(|bad| {
                    no(format!(
                        "\"{label}\" uses {{{{{bad}}}}}, which does not exist."
                    ))
                })? {
                    let known = match reference {
                        template::Reference::Input(n) => inputs.contains(n),
                        template::Reference::Step(id) => {
                            ids.get(id).is_some_and(|t| before.contains(t))
                        }
                        template::Reference::Today => true,
                    };
                    if !known {
                        return Err(no(format!(
                            "\"{label}\" uses a value that is not an input or an earlier step."
                        )));
                    }
                }
            }
        }
        Ok(order)
    }

    fn check_step(&self, step: &Step, label: &str) -> Result<(), Invalid> {
        if step
            .action
            .texts()
            .iter()
            .any(|t| t.chars().count() > MAX_TEXT)
        {
            return Err(no(format!(
                "\"{label}\" has a text over {MAX_TEXT} characters."
            )));
        }
        if step
            .timeout_secs
            .is_some_and(|t| t == 0 || t > MAX_TIMEOUT_SECS)
        {
            return Err(no(format!(
                "\"{label}\": the time limit is between 1 and {MAX_TIMEOUT_SECS} seconds."
            )));
        }
        if step.retries > MAX_RETRIES {
            return Err(no(format!(
                "\"{label}\" can retry at most {MAX_RETRIES} times."
            )));
        }
        match &step.action {
            Action::Model {
                prompt, max_tokens, ..
            } => {
                if prompt.trim().is_empty() {
                    return Err(no(format!("\"{label}\" needs something to ask the model.")));
                }
                if max_tokens.is_some_and(|m| m == 0 || m > MAX_TOKENS) {
                    return Err(no(format!(
                        "\"{label}\": answers are limited to {MAX_TOKENS} tokens."
                    )));
                }
            }
            Action::Http { method, url, body } => {
                self.check_address(url.trim(), label)?;
                if *method == Method::Get && !body.is_empty() {
                    return Err(no(format!("\"{label}\": a GET request has no body.")));
                }
            }
            Action::Notify { title, .. } => {
                if title.trim().is_empty() {
                    return Err(no(format!("\"{label}\" needs a title.")));
                }
            }
            Action::Transform { max_chars, .. } => {
                if max_chars.is_some_and(|m| m == 0 || m > MAX_TEXT) {
                    return Err(no(format!("\"{label}\": keep 1 to {MAX_TEXT} characters.")));
                }
            }
            Action::Condition { .. } | Action::SystemCheck => {}
        }
        Ok(())
    }

    /// Who a request goes to is written in the workflow, or is one input the person gives. A
    /// step's result can never choose it.
    fn check_address(&self, url: &str, label: &str) -> Result<(), Invalid> {
        let private = || {
            no(format!(
                "\"{label}\": that address is not a public web address."
            ))
        };
        // An input's value is checked again, filled in, when it runs.
        if whole_input(url).is_some() {
            return Ok(());
        }
        let fixed = || {
            no(format!(
                "\"{label}\": the url must be a full https:// address with a fixed host, or exactly \
                 one input such as {{{{input.url}}}}."
            ))
        };
        if url.starts_with("{{") {
            return Err(fixed());
        }
        if !url.starts_with("https://") {
            return Err(no(format!(
                "\"{label}\": only https:// addresses can be used."
            )));
        }
        if !url.contains("{{") && !public_https(url) {
            return Err(private());
        }
        if fixed_host(url).is_none() {
            return Err(fixed());
        }
        Ok(())
    }

    fn check_defaults(&self) -> Result<(), Invalid> {
        for step in &self.steps {
            let Action::Http { url, .. } = &step.action else {
                continue;
            };
            let Some(name) = whole_input(url.trim()) else {
                continue;
            };
            let default = self
                .inputs
                .iter()
                .find(|i| i.name == name)
                .map_or("", |i| i.default.trim());
            // An empty one is asked for when it runs.
            if !default.is_empty() && !public_https(default) {
                return Err(no(format!(
                    "\"{}\": that address is not a public web address.",
                    step.name.trim()
                )));
            }
        }
        Ok(())
    }

    /// Dependency order, keeping the listed order where the dependencies allow it.
    fn order(&self, ids: &HashMap<&str, usize>) -> Result<Vec<usize>, Invalid> {
        for (i, step) in self.steps.iter().enumerate() {
            for need in needs_of(&self.steps, i) {
                if ids.get(need).is_none_or(|t| *t == i) {
                    return Err(no(format!(
                        "\"{}\" waits for a step that does not exist.",
                        step.id
                    )));
                }
            }
        }
        let mut done = HashSet::new();
        let mut order = Vec::with_capacity(self.steps.len());
        while order.len() < self.steps.len() {
            let next = (0..self.steps.len()).find(|i| {
                !done.contains(i)
                    && needs_of(&self.steps, *i)
                        .iter()
                        .all(|n| ids.get(n).is_some_and(|t| done.contains(t)))
            });
            let Some(next) = next else {
                return Err(no("The steps wait for each other in a circle."));
            };
            done.insert(next);
            order.push(next);
        }
        Ok(order)
    }

    /// Every step that is certain to have run (or been skipped) before step `index`.
    fn ancestors(&self, index: usize, ids: &HashMap<&str, usize>) -> HashSet<usize> {
        let mut seen = HashSet::new();
        let mut queue = vec![index];
        while let Some(i) = queue.pop() {
            for need in needs_of(&self.steps, i) {
                if let Some(t) = ids.get(need) {
                    if seen.insert(*t) {
                        queue.push(*t);
                    }
                }
            }
        }
        seen
    }

    /// The ids a step waits for, for the runner.
    pub fn waits_for(&self, index: usize) -> Vec<&str> {
        needs_of(&self.steps, index)
    }
}
