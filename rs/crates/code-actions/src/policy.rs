//! The Always / Ask / Never profile of the Code harness (sbstndalton/noevia#4089): the seven
//! categories a person sets, what each mode may be, how an action class maps onto a category, and
//! how a stored profile changes the decision `decide` reached.
//!
//! Pure and host-free: the route that stores the profile (`GET`/`PUT /api/code/policy`) and the
//! session that enforces it both use this one file, so what the panel can save and what the
//! harness follows cannot drift apart.
//!
//! The rules, all enforced here and not only in the web client:
//! - `Never` refuses the call, whatever else was decided (a deny stays a deny).
//! - `Always` never applies to a write category (`edit_workspace`, `shell`, `os_actions`): a stored
//!   or requested `always` there reads back as `ask`.
//! - `Always` only turns a question into an allow for a plain, readable, standable call: a
//!   compound command, one the harness did not describe, or a delete / push never gets it.
//! - A stored value this file does not know reads as `ask`; a profile that cannot be read means
//!   every call asks (the decision is never made more permissive on a failure).
//! - A category with no stored row keeps today's behaviour: reading is allowed, everything else
//!   asks. A person who has saved the panel has a row for every category.
//!
//! A profile is stored in the per-user `tool_policies` table as the rows `code:<category>` with
//! the modes `allow | ask | block` (`always | ask | never` here).

use crate::Action;

/// The categories, in the order the panel lists them.
pub const CATEGORIES: [&str; 7] = [
    "read_workspace",
    "edit_workspace",
    "shell",
    "network",
    "read_outside_workspace",
    "mcp_tools",
    "os_actions",
];

/// The `tool_policies.tool` prefix of a category's row.
pub const KEY_PREFIX: &str = "code:";

/// The `tool_policies.tool` of a category.
pub fn tool_key(category: &str) -> String {
    format!("{KEY_PREFIX}{category}")
}

/// The category a `tool_policies.tool` names, if it is one of ours.
pub fn category_of_key(tool: &str) -> Option<&'static str> {
    let name = tool.strip_prefix(KEY_PREFIX)?;
    CATEGORIES.iter().copied().find(|c| *c == name)
}

/// Whether the category writes (edits, commands, package installs, devices): never `always`.
pub fn is_write(category: &str) -> bool {
    matches!(category, "edit_workspace" | "shell" | "os_actions")
}

/// What a person chose for a category.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Always,
    Ask,
    Never,
}

impl Mode {
    /// The word the web client and the route use.
    pub fn name(self) -> &'static str {
        match self {
            Mode::Always => "always",
            Mode::Ask => "ask",
            Mode::Never => "never",
        }
    }

    /// The `tool_policies.mode` it is stored as (`policy-leaves` `Allow | Ask | Block`).
    pub fn stored(self) -> &'static str {
        match self {
            Mode::Always => "allow",
            Mode::Ask => "ask",
            Mode::Never => "block",
        }
    }

    /// The mode a request names (`always | ask | never`); anything else is `None`.
    pub fn from_name(name: &str) -> Option<Mode> {
        match name {
            "always" => Some(Mode::Always),
            "ask" => Some(Mode::Ask),
            "never" => Some(Mode::Never),
            _ => None,
        }
    }

    /// The mode a stored row holds (`allow | ask | block`); anything else is `None`.
    pub fn from_stored(stored: &str) -> Option<Mode> {
        match stored {
            "allow" => Some(Mode::Always),
            "ask" => Some(Mode::Ask),
            "block" => Some(Mode::Never),
            _ => None,
        }
    }
}

/// The mode a category has until a person chooses one: what the harness does today (reading is
/// allowed, everything else asks).
pub fn default_mode(category: &str) -> Mode {
    match category {
        "read_workspace" | "read_outside_workspace" => Mode::Always,
        _ => Mode::Ask,
    }
}

