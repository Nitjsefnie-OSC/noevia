//! A workflow written from a person's own words: what the model is told, how its answer is read,
//! and the plain facts about where it would send things, shown before anything is saved.

use crate::definition::{public_https, Action, Definition, Method};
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

Steps run in the order listed. Each has "id" (short, lower case, unique), "name" (a few words) and "kind":
- "model": ask the local AI. "prompt", optional "system", optional "maxTokens" (at most 4000).
- "http": a public web address. "method" "GET" or "POST", "url", and "body" for POST.
- "transform": "op" "page_text" turns a fetched web page into readable text. "input" is the text.
- "condition": "value", "op" one of "equals" "contains" "not_empty" "greater_than" "less_than", and "other". A later step may add "when":{"step":"<the condition's id>","is":true}.
- "notify": leave a note in the person's Noevia feed. "title", "body".
- "system_check": report whether Noevia itself is working.
An input is {"name":"url","label":"Web address","default":"https://..."}.

Text fields may use {{input.name}}, {{steps.id}} (an earlier step's result) and {{today}}.

Rules:
- "url" is a full https:// address, or exactly {{input.name}}. Use an address the person gave; if they gave none, ask for it as an input. Never put a step's result in the host part.
- Add an "http" step only when the request needs the web.
- Workflows cannot read email, calendars, files, notes or control devices, and can only send to web addresses. If the request needs one of those, answer {"cannot":"one sentence saying what is missing"}.
- "schedule" is null unless the person asked for it to run on its own. Then it is a five-field cron string such as "0 7 * * 1-5", and every input needs a default.
- Write names, description and prompts in the language of the request.

Request: Every weekday at 8, read https://example.org/news and leave me the three main points.
Answer: {"definition":{"name":"Morning news points","description":"Reads one page and leaves three points in your feed.","inputs":[],"steps":[{"id":"fetch","name":"Read the page","kind":"http","method":"GET","url":"https://example.org/news"},{"id":"text","name":"Keep the text","kind":"transform","op":"page_text","input":"{{steps.fetch}}"},{"id":"points","name":"Pick three points","kind":"model","prompt":"Give the three main points of this page:\n{{steps.text}}"},{"id":"note","name":"Leave a note","kind":"notify","title":"News points","body":"{{steps.points}}"}]},"schedule":"0 8 * * 1-5"}"#;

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
    if let Some(step) = outbound(&definition, "")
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
    /// Whether the person's own words hold the host; `false` means the model picked it.
    pub named: bool,
}

/// Every request the workflow can make, in step order.
pub fn outbound(definition: &Definition, description: &str) -> Vec<Outbound> {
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
            let (destination, named) = if let Some(name) = whole_input(url) {
                let default = definition
                    .inputs
                    .iter()
                    .find(|i| i.name == name)
                    .map(|i| i.default.trim().to_owned())
                    .unwrap_or_default();
                let named = default.is_empty()
                    || fixed_host(&default).is_some_and(|h| names(description, &h));
                (
                    Destination::Input {
                        name: name.to_owned(),
                        label: label(name),
                        default,
                    },
                    named,
                )
            } else if let Some(host) = fixed_host(url) {
                let named = names(description, &host);
                (Destination::Fixed { host }, named)
            } else {
                (Destination::Decided, false)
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
                named,
            })
        })
        .collect()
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
        outbound(&definition(&steps), "").remove(0)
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
        let all = outbound(&d, "post it to example.com please");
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
        assert!(all[0].named);
        // A GET sends no body, and the address input is the destination, not a thing sent.
        assert_eq!((all[1].body.as_str(), all[1].sends.len()), ("", 0));
        assert!(all[1].named);
        let unasked = outbound(&d, "summarise a page");
        assert!(!unasked[0].named && !unasked[1].named);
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
    fn the_example_in_the_instructions_is_itself_a_good_answer() {
        let (_, example) = SYSTEM.rsplit_once("Answer: ").unwrap();
        assert!(matches!(read(example), Ok(Answer::Draft { .. })));
    }
}
