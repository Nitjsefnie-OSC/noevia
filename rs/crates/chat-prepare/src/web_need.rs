//! L38 F8: whether a chat turn needs the web, decided per request instead of by the composer's Web chip.
//!
//! The deciding is the decision service's (`decisions.decide`, purpose [`PURPOSE`]), asked only when a cheap
//! rule cannot answer ([`stage1`]), as the tool gate does (`tool.gate`: rules first, then the readout). The
//! caller (the native chat preparation) asks the service and hands the answer to [`resolve`]; nothing here
//! calls a model, so tests stand a deterministic stub in for it.
//!
//! The person's own choice always wins over the automatic one ([`web_choice`]): the new client's
//! `webMode` (`on` / `off` / `auto`), an older client's Web chip turned ON, then their saved opt-out
//! (web search listed in their `tools.off`), and only then the automatic decision.
//!
//! Privacy: a message about the person's own data (the Diary, Nextcloud, files, mail) never searches the web
//! on its own, whatever the model would say, and neither does a Diary turn (the caller skips the decision
//! there). A fault, a timeout, an unconfigured service or a low-confidence answer is "no web": the search
//! sends the message's words off this box, so only a positive answer opens it.

use std::sync::OnceLock;

use regex::Regex;

use crate::tools_mode;

/// The decision purpose.
pub const PURPOSE: &str = "web.need";
/// What the service is asked.
pub const QUESTION: &str = "Does answering this message need a fresh web search (news, weather, prices, scores, recent versions or events, a particular web page), or can the assistant answer from the conversation and its own knowledge?";
/// The option that opens web search.
pub const WEB: &str = "web";
/// The option that does not.
pub const NONE: &str = "none";
/// The least confidence a `web` answer needs (the tool gate's own bar).
pub const MIN_CONFIDENCE: f64 = 0.6;

/// The two options as the decision request carries them.
pub fn options() -> Vec<(String, String)> {
    vec![
        (
            WEB.to_string(),
            "Search the web: current or changing facts, news, weather, prices, a web page"
                .to_string(),
        ),
        (
            NONE.to_string(),
            "No search: the answer is in the message or the conversation, or is general knowledge"
                .to_string(),
        ),
    ]
}

/// How the person's choice and the automatic decision combine for one turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebChoice {
    /// The person turned web search on for this turn.
    On,
    /// The person turned it off (this turn or in their settings): no web egress at all.
    Off,
    /// No choice: the decision service decides ([`resolve`]).
    Auto,
}

/// The turn's web choice. `web_mode`: the body's `webMode` (`on`, `off`, `auto`; anything else is absent).
/// `web_chip`: the older client's `webChip`. `user_off`: web search is in the person's saved opt-out.
///
/// The older client sends `webChip` on every turn, `false` included, so `false` is not a choice: only a
/// chip turned ON is, and the automatic decision replaces the OFF that used to be the default. A person who
/// wants no web egress says so with `webMode: "off"` or in their settings.
pub fn web_choice(web_mode: Option<&str>, web_chip: Option<bool>, user_off: bool) -> WebChoice {
    match web_mode {
        Some("on") => return WebChoice::On,
        Some("off") => return WebChoice::Off,
        _ => {}
    }
    if web_chip == Some(true) {
        return WebChoice::On;
    }
    if user_off {
        return WebChoice::Off;
    }
    WebChoice::Auto
}

/// The turn's `webChip` as the offer reads it ([`crate::offer::ToolTurn::web_chip`]): `Some(true)` opens the web
/// search box, `Some(false)` is the person's "no web egress" (every web box and web tool goes), `None` leaves the
/// turn as it was saved. `auto_web` is [`Verdict::web`], read only for [`WebChoice::Auto`].
pub fn effective_chip(choice: WebChoice, auto_web: bool) -> Option<bool> {
    match choice {
        WebChoice::On => Some(true),
        WebChoice::Off => Some(false),
        WebChoice::Auto => auto_web.then_some(true),
    }
}

/// What the rules say before the service is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage1 {
    /// The message plainly needs the web (the rule's name).
    Yes(&'static str),
    /// The message plainly does not (the rule's name).
    No(&'static str),
    /// Not plain: ask the decision service.
    Ask,
}

fn text_task() -> Option<&'static Regex> {
    static R: OnceLock<Option<Regex>> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(?:please\s+|can\s+you\s+|could\s+you\s+)?(?:summari[sz]e|translate|rewrite|rephrase|paraphrase|proofread|shorten|reformat|tl;?dr|(?:fix|correct)\s+(?:the\s+)?(?:grammar|typos?|spelling)|explain\s+this\s+(?:code|function|snippet))\b",
        )
        .ok()
    })
    .as_ref()
}

/// The rules: a plain web need, a plain none, or [`Stage1::Ask`].
///
/// 1. A message about the person's own data is `No("personal")`, unless it asks for the web in as many words.
/// 2. The tools-mode web wording (news, weather, prices, "latest", a URL, "search the web", ...) is `Yes`.
/// 3. An empty or one-or-two-word message without a question mark, a request to summarise, translate or
///    rewrite the text it carries, and a message holding a code block are `No`.
pub fn stage1(message: &str) -> Stage1 {
    let boxes = tools_mode::automatic_boxes_for(message);
    if boxes.iter().any(|id| chat_egress::is_personal_box(id)) {
        return if boxes.contains(&tools_mode::WEB_SEARCH_BOX) {
            Stage1::Yes("explicit")
        } else {
            Stage1::No("personal")
        };
    }
    if tools_mode::wants_web(message) {
        return Stage1::Yes("wording");
    }
    let t = message.trim();
    if t.is_empty() {
        return Stage1::No("empty");
    }
    if t.split_whitespace().count() <= 2 && !t.contains('?') {
        return Stage1::No("chatter");
    }
    if text_task().is_some_and(|r| r.is_match(t)) {
        return Stage1::No("text-task");
    }
    if t.contains("```") {
        return Stage1::No("code");
    }
    Stage1::Ask
}

