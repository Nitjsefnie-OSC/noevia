//! The models a signed-in program can be asked for by name: only names the pinned program itself gives or documents.
//!
//! [`documented`] is for exact versions of a program (the one in `deploy/cli-runner/pins.env` and the one before it):
//! any other version, or a program that publishes no list for its version, is `None`, never a guess. A pin bump
//! turns `the_lists_are_for_the_pinned_versions` red until the list here was read again.

use crate::Cli;
use serde::{Deserialize, Serialize};

/// One model a program takes: the name it is asked for by, and the name people read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
}

impl Model {
    /// Whether the id can be picked in a chat and be sent on a turn ([`crate::TurnRequest::is_valid`]), and the name shown.
    pub fn is_valid(&self) -> bool {
        let id = &self.id;
        id.len() <= 80
            && id.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
            && !id.contains("..")
            && !self.name.trim().is_empty()
            && self.name.chars().count() <= 80
            && !self.name.chars().any(char::is_control)
    }
}

/// The pinned versions (`deploy/cli-runner/pins.env`).
pub const CLAUDE_VERSION: &str = "2.1.358";
pub const CODEX_VERSION: &str = "0.180.0";

/// The names of one version of a program: `(id, name)`, in its order.
type Names = &'static [(&'static str, &'static str)];

/// Claude Code's model aliases (code.claude.com/docs/en/model-config, "Model aliases"), named after the model each one
/// is in that version (the same page's "Version history", Anthropic API; `sidecar/test/claude-turn-pinned.test.mjs`
/// asks the pinned program itself). Left out: `default` (the row itself), `best` (the same as `opus`), `opusplan` (plan
/// mode only) and the `[1m]` forms (not a name a chat's pick can carry).
///
/// The version before the pinned one stays: the app and the runner are rolled at different times, and the app goes by
/// the version the runner reports. Drop it at the next bump.
const CLAUDE: &[(&str, Names)] = &[
    (
        CLAUDE_VERSION,
        &[
            ("opus", "Opus 5.6"),
            ("sonnet", "Sonnet 5.6"),
            ("haiku", "Haiku 5.5"),
            ("fable", "Fable 5.2"),
        ],
    ),
    (
        "2.1.345",
        &[
            ("opus", "Opus 5.5"),
            ("sonnet", "Sonnet 5.5"),
            ("haiku", "Haiku 5.5"),
            ("fable", "Fable 5.2"),
        ],
    ),
];

/// The catalogue built into codex (github.com/openai/codex, tags rust-v0.180.0 and rust-v0.177.4, the same in both:
/// `codex-rs/models-manager/models.json`): the entries it lists (`"visibility": "list"`), in its order.
const CODEX_NAMES: Names = &[
    ("gpt-6.3-astra", "GPT-6.3-Astra"),
    ("gpt-6.2-sol", "GPT-6.2-Sol"),
    ("gpt-6.2-astra", "GPT-6.2-Astra"),
    ("gpt-6.1-terra", "GPT-6.1 Terra"),
    ("gpt-6.1-sol", "GPT-6.1-Sol"),
    ("gpt-6-astra", "GPT-6-Astra"),
    ("gpt-6-sol", "GPT-6-Sol"),
    ("gpt-6-luna", "GPT-6-Luna"),
    ("gpt-5.6-sol", "GPT-5.6-Sol"),
    ("gpt-5.6-terra", "GPT-5.6-Terra"),
    ("gpt-5.6-luna", "GPT-5.6-Luna"),
    ("gpt-5.5", "GPT-5.5"),
];
/// The version before the pinned one stays, as for [`CLAUDE`].
const CODEX: &[(&str, Names)] = &[(CODEX_VERSION, CODEX_NAMES), ("0.177.4", CODEX_NAMES)];