/// `mode` as the category may hold it: a write category is never `always`.
pub fn clamp(category: &str, mode: Mode) -> Mode {
    if mode == Mode::Always && is_write(category) {
        Mode::Ask
    } else {
        mode
    }
}

/// One person's stored choices: `None` is a category with no row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    chosen: [Option<Mode>; 7],
}

impl Profile {
    /// Reads `(tool, stored mode)` rows; rows that are not ours are ignored, a stored mode this
    /// file does not know reads as `ask`, and `allow` on a write category reads as `ask`.
    pub fn from_rows<'a>(rows: impl IntoIterator<Item = (&'a str, &'a str)>) -> Profile {
        let mut profile = Profile::default();
        for (tool, stored) in rows {
            let Some(category) = category_of_key(tool) else {
                continue;
            };
            let mode = clamp(category, Mode::from_stored(stored).unwrap_or(Mode::Ask));
            if let Some(i) = CATEGORIES.iter().position(|c| *c == category) {
                if let Some(slot) = profile.chosen.get_mut(i) {
                    *slot = Some(mode);
                }
            }
        }
        profile
    }

    /// What the person chose for the category, `None` for no row.
    pub fn explicit(&self, category: &str) -> Option<Mode> {
        CATEGORIES
            .iter()
            .position(|c| *c == category)
            .and_then(|i| self.chosen.get(i).copied().flatten())
    }

    /// The category's mode: the person's choice, or the default.
    pub fn mode(&self, category: &str) -> Mode {
        CATEGORIES
            .iter()
            .position(|c| *c == category)
            .and_then(|i| self.chosen.get(i).copied().flatten())
            .unwrap_or_else(|| default_mode(category))
    }
}

/// The profile a request body asks to store: one mode per category, in [`CATEGORIES`] order.
/// A missing, unknown or non-text value is `ask`. A write category asked to be `always` is
/// refused (`Err` names it): the request is wrong, and nothing is stored.
/// `lookup` returns what the body says for a category (`None` when it does not).
pub fn requested(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Vec<(&'static str, Mode)>, &'static str> {
    CATEGORIES
        .iter()
        .map(|c| {
            let mode = lookup(c)
                .and_then(|v| Mode::from_name(&v))
                .unwrap_or(Mode::Ask);
            if clamp(c, mode) == mode {
                Ok((*c, mode))
            } else {
                Err(*c)
            }
        })
        .collect()
}

/// The category an action class falls under (`outside`: the path is outside the task's
/// workspace). `None` for a call that does nothing.
pub fn category_for(action: Action, outside: bool) -> Option<&'static str> {
    match action {
        Action::None => None,
        Action::Read if outside => Some("read_outside_workspace"),
        Action::Read => Some("read_workspace"),
        Action::Edit | Action::Delete => Some("edit_workspace"),
        Action::Execute | Action::GitPush => Some("shell"),
        Action::Network => Some("network"),
        Action::Install | Action::Browser => Some("os_actions"),
        Action::External => Some("mcp_tools"),
    }
}

/// How a person says a category in a refusal.
fn label(category: &str) -> &'static str {
    match category {
        "read_workspace" => "reading files in the workspace",
        "edit_workspace" => "editing files in the workspace",
        "shell" => "running commands",
        "network" => "using the network",
        "read_outside_workspace" => "reading files outside the workspace",
        "mcp_tools" => "using connected tools and accounts",
        _ => "installing software or using the computer",
    }
}

/// What a refusal says when the profile says never for `category`.
pub fn never_reason(category: &str) -> String {
    format!("Your Code settings say never for {}.", label(category))
}

/// What the decision was before the profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Allow,
    Ask,
}

/// The profile as the harness could read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Known {
    Profile(Profile),
    /// The store did not answer: nothing is made more permissive.
    Unreadable,
}

/// What the call is, as far as the profile cares.
#[derive(Clone, Copy, Debug)]
pub struct Call<'a> {
    pub categories: &'a [&'static str],
    /// The harness described exactly what it will run.
    pub readable: bool,
    /// One plain call, not a compound command.
    pub simple: bool,
    /// A standing approval may apply (not a delete or a push).
    pub standable: bool,
}

