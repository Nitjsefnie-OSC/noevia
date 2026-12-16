//! A workflow written from a person's own words: what the model is told, how its answer is read,
//! and the plain facts about where it would send things, shown before anything is saved.

use crate::definition::{public_https, Action, Definition, Method, Op};
use crate::request::{self, Refusal};
use crate::template::{self, Reference};
use serde::Serialize;
use serde_json::Value;

/// The most a person's description may hold.
pub const MAX_ASK: usize = 2000;
/// Room for the model's answer.
pub const DRAFT_TOKENS: u32 = 2000;
const MAX_REASON: usize = 300;

pub const SYSTEM: &str = r#"You turn a person's request into one Noevia workflow. Answer with JSON only, in this shape:
{"definition":{"name":"...","description":"...","inputs":[],"steps":[...]},"schedule":null}

A workflow can only: read or send to a public web address, ask the local AI, turn a web page into text, compare text, leave a note in the person's Noevia feed, and check that Noevia works.
It cannot read or send email, read calendars, files, notes or a diary, control lights or devices, send text or chat messages, look anything up without an address, or remember anything between runs. If the request needs one of those, answer {"cannot":"one sentence naming what is missing"}.

Steps run in the order listed. Each has "id" (short, lower case, unique), "name" (a few words) and "kind":
- "model": ask the local AI. "prompt", optional "system", optional "maxTokens" (at most 4000).
- "http": "method" "GET" or "POST", "url", and "body" for POST. A JSON body is written as a JSON string.
- "transform": "op" "page_text" turns a fetched web page into readable text. "input" is the text.
- "condition": "value" (usually {{steps.id}}), "op" one of "equals" "contains" "not_empty" "greater_than" "less_than", and "other" (the word or number to compare with). The step that must only sometimes happen adds "when":{"step":"<the condition's id>","is":true}.
- "notify": leave a note in the feed. "title", "body".
- "system_check": report whether Noevia works. Its result starts with "All good" or "Something is down".
An input is {"name":"url","label":"Web address","default":""}.

