//! What a running answer is doing right now, for a page that comes back to it (a reload, a second device). The newest
//! state is kept with the running turn (chat_detach.rs) and `POST /api/chat/running` answers it as `engine`.
//!
//! The shape is the one agreed for the inference gate's feed: one object with the whole state, so whoever missed one
//! needs nothing more. Until that feed exists, everything here comes from the turn's own events, and what they do not
//! say stays `null`: no percent, no speed, no reason, and nothing guessed from the clock.
//!
//! | `state` | Known from |
//! |---|---|
//! | `waiting` | the gate's place in line (`queue`, `queued`); `wait.position`, `wait.leftS` |
//! | `loading` | the gate is changing the model, or this server is loading it |
//! | `reading` | this server has loaded the model, which now reads the message |
//! | `working` | the model has the request and has not said a word: it may still be loading or reading |
//! | `writing` | words come; `write.thinking` |
//! | `tool` | a tool call is running |
//! | `asking` | an approval card waits for the person |
//! | `shortening` | older messages are being summed up |
//!
//! Never a title, a text, a tool's name or another chat. Off unless `NOEVIA_LIVE_STATUS=1`.
use js_json::JValue;
use serde_json::{json, Value};

pub const SWITCH: &str = "NOEVIA_LIVE_STATUS";

/// Unset, empty or `0` is off, `1` is on; anything else refuses startup.
pub fn parse_switch(raw: Option<&str>) -> Result<bool, String> {
    match raw.map(str::trim) {
        None | Some("" | "0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{SWITCH} must be unset, 0 or 1")),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Doing {
    /// In line at the gate.
    Waiting {
        position: Option<u64>,
        left_s: Option<u64>,
    },
    Loading {
        left_s: Option<u64>,
    },
    Reading,
    Working,
    Writing {
        thinking: bool,
    },
    Tool,
    Asking,
    Shortening,
}

impl Doing {
    fn word(&self) -> &'static str {
        match self {
            Doing::Waiting { .. } => "waiting",
            Doing::Loading { .. } => "loading",
            Doing::Reading => "reading",
            Doing::Working => "working",
            Doing::Writing { .. } => "writing",
            Doing::Tool => "tool",
            Doing::Asking => "asking",
            Doing::Shortening => "shortening",
        }
    }

    /// What one event of the turn's stream says about it; `None` when it says nothing.
    pub fn told_by(event: &JValue) -> Option<Doing> {
        let number = |k: &str| match event.get(k) {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            JValue::Num(n) if *n >= 0.0 => Some(*n as u64),
            _ => None,
        };
        Some(match event.get("type").as_str()? {
            "queue" => match event.get("state").as_str()? {
                "queued" => Doing::Waiting {
                    position: number("position"),
                    left_s: number("etaS"),
                },
                "swapping" => Doing::Loading {
                    left_s: number("etaS"),
                },
                _ => Doing::Working,
            },
            "status" => match event.get("id").as_str().unwrap_or("") {
                "compactingOlder" | "compactingTools" => Doing::Shortening,
                "loadingModel" => Doing::Loading { left_s: None },
                "modelReady" => Doing::Reading,
                _ => return None,
            },
            "reasoning" => Doing::Writing { thinking: true },
            // `tool`: the model is writing the call; it runs later ([`Doing::Tool`]).
            "delta" | "token" | "tool" => Doing::Writing { thinking: false },
            "tool_pending" => Doing::Asking,
            "tool_result" | "context" => Doing::Working,
            _ => return None,
        })
    }
}

/// The newest state of one answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    doing: Doing,
    /// When this state began, and when it was last heard of (ms since the epoch).
    since: i64,
    at: i64,
}

impl Live {
    /// `doing` heard of at `now`, after `before`.
    pub fn after(before: Option<&Live>, doing: Doing, now: i64) -> Live {
        let since = before
            .filter(|b| b.doing.word() == doing.word())
            .map_or(now, |b| b.since);
        Live {
            doing,
            since,
            at: now,
        }
    }