/// A turn's web verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    /// Web search is on for this turn.
    pub web: bool,
    /// `rule` or `decision` (a decision-service answer was used) or `none` (no answer: the safe default).
    pub source: &'static str,
    /// The rule's name, or why the service's answer was not used.
    pub reason: &'static str,
}

/// The verdict. `answer` is the decision service's reply for [`options`] when [`stage1`] said [`Stage1::Ask`]:
/// `(selected id, confidence)`, `None` for no answer (unconfigured, a timeout, a fallback, a fault).
pub fn resolve(message: &str, answer: Option<(&str, f64)>) -> Verdict {
    match stage1(message) {
        Stage1::Yes(reason) => Verdict {
            web: true,
            source: "rule",
            reason,
        },
        Stage1::No(reason) => Verdict {
            web: false,
            source: "rule",
            reason,
        },
        Stage1::Ask => match answer {
            Some((WEB, c)) if c.is_finite() && c >= MIN_CONFIDENCE => Verdict {
                web: true,
                source: "decision",
                reason: "web",
            },
            Some((WEB, _)) => Verdict {
                web: false,
                source: "decision",
                reason: "low-confidence",
            },
            Some((NONE, _)) => Verdict {
                web: false,
                source: "decision",
                reason: "none",
            },
            Some(_) => Verdict {
                web: false,
                source: "none",
                reason: "unknown-option",
            },
            None => Verdict {
                web: false,
                source: "none",
                reason: "no-answer",
            },
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_persons_own_choice_beats_the_automatic_one() {
        // webMode is explicit either way.
        assert_eq!(web_choice(Some("on"), Some(false), true), WebChoice::On);
        assert_eq!(web_choice(Some("off"), Some(true), false), WebChoice::Off);
        // An older client's chip ON is a choice; its OFF is not.
        assert_eq!(web_choice(None, Some(true), false), WebChoice::On);
        assert_eq!(web_choice(None, Some(false), false), WebChoice::Auto);
        assert_eq!(web_choice(None, None, false), WebChoice::Auto);
        // A saved opt-out holds unless this turn says otherwise.
        assert_eq!(web_choice(None, Some(false), true), WebChoice::Off);
        assert_eq!(web_choice(Some("auto"), None, true), WebChoice::Off);
        assert_eq!(web_choice(Some("on"), None, true), WebChoice::On);
        // Junk is no choice.
        assert_eq!(web_choice(Some("maybe"), None, false), WebChoice::Auto);
    }

    #[test]
    fn rules_answer_the_plain_cases_without_the_service() {
        assert_eq!(
            stage1("what's the weather in Lisbon"),
            Stage1::Yes("wording")
        );
        assert_eq!(
            stage1("latest news on the election"),
            Stage1::Yes("wording")
        );
        assert_eq!(stage1("summarise this paragraph"), Stage1::No("text-task"));
        assert_eq!(
            stage1("Translate this into French: good morning"),
            Stage1::No("text-task")
        );
        assert_eq!(stage1("thanks"), Stage1::No("chatter"));
        assert_eq!(stage1("   "), Stage1::No("empty"));
        assert_eq!(
            stage1("why does this fail?\n```rust\nfn main(){}\n```"),
            Stage1::No("code")
        );
        assert_eq!(stage1("who won the world cup in 2018"), Stage1::Ask);
    }

    #[test]
    fn a_message_about_the_persons_own_data_never_searches_the_web_on_its_own() {
        assert_eq!(
            stage1("what did I write in my diary about the weather"),
            Stage1::No("personal")
        );
        assert_eq!(
            stage1("check my calendar for the latest meeting"),
            Stage1::No("personal")
        );
        assert!(!resolve("what is the weather in my notes", Some((WEB, 0.99))).web);
        // Unless the web is asked for outright.
        assert_eq!(
            stage1("search the web for my notes app"),
            Stage1::Yes("explicit")
        );
    }

    #[test]
    fn only_a_confident_web_answer_opens_the_web() {
        let m = "who won the world cup in 2018";
        assert!(resolve(m, Some((WEB, 0.9))).web);
        assert_eq!(
            resolve(m, Some((WEB, 0.5))),
            Verdict {
                web: false,
                source: "decision",
                reason: "low-confidence"
            }
        );
        assert!(!resolve(m, Some((NONE, 0.99))).web);
        assert_eq!(
            resolve(m, None),
            Verdict {
                web: false,
                source: "none",
                reason: "no-answer"
            }
        );
        assert_eq!(resolve(m, Some(("other", 0.99))).reason, "unknown-option");
        assert!(!resolve(m, Some((WEB, f64::NAN))).web);
        // The answer is not read when a rule decided.
        assert!(resolve("what's the weather in Oslo", None).web);
        assert!(!resolve("summarise this paragraph", Some((WEB, 0.99))).web);
    }
}