Text fields may use {{input.name}}, {{steps.id}} (an earlier step's result) and {{today}}.

Rules:
- "url" is a full https:// address, or exactly {{input.name}}. Use only an address the person wrote. Never invent one: if they wrote none, use an input with an empty default. Never put a step's result in the host part.
- Add an input only for something the person says they will type or give. Put other details straight into the text.
- When the request asks for a summary, points, one line, a translation or a comparison, add a "model" step that does it.
- "Only if" and "if ..., then" need a "condition" step and "when" on the step it guards.
- "schedule" is a five-field cron string when the person asks for it to run on its own, else null. "every morning at 7" is "0 7 * * *"; "every weekday at 8" is "0 8 * * 1-5".
- Write names, description and prompts in the language of the request.

Request: Every weekday at 8, read https://news.example.org/today and leave me the three main points.
Answer: {"definition":{"name":"Morning news points","description":"Reads one page and leaves three points in your feed.","inputs":[],"steps":[{"id":"fetch","name":"Read the page","kind":"http","method":"GET","url":"https://news.example.org/today"},{"id":"text","name":"Keep the text","kind":"transform","op":"page_text","input":"{{steps.fetch}}"},{"id":"points","name":"Pick three points","kind":"model","prompt":"Give the three main points of this page:\n{{steps.text}}"},{"id":"note","name":"Leave a note","kind":"notify","title":"News points","body":"{{steps.points}}"}]},"schedule":"0 8 * * 1-5"}

Request: Every morning at 7, check Noevia and tell me only if something is down.
Answer: {"definition":{"name":"Morning check","description":"Checks Noevia and leaves a note only when something is down.","inputs":[],"steps":[{"id":"check","name":"Check Noevia","kind":"system_check"},{"id":"down","name":"Is something down","kind":"condition","value":"{{steps.check}}","op":"contains","other":"Something is down"},{"id":"note","name":"Leave a note","kind":"notify","title":"Something is down","body":"{{steps.check}}","when":{"step":"down","is":true}}]},"schedule":"0 7 * * *"}

Request: Summarise my unread email every evening.
Answer: {"cannot":"Workflows have no email connector."}"#;

/// What the model is asked; `problem` is why its last answer was refused.
pub fn ask(description: &str, problem: Option<&str>) -> String {
    match problem {
        None => format!("Request: {description}\nAnswer:"),
        Some(problem) => format!(
            "Request: {description}\nYour last answer was refused: {problem}\nSend the corrected JSON.\nAnswer:"
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Draft {
        definition: Box<Definition>,
        schedule: Option<String>,
    },
    /// The model says a workflow cannot do what was asked, and why.
    Cannot(String),
}

/// Reads the model's answer. The error is one sentence, sent back to the model for a second try.
pub fn read(answer: &str) -> Result<Answer, String> {
    let json = answer
        .find('{')
        .zip(answer.rfind('}'))
        .and_then(|(from, to)| answer.get(from..=to))
        .ok_or("The answer was not JSON.")?;
    let mut value: Value =
        serde_json::from_str(json).map_err(|e| format!("The answer was not valid JSON: {e}."))?;
    if let Some(reason) = value.get("cannot").and_then(Value::as_str) {
        return Ok(Answer::Cannot(reason.chars().take(MAX_REASON).collect()));
    }
    let object = value.as_object_mut().ok_or("The answer was not JSON.")?;
    // A model may answer with the workflow itself instead of wrapping it.
    let schedule = object.remove("schedule");
    let inner = object.remove("definition").unwrap_or(value);
    let definition: Definition = serde_json::from_value(inner)
        .map_err(|e| format!("The workflow did not fit the shape: {e}."))?;
    definition.check().map_err(|e| e.0)?;
    if let Some(step) = outbound(&definition)
        .into_iter()
        .find(|o| o.destination == Destination::Decided)
    {
        return Err(format!(
            "\"{}\": the url must be a full https:// address with a fixed host, or exactly one input such as {{{{input.url}}}}.",
            step.name
        ));
    }
    let schedule = schedule
        .as_ref()
        .and_then(|s| s.as_str().or_else(|| s.get("cron").and_then(Value::as_str)))
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "null")
        .map(str::to_owned);
    Ok(Answer::Draft {
        definition: Box::new(definition),
        schedule,
    })
}

/// Where one web step sends its request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Destination {
    /// The host is written in the workflow.
    #[serde(rename = "host")]
    Fixed { host: String },
    /// The whole address is an input, typed when it runs.
    Input {
        name: String,
        label: String,
        default: String,
    },
    /// Worked out while it runs. A draft may not do this.
    Decided,
}

/// Why a drafted address was taken out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The person's words do not hold its host.
    Unnamed,
    /// A made-up or reserved name, such as `example.com`.
    Placeholder,
    /// Not a public `https://` address.
    Private,
    /// A timetable needs an address and there is none.
    Missing,
}

/// An address the person has to add themselves before the workflow can use it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Blocked {
    pub why: Why,
    /// What was taken out, for the person to read.
    pub address: String,
    /// Without it the workflow cannot be saved.
    pub required: bool,
}

/// Something filled into the address or body, and so sent there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Sent {
    Input { name: String },
    Step { name: String },
    Today,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outbound {
    pub step: String,
    pub name: String,
    pub method: Method,
    /// The address as written.
    pub url: String,
    /// The body as written; only a POST sends one.
    pub body: String,
    pub destination: Destination,
    pub sends: Vec<Sent>,
    /// Set by [`vet`].
    pub blocked: Option<Blocked>,
}