/// The models exactly this version of `cli` takes by name. `None`: not known for it. (agy names its models only in
/// a session's own answer.)
pub fn documented(cli: Cli, version: Option<&str>) -> Option<Vec<Model>> {
    let lists = match cli {
        Cli::Claude => CLAUDE,
        Cli::Codex => CODEX,
        Cli::Agy | Cli::Freebuff => return None,
    };
    let (_, list) = lists.iter().find(|(v, _)| version == Some(*v))?;
    let model = |(id, name): &(&str, &str)| Model {
        id: (*id).to_owned(),
        name: (*name).to_owned(),
    };
    Some(list.iter().map(model).collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Read when the test runs, not when it compiles: the build host's copy of the checkout has no `.env` files, and
    /// there this check says that it was skipped.
    #[test]
    fn the_lists_are_for_the_pinned_versions() {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../deploy/cli-runner/pins.env"
        );
        let Ok(pins) = std::fs::read_to_string(file) else {
            eprintln!("skipped: no pins.env here");
            return;
        };
        for (key, ours) in [
            ("CLAUDE_VERSION=", CLAUDE_VERSION),
            ("CODEX_VERSION=", CODEX_VERSION),
        ] {
            let pinned = pins.lines().find_map(|l| l.strip_prefix(key));
            assert_eq!(
                pinned,
                Some(ours),
                "{key} moved: read its model names again"
            );
        }
    }

    #[test]
    fn every_listed_model_can_be_picked_and_sent() {
        let versions = |cli, lists: &[(&'static str, Names)]| {
            lists.iter().map(|l| (cli, l.0)).collect::<Vec<_>>()
        };
        for (cli, version) in [versions(Cli::Claude, CLAUDE), versions(Cli::Codex, CODEX)].concat()
        {
            let list = documented(cli, Some(version)).unwrap();
            for (i, m) in list.iter().enumerate() {
                assert!(m.is_valid(), "{m:?}");
                assert!(!list.iter().skip(i + 1).any(|o| o.id == m.id), "{m:?}");
                let turn = crate::TurnRequest {
                    prompt: "x".into(),
                    model: Some(m.id.clone()),
                    effort: None,
                };
                assert!(turn.is_valid(), "{m:?}");
            }
        }
    }

    /// The app goes by the version the runner reports, so before a roll "opus" is still named after the older model.
    #[test]
    fn a_name_says_the_model_the_reported_version_runs() {
        let names = |version| -> Vec<String> {
            let list = documented(Cli::Claude, Some(version)).unwrap();
            list.into_iter().map(|m| m.name).collect()
        };
        assert_eq!(
            names("2.1.358"),
            ["Opus 5.6", "Sonnet 5.6", "Haiku 5.5", "Fable 5.2"]
        );
        assert_eq!(
            names("2.1.345"),
            ["Opus 5.5", "Sonnet 5.5", "Haiku 5.5", "Fable 5.2"]
        );
    }

    #[test]
    fn another_version_or_a_program_without_a_list_is_unknown() {
        for between in ["9.9.9", "2.1.352", "2.1.35"] {
            assert_eq!(documented(Cli::Claude, Some(between)), None);
        }
        assert_eq!(documented(Cli::Codex, None), None);
        for cli in [Cli::Agy, Cli::Freebuff] {
            assert_eq!(documented(cli, Some("1.5.31")), None);
        }
    }

    #[test]
    fn a_name_that_cannot_be_sent_or_shown_is_not_a_model() {
        let model = |id: &str, name: &str| Model {
            id: id.into(),
            name: name.into(),
        };
        assert!(model("gemini-3.1-pro", "Gemini 3.1 Pro").is_valid());
        let long = "x".repeat(81);
        for (id, name) in [
            ("", "x"),
            ("-x", "x"),
            ("a b", "x"),
            ("a/b", "x"),
            ("a..b", "x"),
            ("opus[1m]", "x"),
            (long.as_str(), "x"),
            ("a", " "),
            ("a", "x\ny"),
            ("a", long.as_str()),
        ] {
            assert!(!model(id, name).is_valid(), "{id:?} {name:?}");
        }
    }
}