/// What the profile makes of the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The call is refused; the reason is for the person and the agent.
    Deny(String),
    Ask,
    Allow,
}

/// Applies the profile to a call that `decide` did not already deny.
pub fn apply(base: Base, call: &Call<'_>, known: &Known) -> Outcome {
    let Known::Profile(profile) = known else {
        return Outcome::Ask;
    };
    if let Some(never) = call
        .categories
        .iter()
        .find(|c| profile.mode(c) == Mode::Never)
    {
        return Outcome::Deny(never_reason(never));
    }
    let modes: Vec<Mode> = call.categories.iter().map(|c| profile.mode(c)).collect();
    match base {
        Base::Allow if modes.contains(&Mode::Ask) => Outcome::Ask,
        Base::Allow => Outcome::Allow,
        Base::Ask => {
            // Only what the person chose settles a question: a default never does.
            let all_always = !call.categories.is_empty()
                && call
                    .categories
                    .iter()
                    .all(|c| profile.explicit(c) == Some(Mode::Always) && !is_write(c));
            if all_always && call.readable && call.simple && call.standable {
                Outcome::Allow
            } else {
                Outcome::Ask
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn rows(items: &[(&str, &str)]) -> Profile {
        Profile::from_rows(items.iter().copied())
    }

    fn call<'a>(categories: &'a [&'static str]) -> Call<'a> {
        Call {
            categories,
            readable: true,
            simple: true,
            standable: true,
        }
    }

    fn known(items: &[(&str, &str)]) -> Known {
        Known::Profile(rows(items))
    }

    #[test]
    fn a_write_category_is_never_always() {
        for c in CATEGORIES {
            assert_eq!(clamp(c, Mode::Always) == Mode::Always, !is_write(c), "{c}");
        }
        // Stored `allow` on a write category (written by something else) reads as ask.
        let p = rows(&[("code:shell", "allow"), ("code:network", "allow")]);
        assert_eq!(p.mode("shell"), Mode::Ask);
        assert_eq!(p.mode("network"), Mode::Always);
    }

    #[test]
    fn a_request_refuses_an_always_write_and_reads_unknown_values_as_ask() {
        let body = |c: &str| match c {
            "read_workspace" => Some("always".to_owned()),
            "network" => Some("never".to_owned()),
            "edit_workspace" => Some("yolo".to_owned()),
            "shell" => Some("7".to_owned()),
            _ => None,
        };
        let got = requested(body).unwrap();
        let mode = |c: &str| got.iter().find(|(n, _)| *n == c).map(|(_, m)| *m);
        assert_eq!(got.len(), 7);
        assert_eq!(mode("read_workspace"), Some(Mode::Always));
        assert_eq!(mode("shell"), Some(Mode::Ask));
        assert_eq!(mode("network"), Some(Mode::Never));
        assert_eq!(mode("edit_workspace"), Some(Mode::Ask));
        assert_eq!(mode("mcp_tools"), Some(Mode::Ask));
        for write in ["edit_workspace", "shell", "os_actions"] {
            let asked = |c: &str| (c == write).then(|| "always".to_owned());
            assert_eq!(requested(asked), Err(write));
        }
    }

    #[test]
    fn unknown_stored_values_and_foreign_rows() {
        let p = rows(&[
            ("code:network", "banana"),
            ("code:nonsense", "block"),
            ("drive_search_files", "block"),
        ]);
        assert_eq!(p.mode("network"), Mode::Ask);
        assert_eq!(p.mode("mcp_tools"), Mode::Ask);
        assert_eq!(category_of_key("code:nonsense"), None);
        assert_eq!(category_of_key("code:shell"), Some("shell"));
    }

    #[test]
    fn no_profile_keeps_what_the_harness_does_today() {
        let none = known(&[]);
        // Reading was allowed and stays allowed.
        assert_eq!(
            apply(Base::Allow, &call(&["read_workspace"]), &none),
            Outcome::Allow
        );
        assert_eq!(
            apply(Base::Allow, &call(&["read_outside_workspace"]), &none),
            Outcome::Allow
        );
        // Everything else asked and still asks.
        for c in [
            "edit_workspace",
            "shell",
            "network",
            "mcp_tools",
            "os_actions",
        ] {
            assert_eq!(apply(Base::Ask, &call(&[c]), &none), Outcome::Ask, "{c}");
        }
    }

    #[test]
    fn a_default_never_settles_a_question() {
        // Reading is Always by default, but a read the harness could not describe still asks.
        let none = known(&[]);
        assert_eq!(
            apply(Base::Ask, &call(&["read_workspace"]), &none),
            Outcome::Ask
        );
        let chosen = known(&[("code:read_workspace", "allow")]);
        assert_eq!(
            apply(Base::Ask, &call(&["read_workspace"]), &chosen),
            Outcome::Allow
        );
    }

    #[test]
    fn never_refuses_even_what_was_allowed_or_a_question() {
        let p = known(&[("code:read_workspace", "block"), ("code:shell", "block")]);
        assert!(matches!(
            apply(Base::Allow, &call(&["read_workspace"]), &p),
            Outcome::Deny(_)
        ));
        assert!(matches!(
            apply(Base::Ask, &call(&["shell", "network"]), &p),
            Outcome::Deny(_)
        ));
        // One never among several is enough.
        let Outcome::Deny(why) = apply(Base::Ask, &call(&["network", "shell"]), &p) else {
            return;
        };
        assert!(why.contains("running commands"), "{why}");
    }

    #[test]
    fn ask_on_a_read_makes_a_card() {
        let p = known(&[("code:read_workspace", "ask")]);
        assert_eq!(
            apply(Base::Allow, &call(&["read_workspace"]), &p),
            Outcome::Ask
        );
    }

    #[test]
    fn always_allows_only_a_plain_readable_standable_call() {
        let p = known(&[("code:network", "allow"), ("code:read_workspace", "allow")]);
        assert_eq!(apply(Base::Ask, &call(&["network"]), &p), Outcome::Allow);
        for broken in [
            Call {
                readable: false,
                ..call(&["network"])
            },
            Call {
                simple: false,
                ..call(&["network"])
            },
            Call {
                standable: false,
                ..call(&["network"])
            },
        ] {
            assert_eq!(apply(Base::Ask, &broken, &p), Outcome::Ask);
        }
        // A command that also runs something is a shell call, which cannot be always.
        assert_eq!(
            apply(Base::Ask, &call(&["network", "shell"]), &p),
            Outcome::Ask
        );
        // A call with no category is left as it was.
        assert_eq!(apply(Base::Ask, &call(&[]), &p), Outcome::Ask);
        assert_eq!(apply(Base::Allow, &call(&[]), &p), Outcome::Allow);
    }

    #[test]
    fn an_unreadable_profile_never_allows() {
        assert_eq!(
            apply(Base::Allow, &call(&["read_workspace"]), &Known::Unreadable),
            Outcome::Ask
        );
        assert_eq!(
            apply(Base::Ask, &call(&["network"]), &Known::Unreadable),
            Outcome::Ask
        );
    }

    #[test]
    fn every_action_has_a_category_and_writes_are_write_categories() {
        use Action::*;
        for a in [
            Read, Edit, Execute, Install, Network, Delete, GitPush, Browser, External,
        ] {
            assert!(category_for(a, false).is_some(), "{a:?}");
        }
        assert_eq!(category_for(None, false), Option::None);
        assert_eq!(category_for(Read, true), Some("read_outside_workspace"));
        for a in [Edit, Delete, Execute, GitPush, Install, Browser] {
            let c = category_for(a, false).unwrap_or("");
            assert!(is_write(c), "{a:?} -> {c}");
        }
    }
}