/// Every request the workflow can make, in step order.
pub fn outbound(definition: &Definition) -> Vec<Outbound> {
    let label = |name: &str| {
        definition
            .inputs
            .iter()
            .find(|i| i.name == name)
            .map_or_else(
                || name.to_owned(),
                |i| match i.label.trim() {
                    "" => i.name.clone(),
                    l => l.to_owned(),
                },
            )
    };
    definition
        .steps
        .iter()
        .filter_map(|step| {
            let Action::Http { method, url, body } = &step.action else {
                return None;
            };
            let url = url.trim();
            let body = match method {
                Method::Post => body.as_str(),
                Method::Get => "",
            };
            let destination = if let Some(name) = whole_input(url) {
                let default = definition
                    .inputs
                    .iter()
                    .find(|i| i.name == name)
                    .map(|i| i.default.trim().to_owned())
                    .unwrap_or_default();
                Destination::Input {
                    name: name.to_owned(),
                    label: label(name),
                    default,
                }
            } else if let Some(host) = fixed_host(url) {
                Destination::Fixed { host }
            } else {
                Destination::Decided
            };
            // An input that is the whole address is where it goes, not something sent there.
            let in_url = match destination {
                Destination::Input { .. } => "",
                _ => url,
            };
            let mut sends = Vec::new();
            for text in [in_url, body] {
                for reference in template::references(text).unwrap_or_default() {
                    let sent = match reference {
                        Reference::Input(name) => Sent::Input { name: label(name) },
                        Reference::Step(id) => Sent::Step {
                            name: definition
                                .steps
                                .iter()
                                .find(|s| s.id == id)
                                .map_or_else(|| id.to_owned(), |s| s.name.clone()),
                        },
                        Reference::Today => Sent::Today,
                    };
                    if !sends.contains(&sent) {
                        sends.push(sent);
                    }
                }
            }
            Some(Outbound {
                step: step.id.clone(),
                name: step.name.clone(),
                method: *method,
                url: url.to_owned(),
                body: body.to_owned(),
                destination,
                sends,
                blocked: None,
            })
        })
        .collect()
}

/// The inputs that are a web step's whole address.
pub fn address_inputs(definition: &Definition) -> Vec<&str> {
    definition
        .steps
        .iter()
        .filter_map(|step| match &step.action {
            Action::Http { url, .. } => whole_input(url.trim()),
            _ => None,
        })
        .collect()
}

/// Names that stand for "put yours here": reserved for documents and tests, or saying so.
fn placeholder(host: &str) -> bool {
    let host = host.to_lowercase();
    let labels: Vec<&str> = host.trim_end_matches('.').split('.').collect();
    let second = labels.iter().rev().nth(1);
    second.is_some_and(|l| *l == "example")
        || labels
            .last()
            .is_some_and(|l| matches!(*l, "example" | "test" | "invalid"))
        || labels
            .iter()
            .any(|l| l.starts_with("your") || l.contains("placeholder"))
}

/// Why this drafted address may not be used as it stands.
fn refused(address: &str, description: &str) -> Option<Why> {
    if !address.contains("://") && !address.contains('.') {
        return Some(Why::Placeholder);
    }
    if !public_https(address) {
        return Some(Why::Private);
    }
    // The host as it would be fetched, not as this module would split it.
    let Ok(accepted) = ssrf_policy::check_url(address, ssrf_policy::Mode::Fetch, false) else {
        return Some(Why::Private);
    };
    let host = accepted.host;
    if placeholder(&host) {
        Some(Why::Placeholder)
    } else if !names(description, &host) {
        Some(Why::Unnamed)
    } else {
        None
    }
}

/// Takes every address the person did not give out of a draft, so nothing made up can be saved and
/// run, and says what is left to add. `scheduled`: it must run with nobody there to type one.
pub fn vet(definition: &mut Definition, description: &str, scheduled: bool) -> Vec<Outbound> {
    let mut all = outbound(definition);
    for out in &mut all {
        match &mut out.destination {
            Destination::Input { name, default, .. } => {
                let why = if default.is_empty() {
                    scheduled.then_some(Why::Missing)
                } else {
                    refused(default, description)
                };
                let Some(why) = why else { continue };
                out.blocked = Some(Blocked {
                    why,
                    address: std::mem::take(default),
                    required: scheduled,
                });
                for input in &mut definition.inputs {
                    if input.name == *name {
                        input.default.clear();
                    }
                }
            }
            Destination::Fixed { .. } | Destination::Decided => {
                let why = refused(&out.url, description);
                let Some(why) = why else { continue };
                out.blocked = Some(Blocked {
                    why,
                    address: std::mem::take(&mut out.url),
                    required: true,
                });
                out.destination = Destination::Fixed {
                    host: String::new(),
                };
                for step in &mut definition.steps {
                    if step.id == out.step {
                        if let Action::Http { url, .. } = &mut step.action {
                            url.clear();
                        }
                    }
                }
            }
        }
    }
    all
}

