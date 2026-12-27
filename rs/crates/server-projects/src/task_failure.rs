//! Why a Code task failed, in words for the person (noevia#4701).
//!
//! The journal keeps the error as it was. That can be git's or the system's own text, with a path in it, which
//! the page then hides behind "The task stopped with an error.", and some of our own sentences name the wrong
//! cause. So a failed task's answer has `failure: { id, detail }`: a fixed id the page can put into the
//! person's language, and the server's own sentence where that says more than the id. Its `error` is always a
//! plain sentence. Nothing of an unknown text is handed out unless it reads like one.

use crate::task_journals::Job;
use js_json::{wtf16, JValue};

/// The recorded error's start, the id, and the sentence for the person (`None`: the recorded one is it).
type Known = (&'static str, &'static str, Option<&'static str>);

const STOPPED: &str = "The coding assistant stopped unexpectedly.";
const UNREACHABLE: &str = "The coding assistant could not be reached.";
const FOLDER: &str = "The task's folder could not be read.";
const PREPARE: &str = "The task's own copy of the folder could not be prepared.";
const NOT_SET_UP: &str = "Coding tasks are not set up completely on this server.";
const COULD_NOT_START: &str = "The server could not start the task.";
/// For everything nobody has a word for.
const UNKNOWN: &str = "Something went wrong on the server, so the task stopped.";

const KNOWN: &[Known] = &[
    // The four sentences of the sandbox's bridge (pi-acp-bridge.cjs `MODEL_FAILED`).
    ("The model was busy with something else", "model_busy", None),
    ("The model did not answer", "model_unreachable", None),
    ("The task grew too long for this model", "task_too_long", None),
    ("The model could not finish its answer", "model_failed", None),
    ("A coding task needs a model", "no_model", Some("No model is loaded or chosen for coding tasks.")),
    (
        "Coding tasks wait while",
        "models_changing",
        Some("The models are being changed right now. Start the task again when that is done."),
    ),
    ("The coding harness stopped", "assistant_stopped", Some(STOPPED)),
    ("The harness exited", "assistant_stopped", Some(STOPPED)),
    ("The coding sandbox closed", "assistant_stopped", Some(STOPPED)),
    ("The coding harness did not answer", "assistant_unreachable", Some(UNREACHABLE)),
    ("The coding sandbox is unreachable", "assistant_unreachable", Some(UNREACHABLE)),
    ("No coding harness", "not_set_up", Some(NOT_SET_UP)),
    ("The Planner pipeline is not set up", "not_set_up", Some(NOT_SET_UP)),
    ("Code task could not start", "could_not_start", Some(COULD_NOT_START)),
    ("Code pipeline could not start", "could_not_start", Some(COULD_NOT_START)),
    ("Not a git repository", "folder_unreadable", Some(FOLDER)),
    ("No such repository", "folder_unreadable", Some(FOLDER)),
    ("git could not read that repository", "folder_unreadable", Some(FOLDER)),
    ("That repository is owned by another user", "folder_unreadable", Some(FOLDER)),
    (
        "Another task already writes",
        "folder_busy",
        Some("Another task is still working in this folder."),
    ),
    ("Could not hand the workspace", "folder_not_prepared", Some(PREPARE)),
    ("Could not keep the harness configuration", "folder_not_prepared", Some(PREPARE)),
    (
        "This repository tracks",
        "folder_holds_settings",
        Some("The folder holds a settings file of the coding assistant, which has to go first."),
    ),
    (
        "Native network cleanup",
        "network_unconfirmed",
        Some("It is not certain that the task's way to the network was closed, so the task counts as failed."),
    ),
    (
        "Blocked: the coding agent sent",
        "assistant_confused",
        Some("The coding assistant made too many calls nobody could read, so the task was stopped."),
    ),
    (
        "The job journal is full",
        "record_full",
        Some("The task's record is full, so the task had to end."),
    ),
    ("The plan was not approved", "plan_not_approved", None),
];

/// What ends the reason of a task the person's own settings stopped (code-harness `Session::blocked`).
const BY_SETTINGS: &str = " The agent did it without asking";
const SETTINGS: &str =
    "The coding assistant did something your settings never allow, so the task was stopped.";

/// The page's own test for a sentence (web `plainError`), and nothing that looks like a path, an address or code.
fn plain(text: &str) -> bool {
    let words = text.split_whitespace().count();
    wtf16::len(text) <= 160
        && text.starts_with(|c: char| c.is_ascii_uppercase())
        && text.ends_with(['.', '!', '?'])
        && words >= 3
        && !text.contains(['/', '\\', '`', '\n', '{', '<', '='])
        && !text.contains("Error:")
        && !text.split_whitespace().any(|w| {
            let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            // ENOENT, EPERM, SIGKILL; 0.0.0.0:80
            (w.len() > 4 && w.bytes().all(|b| b.is_ascii_uppercase()))
                || (w.contains(':') || w.matches('.').count() > 1)
        })
}

/// The id, the sentence and the detail for a recorded `error`; `cause` is the id the run itself recorded.
fn explain(error: &str, cause: Option<&str>) -> (&'static str, String, Option<String>) {
    if let Some((reason, _)) = error.split_once(BY_SETTINGS) {
        return (
            "stopped_by_settings",
            SETTINGS.into(),
            plain(reason).then(|| reason.to_owned()),
        );
    }
    let known = KNOWN
        .iter()
        .find(|(_, id, _)| cause == Some(*id))
        .or_else(|| KNOWN.iter().find(|(start, _, _)| error.starts_with(start)));
    match known {
        Some((_, id, Some(sentence))) => (*id, (*sentence).into(), None),
        Some((_, id, None)) if plain(error) => (*id, error.into(), Some(error.into())),
        _ if plain(error) => ("other", error.into(), Some(error.into())),
        Some((_, id, None)) => (*id, UNKNOWN.into(), None),
        None => ("unknown", UNKNOWN.into(), None),
    }
}

/// What the person is told of a recorded `error`: the plain sentence, and `failure: { id, detail }`.
pub fn told(error: &str, cause: Option<&str>) -> (String, JValue) {
    let (id, sentence, detail) = explain(error, cause);
    let detail = detail.map_or(JValue::Null, JValue::Str);
    (
        sentence,
        JValue::obj([("id", JValue::from(id)), ("detail", detail)]),
    )
}

/// Puts `failure` into a failed task's view, and a plain sentence into its `error`. Any other task's stays.
pub fn tell(job: &Job, view: &mut JValue) {
    let (Some("failed"), JValue::Obj(items)) = (job.status.as_str(), view) else {
        return;
    };
    let (sentence, failure) = told(job.error.as_str().unwrap_or_default(), job.cause.as_str());
    wtf16::set(items, "error", JValue::Str(sentence));
    wtf16::set(items, "failure", failure);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_cause_is_a_plain_sentence() {
        for (start, id, sentence) in KNOWN {
            if let Some(sentence) = sentence {
                assert!(plain(sentence), "{id}: {sentence}");
                assert_eq!(explain(start, None).0, *id, "{start}");
            }
        }
        assert!(plain(UNKNOWN) && plain(SETTINGS));
    }

    #[test]
    fn a_raw_text_never_reaches_the_person() {
        for raw in [
            "",
            "failed",
            "git could not read that repository: fatal: bad object at /made/up/place",
            "ENOENT: no such file or directory, realpath '/made/up/place'",
            "Could not hand the workspace to the harness user: EPERM: operation not permitted.",
            "Could not open EACCES for that task here.",
            "The relay at 192.0.2.1:8080 did not answer us.",
            "TypeError: Cannot read properties of null.",
        ] {
            let (_, sentence, detail) = explain(raw, None);
            assert!(plain(&sentence), "{sentence}");
            assert_ne!(sentence, raw);
            assert_eq!(detail, None, "{raw}");
        }
    }

    #[test]
    fn our_own_sentences_stay_and_the_settings_say_which() {
        let said = "The model did not answer, so the task stopped. Try again in a moment.";
        assert_eq!(
            explain(said, None),
            ("model_unreachable", said.into(), Some(said.into()))
        );
        let other = "The tests did not pass after three rounds.";
        assert_eq!(
            explain(other, None),
            ("other", other.into(), Some(other.into()))
        );
        let long = "Your settings say never for reading files. The agent did it without asking, so the task was stopped; what it already did may have taken effect, and anything it read may have reached the model.";
        let (id, sentence, detail) = explain(long, None);
        assert_eq!((id, sentence.as_str()), ("stopped_by_settings", SETTINGS));
        assert_eq!(
            detail.as_deref(),
            Some("Your settings say never for reading files.")
        );
        // What the run itself knew goes before what its sentence says.
        assert_eq!(
            explain(
                "The coding harness stopped unexpectedly.",
                Some("assistant_unreachable")
            )
            .1,
            UNREACHABLE
        );
    }
}