    pub fn doing(&self) -> &Doing {
        &self.doing
    }

    pub fn json(&self) -> Value {
        let (wait, write) = match &self.doing {
            Doing::Waiting { position, left_s } => (
                json!({"position": position, "behind": null, "leftS": left_s}),
                Value::Null,
            ),
            Doing::Loading { left_s } => (
                json!({"position": null, "behind": "model", "leftS": left_s}),
                Value::Null,
            ),
            Doing::Writing { thinking } => (
                Value::Null,
                json!({"tokens": null, "tokPerS": null, "thinking": thinking}),
            ),
            _ => (Value::Null, Value::Null),
        };
        json!({
            "v": 1, "at": self.at, "state": self.doing.word(), "since": self.since, "final": false,
            "wait": wait, "read": null, "write": write, "slowedBy": null, "end": null,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use chat_turn::js;

    fn ev(pairs: &[(&'static str, JValue)]) -> JValue {
        js::obj(pairs.to_vec())
    }

    #[test]
    fn off_unless_exactly_one() {
        for off in [None, Some(""), Some("0"), Some(" 0 ")] {
            assert_eq!(parse_switch(off), Ok(false));
        }
        assert_eq!(parse_switch(Some("1")), Ok(true));
        for bad in ["true", "on", "2"] {
            let e = parse_switch(Some(bad)).unwrap_err();
            assert!(e.contains(SWITCH) && !e.contains(bad), "{e}");
        }
    }

    #[test]
    fn each_event_says_only_what_it_knows() {
        let typed = |t: &str| ev(&[("type", js::s(t))]);
        let queue = |state: &str| {
            ev(&[
                ("type", js::s("queue")),
                ("state", js::s(state)),
                ("position", js::n(2.0)),
                ("etaS", js::n(40.0)),
                ("model", js::s("QA model")),
            ])
        };
        let status = |id: &str| ev(&[("type", js::s("status")), ("id", js::s(id))]);
        for (event, state) in [
            (queue("queued"), Some("waiting")),
            (queue("swapping"), Some("loading")),
            // Admitted: loading or reading, the gate does not say which.
            (queue("prefill"), Some("working")),
            (status("loadingModel"), Some("loading")),
            (status("modelReady"), Some("reading")),
            (status("compactingOlder"), Some("shortening")),
            (status("compactingTools"), Some("shortening")),
            (status("searching"), None),
            (typed("reasoning"), Some("writing")),
            (typed("delta"), Some("writing")),
            (typed("tool"), Some("writing")),
            (typed("tool_pending"), Some("asking")),
            (typed("tool_result"), Some("working")),
            (typed("usage"), None),
            (typed("done"), None),
        ] {
            let got = Doing::told_by(&event).map(|d| d.word());
            assert_eq!(got, state, "{}", js::stringify(&event));
        }
        let waiting = Live::after(None, Doing::told_by(&queue("queued")).unwrap(), 7).json();
        assert_eq!(
            waiting,
            json!({"v": 1, "at": 7, "state": "waiting", "since": 7, "final": false,
                "wait": {"position": 2, "behind": null, "leftS": 40},
                "read": null, "write": null, "slowedBy": null, "end": null})
        );
    }

    #[test]
    fn since_is_when_the_state_began_and_no_text_comes_along() {
        let said = |t: &str| ev(&[("type", js::s(t)), ("text", js::s("a private word"))]);
        let one = Live::after(None, Doing::told_by(&said("reasoning")).unwrap(), 10);
        let two = Live::after(Some(&one), Doing::told_by(&said("delta")).unwrap(), 20);
        let three = Live::after(Some(&two), Doing::Tool, 30);
        assert_eq!((two.since, two.at), (10, 20));
        assert_eq!((three.since, three.at), (30, 30));
        assert_eq!(one.json()["write"]["thinking"], true);
        assert_eq!(two.json()["write"]["thinking"], false);
        assert_eq!(two.json()["write"]["tokens"], Value::Null);
        assert!(!two.json().to_string().contains("private"));
    }
}
