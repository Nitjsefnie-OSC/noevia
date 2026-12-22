//! The person's answer to a card (`uiAnswer` beside the message of `POST /api/chat`), checked against the card the server
//! stored. The answer is an ordinary next message: it runs nothing, and it never opens, answers or grants a tool approval.
//!
//! - The card must be on the last entry of the signed-in person's own saved chat, else `409 uiAnswerStale`.
//! - A card is answered once, else `409 uiAnswerUsed`.
//! - The answer must fit the stored card, else `400 uiAnswerInvalid`.
//!
//! What the model reads is built here from the stored card's labels, never from the line the client sent.

use axum::http::StatusCode;
use js_json::{wtf16, JValue};

/// Why an answer is refused. No text of the card or of the answer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Refused {
    Used,
    Stale,
    Invalid,
}

impl Refused {
    pub(crate) fn status(self) -> StatusCode {
        match self {
            Refused::Used | Refused::Stale => StatusCode::CONFLICT,
            Refused::Invalid => StatusCode::BAD_REQUEST,
        }
    }

    /// `{error, code}`.
    pub(crate) fn body(self) -> String {
        let (code, error) = match self {
            Refused::Used => ("uiAnswerUsed", "This card was already answered."),
            Refused::Stale => ("uiAnswerStale", "This card can no longer be answered."),
            Refused::Invalid => ("uiAnswerInvalid", "That answer does not fit the card."),
        };
        format!(r#"{{"error":"{error}","code":"{code}"}}"#)
    }
}

/// Checks `answer` (`{uiId, nodeId, event, value}`) against the saved chat and gives the text the model reads.
pub(crate) fn check(history: &JValue, answer: &JValue) -> Result<String, Refused> {
    let JValue::Obj(fields) = answer else {
        return Err(Refused::Invalid);
    };
    let known = |k: &str| matches!(k, "uiId" | "nodeId" | "event" | "value");
    let (Some(ui_id), Some(node), Some(event)) = (
        answer.get("uiId").as_str(),
        answer.get("nodeId").as_str(),
        answer.get("event").as_str(),
    ) else {
        return Err(Refused::Invalid);
    };
    if !fields.iter().all(|(k, _)| known(k)) {
        return Err(Refused::Invalid);
    }
    let JValue::Arr(entries) = history else {
        return Err(Refused::Stale);
    };
    let is = |e: &JValue, role: &str, key: &str| {
        e.get("role").as_str() == Some(role) && e.get(key).get("uiId").as_str() == Some(ui_id)
    };
    if entries.iter().any(|e| is(e, "user", "uiAnswer")) {
        return Err(Refused::Used);
    }
    let card = entries
        .last()
        .filter(|e| is(e, "assistant", "ui"))
        .ok_or(Refused::Stale)?;
    // The stored spec was checked when it was saved; it is checked again, so an edited file is refused too.
    let spec = wtf16::stringify(card.get("ui").get("spec"))
        .and_then(|text| genui_spec::validate(&text).ok())
        .ok_or(Refused::Stale)?;
    genui_spec::check_answer(&spec, node, event, answer.get("value"))
        .map(|a| genui_spec::readable_answer(ui_id, &a))
        .map_err(|_| Refused::Invalid)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const CARD: &str = r#"{"role":"assistant","content":"Pick","ui":{"v":1,"uiId":"ui_1","spec":{"v":1,"nodes":[{"type":"choices","id":"c","mode":"single","options":[{"id":"a","label":"Tea"},{"id":"b","label":"Coffee"}]}]},"fallback":"1. Tea"}}"#;
    const ANSWER: &str =
        r#"{"uiId":"ui_1","nodeId":"c","event":"choice","value":{"selected":["b"]}}"#;

    fn ask(entries: &str, answer: &str) -> Result<String, Refused> {
        check(
            &wtf16::parse(&format!("[{entries}]")).unwrap(),
            &wtf16::parse(answer).unwrap(),
        )
    }

    #[test]
    fn an_answer_is_read_from_the_stored_card() {
        let said = ask(CARD, ANSWER).unwrap();
        assert!(said.contains("ui_1") && said.contains("Coffee"), "{said}");
        assert!(said.ends_with("It does not approve or allow any tool."));
    }

    #[test]
    fn only_the_last_open_card_can_be_answered_and_once() {
        let answered =
            format!(r#"{CARD},{{"role":"user","content":"Coffee","uiAnswer":{ANSWER}}}"#);
        assert_eq!(ask(&answered, ANSWER), Err(Refused::Used));
        let moved_on = format!(r#"{CARD},{{"role":"user","content":"never mind"}}"#);
        assert_eq!(ask(&moved_on, ANSWER), Err(Refused::Stale));
        assert_eq!(ask("", ANSWER), Err(Refused::Stale));
        assert_eq!(
            ask(&CARD.replace("ui_1", "ui_2"), ANSWER),
            Err(Refused::Stale)
        );
        // A card on a person's own turn is no card, and one kept as text cannot be answered.
        assert_eq!(
            ask(&CARD.replace("assistant", "user"), ANSWER),
            Err(Refused::Stale)
        );
        assert_eq!(
            ask(&CARD.replace(r#""spec""#, r#""gone""#), ANSWER),
            Err(Refused::Stale)
        );
    }

    #[test]
    fn an_answer_that_does_not_fit_is_refused_without_its_text() {
        for bad in [
            r#""text""#,
            r#"{"uiId":"ui_1"}"#,
            r#"{"uiId":"ui_1","nodeId":"c","event":"choice","value":{"selected":["CANARY-7f3a"]}}"#,
            r#"{"uiId":"ui_1","nodeId":"c","event":"yes","value":{}}"#,
            r#"{"uiId":"ui_1","nodeId":"c","event":"choice","value":{"selected":["b"]},"grant":"all"}"#,
        ] {
            assert_eq!(ask(CARD, bad), Err(Refused::Invalid), "{bad}");
        }
        assert_eq!(Refused::Invalid.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            Refused::Used.body(),
            r#"{"error":"This card was already answered.","code":"uiAnswerUsed"}"#
        );
    }
}