/// A body meant as JSON that does not parse, mended if it was only escaped once too often.
fn mend_bodies(definition: &mut Definition, description: &str) -> Result<(), (Refusal, String)> {
    let asked = description.to_lowercase().contains("json");
    for step in &mut definition.steps {
        let Action::Http {
            method: Method::Post,
            body,
            ..
        } = &mut step.action
        else {
            continue;
        };
        let start = body.trim_start();
        let looks = start.starts_with('[') || (start.starts_with('{') && !start.starts_with("{{"));
        if !(looks || asked) || template::is_json(body) {
            continue;
        }
        let unescaped = body.replace("\\\"", "\"");
        if template::is_json(&unescaped) {
            *body = unescaped;
        } else {
            return Err((
                Refusal::Json,
                format!("\"{}\": the body must be valid JSON.", step.name),
            ));
        }
    }
    Ok(())
}

/// Whether every condition compares a result with something the person can check, and a request
/// that only wants something done sometimes is guarded.
fn conditions(definition: &Definition, description: &str) -> Result<(), (Refusal, String)> {
    let words = description.to_lowercase();
    let no = |message: String| Err((Refusal::Compare, message));
    for step in &definition.steps {
        let Action::Condition { value, op, other } = &step.action else {
            continue;
        };
        let from: Vec<Reference<'_>> = template::references(value).unwrap_or_default();
        if from.is_empty() {
            return no(format!(
                "\"{}\": \"value\" must be what is being looked at, such as {{{{steps.id}}}}.",
                step.name
            ));
        }
        let guards = definition
            .steps
            .iter()
            .any(|s| s.when.as_ref().is_some_and(|w| w.step == step.id));
        if !guards {
            return no(format!(
                "\"{}\": no step has \"when\" naming this condition.",
                step.name
            ));
        }
        if *op == Op::NotEmpty {
            continue;
        }
        let other = other.trim().to_lowercase();
        // A judgement may be put to the model as a yes or no question; the status check says "down".
        let answered = from.iter().any(|r| {
            let Reference::Step(id) = r else { return false };
            definition.steps.iter().any(|s| {
                s.id == *id
                    && match s.action {
                        Action::Model { .. } => {
                            matches!(other.as_str(), "yes" | "no" | "true" | "false")
                        }
                        Action::SystemCheck => {
                            matches!(other.as_str(), "down" | "something is down" | "all good")
                        }
                        _ => false,
                    }
            })
        });
        if other.is_empty() || !(answered || words.contains(&other)) {
            return no(format!(
                "\"{}\": \"other\" must be a word or number from the request.",
                step.name
            ));
        }
    }
    if request::conditional(description) {
        let unguarded = definition.steps.iter().find(|s| {
            s.when.is_none()
                && matches!(
                    s.action,
                    Action::Notify { .. }
                        | Action::Http {
                            method: Method::Post,
                            ..
                        }
                )
        });
        let guarded = definition.steps.iter().any(|s| s.when.is_some());
        if let Some(step) = unguarded {
            return no(format!(
                "\"{}\": the request only wants this sometimes, so it needs a condition and \"when\".",
                step.name
            ));
        }
        if !guarded {
            return no(
                "The request only wants something sometimes, so a step needs \"when\".".into(),
            );
        }
    }
    Ok(())
}

/// What a draft must get right before it is shown. Mends what can be mended.
pub fn judge(definition: &mut Definition, description: &str) -> Result<(), (Refusal, String)> {
    mend_bodies(definition, description)?;
    conditions(definition, description)
}

/// What is better asked for again, but not worth refusing over.
pub fn second_look(definition: &Definition, description: &str) -> Option<String> {
    let words = description.to_lowercase();
    let any = |all: &[&str]| all.iter().any(|w| words.contains(w));
    let works = any(&[
        "summar",
        "one line",
        "translat",
        "compare",
        "differ",
        "ideas",
        "explain",
        "points",
        "oppsummer",
        "sammendrag",
        "oversett",
    ]);
    if works
        && !definition
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::Model { .. }))
    {
        return Some("No \"model\" step does what was asked for with the text.".into());
    }
    let typed = any(&[
        "i type",
        "i give",
        "i enter",
        "i choose",
        "i pick",
        "i paste",
        "i provide",
        "ask me",
        "jeg skriver",
        "jeg gir",
        "spør meg",
    ]);
    let addresses = address_inputs(definition);
    definition
        .inputs
        .iter()
        .find(|i| !typed && !addresses.contains(&i.name.as_str()))
        .map(|i| {
            format!(
                "The person does not give \"{}\" themselves: remove that input and write the text.",
                i.name
            )
        })
}

/// The input's name when the address is that one input and nothing else.
fn whole_input(url: &str) -> Option<&str> {
    let inner = url.strip_prefix("{{")?.strip_suffix("}}")?;
    if inner.contains(['{', '}']) {
        return None;
    }
    match template::references(url).ok()?.as_slice() {
        [Reference::Input(name)] => Some(name),
        _ => None,
    }
}

/// The host, when the address's own text settles it whatever is filled in later.
fn fixed_host(url: &str) -> Option<String> {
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

/// Whether `text` names this host, as a whole name rather than part of a longer one.
fn names(text: &str, host: &str) -> bool {
    let text = text.to_lowercase();
    let host = host.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    text.match_indices(host).any(|(at, _)| {
        let before = text.get(..at).unwrap_or_default();
        let before = before.strip_suffix("www.").unwrap_or(before);
        let after = text.get(at + host.len()..).unwrap_or_default();
        let joins = |c: char| c.is_alphanumeric() || c == '-';
        let longer_before = before
            .chars()
            .next_back()
            .is_some_and(|c| joins(c) || c == '.');
        let mut rest = after.chars();
        let longer_after = match rest.next() {
            Some('.') => rest.next().is_some_and(joins),
            Some(c) => joins(c),
            None => false,
        };
        !longer_before && !longer_after
    })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    fn definition(steps: &str) -> Definition {
        serde_json::from_str(&format!(
            r#"{{"name":"T","inputs":[{{"name":"url","label":"Web address","default":"https://example.com/"}},{{"name":"q","default":"x"}}],"steps":{steps}}}"#
        ))
        .unwrap()
    }

    fn one(url: &str) -> Outbound {
        let steps = format!(
            r#"[{{"id":"a","name":"Ask","kind":"model","prompt":"p"}},{{"id":"b","name":"Send","kind":"http","method":"GET","url":{}}}]"#,
            serde_json::to_string(url).unwrap()
        );
        outbound(&definition(&steps)).remove(0)
    }

    #[test]
    fn only_the_workflows_own_text_settles_a_host() {
        for (url, host) in [
            ("https://api.example.com/a?b={{input.q}}", "api.example.com"),
            ("https://example.com?q={{steps.a}}", "example.com"),
            ("https://example.com:8443/{{today}}", "example.com"),
            ("https://EXAMPLE.com/x", "example.com"),
        ] {
            assert_eq!(
                one(url).destination,
                Destination::Fixed { host: host.into() },
                "{url}"
            );
        }
        for url in [
            "https://{{input.q}}/x",
            "https://{{input.q}}.example.com/",
            "https://example.com{{steps.a}}",
            "https://example.com@{{input.q}}/",
            "https://good.example.com@evil.example.org/",
            "https:////{{input.q}}",
            "{{steps.a}}",
            "{{input.url}}/more",
            "{{input.url}}{{input.q}}",
            "https://localhost/x",
        ] {
            assert_eq!(one(url).destination, Destination::Decided, "{url}");
        }
        assert_eq!(
            one("{{ input.url }}").destination,
            Destination::Input {
                name: "url".into(),
                label: "Web address".into(),
                default: "https://example.com/".into()
            }
        );
    }

    #[test]
    fn what_is_sent_names_inputs_and_steps_by_their_labels() {
        let d = definition(
            r#"[{"id":"a","name":"Ask","kind":"model","prompt":"p"},
                {"id":"b","name":"Post","kind":"http","method":"POST","url":"https://example.com/{{input.q}}","body":"{\"t\":\"{{steps.a}}\",\"d\":\"{{today}}\",\"u\":\"{{input.url}}\",\"again\":\"{{steps.a}}\"}"},
                {"id":"c","name":"Get","kind":"http","method":"GET","url":"{{input.url}}","body":"{{steps.a}}"}]"#,
        );
        let all = outbound(&d);
        assert_eq!(
            all[0].sends,
            vec![
                Sent::Input { name: "q".into() },
                Sent::Step { name: "Ask".into() },
                Sent::Today,
                Sent::Input {
                    name: "Web address".into()
                },
            ]
        );
        // A GET sends no body, and the address input is the destination, not a thing sent.
        assert_eq!((all[1].body.as_str(), all[1].sends.len()), ("", 0));
    }

    #[test]
    fn a_host_is_named_only_as_a_whole_name() {
        for text in [
            "read https://example.com/news",
            "from Example.com.",
            "www.example.com daily",
            "(example.com)",
        ] {
            assert!(names(text, "example.com"), "{text}");
        }
        for text in [
            "notexample.com",
            "example.com.evil.example.org",
            "api.example.com",
            "example.company",
            "example",
        ] {
            assert!(!names(text, "example.com"), "{text}");
        }
    }

    fn drafted(url: &str, default: &str) -> Definition {
        serde_json::from_str(&format!(
            r#"{{"name":"T","inputs":[{{"name":"url","default":{}}}],"steps":[{{"id":"a","name":"A","kind":"http","method":"GET","url":{}}}]}}"#,
            serde_json::to_string(default).unwrap(),
            serde_json::to_string(url).unwrap()
        ))
        .unwrap()
    }

    #[test]
    fn an_address_the_person_did_not_give_is_taken_out() {
        for (url, words, why) in [
            (
                "https://query.yahoo.com/?q=Oslo",
                "look at Oslo",
                Why::Unnamed,
            ),
            (
                "https://example.com/x",
                "read example.com/x",
                Why::Placeholder,
            ),
            ("https://api.your-service.com/", "call it", Why::Placeholder),
        ] {
            let mut d = drafted(url, "");
            let out = vet(&mut d, words, false);
            let blocked = out[0].blocked.clone().unwrap();
            assert_eq!(
                (blocked.why, blocked.address.as_str(), blocked.required),
                (why, url, true)
            );
            assert_eq!(out[0].url, "", "{url}");
            assert!(
                d.check().is_err(),
                "it cannot be saved without an address: {url}"
            );
            assert!(!serde_json::to_string(&d).unwrap().contains(url));
        }
        let mut kept = drafted("https://news.ycombinator.com/x", "");
        assert_eq!(
            vet(&mut kept, "read news.ycombinator.com", true)[0].blocked,
            None
        );
        assert!(kept.check().is_ok());
    }

    #[test]
    fn a_made_up_address_to_be_typed_is_left_empty() {
        for (default, words, scheduled, why) in [
            (
                "https://mail.someplace.com/inbox",
                "read it",
                false,
                Some(Why::Unnamed),
            ),
            (
                "http://192.168.1.10/admin", // host-hygiene: allow private-ipv4 -- made-up test fixture
                "fetch 192.168.1.10", // host-hygiene: allow private-ipv4 -- made-up test fixture
                true,
                Some(Why::Private),
            ),
            ("YOUR_URL", "read it", false, Some(Why::Placeholder)),
            ("", "read a page I give", false, None),
            ("", "read a page", true, Some(Why::Missing)),
        ] {
            let mut d = drafted("{{input.url}}", default);
            let out = vet(&mut d, words, scheduled);
            assert_eq!(out[0].blocked.as_ref().map(|b| b.why), why, "{default}");
            assert_eq!(d.inputs[0].default, "");
            if let Some(blocked) = &out[0].blocked {
                assert_eq!(blocked.required, scheduled);
            }
        }
    }

    fn steps(all: &str) -> Definition {
        serde_json::from_str(&format!(r#"{{"name":"T","steps":{all}}}"#)).unwrap()
    }

    #[test]
    fn a_condition_must_compare_something_and_guard_something() {
        let check = r#"{"id":"c","name":"Check","kind":"system_check"}"#;
        let note = r#"{"id":"n","name":"Note","kind":"notify","title":"t","body":"b""#;
        let when = r#","when":{"step":"is","is":true}}"#;
        let cond = |value: &str, other: &str| {
            format!(
                r#"{{"id":"is","name":"Down","kind":"condition","value":"{value}","op":"contains","other":"{other}"}}"#
            )
        };
        let words = "leave a note only if something is down";
        let run = |all: String| judge(&mut steps(&all), words).map_err(|e| e.0);
        assert_eq!(
            run(format!(
                "[{check},{},{note}{when}]",
                cond("{{{{steps.c}}}}", "down")
            )),
            Err(Refusal::Compare),
            "a doubled brace is not a reference"
        );
        assert_eq!(
            run(format!(
                "[{check},{},{note}{when}]",
                cond("{{steps.c}}", "down")
            )),
            Ok(())
        );
        for all in [
            format!("[{check},{note}}}]"),
            format!("[{check},{},{note}{when}]", cond("down", "")),
            format!("[{check},{},{note}{when}]", cond("{{steps.c}}", "")),
            format!("[{check},{},{note}{when}]", cond("{{steps.c}}", "purple")),
            format!("[{check},{},{note}}}]", cond("{{steps.c}}", "down")),
        ] {
            assert_eq!(run(all.clone()), Err(Refusal::Compare), "{all}");
        }
    }

    #[test]
    fn a_json_body_is_json_before_it_is_shown() {
        let post = |body: &str| {
            steps(&format!(
                r#"[{{"id":"a","name":"Send","kind":"http","method":"POST","url":"https://a.org/","body":{}}}]"#,
                serde_json::to_string(body).unwrap()
            ))
        };
        let mut escaped = post(r#"{\"message\":\"Hello!\"}"#);
        assert_eq!(judge(&mut escaped, "send as JSON"), Ok(()));
        let Action::Http { body, .. } = &escaped.steps[0].action else {
            panic!("not a web step");
        };
        assert_eq!(body, r#"{"message":"Hello!"}"#);
        for bad in [r#"{"a":}"#, "hello"] {
            assert_eq!(
                judge(&mut post(bad), "send as JSON").map_err(|e| e.0),
                Err(Refusal::Json),
                "{bad}"
            );
        }
        assert_eq!(judge(&mut post("hello"), "send a greeting"), Ok(()));
    }

    #[test]
    fn answers_are_read_and_checked() {
        let body = r#"{"name":"N","steps":[{"id":"a","name":"A","kind":"system_check"}]}"#;
        for answer in [
            format!(r#"{{"definition":{body},"schedule":"0 7 * * *"}}"#),
            format!(
                "```json\n{{\"definition\":{body},\"schedule\":{{\"cron\":\"0 7 * * *\"}}}}\n```"
            ),
        ] {
            let Ok(Answer::Draft { schedule, .. }) = read(&answer) else {
                panic!("{answer}");
            };
            assert_eq!(schedule.as_deref(), Some("0 7 * * *"));
        }
        for answer in [
            body.to_owned(),
            format!(r#"{{"definition":{body},"schedule":null}}"#),
            format!(r#"{{"definition":{body},"schedule":"null"}}"#),
        ] {
            let Ok(Answer::Draft { schedule, .. }) = read(&answer) else {
                panic!("{answer}");
            };
            assert_eq!(schedule, None);
        }
        assert_eq!(
            read(r#"{"cannot":"There is no email."}"#),
            Ok(Answer::Cannot("There is no email.".into()))
        );
        assert!(read("I cannot do that").is_err());
        assert!(read(r#"{"definition":{"name":"N","steps":[]}}"#).is_err());
        let steered = r#"{"name":"N","steps":[{"id":"a","name":"A","kind":"model","prompt":"p"},{"id":"b","name":"B","kind":"http","method":"GET","url":"https://{{steps.a}}/"}]}"#;
        assert!(read(steered).unwrap_err().contains("fixed host"));
    }

    #[test]
    fn the_examples_in_the_instructions_are_themselves_good_answers() {
        let mut drafts = 0;
        for block in SYSTEM.split("\nRequest: ").skip(1) {
            let (words, answer) = block.split_once("\nAnswer: ").unwrap();
            match read(answer.trim()).unwrap() {
                Answer::Draft {
                    mut definition,
                    schedule,
                } => {
                    assert_eq!(judge(&mut definition, words), Ok(()), "{words}");
                    assert_eq!(second_look(&definition, words), None, "{words}");
                    assert_eq!(request::timing(words), Ok(schedule), "{words}");
                    drafts += 1;
                }
                Answer::Cannot(_) => assert!(request::missing(words).is_some(), "{words}"),
            }
        }
        assert_eq!(drafts, 2);
    }
}
