//! Which subscription sign-ins (Claude, ChatGPT, Gemini) an account has turned off (S4a). The switch is a
//! preference: turning a sign-in off or on never touches the sign-in itself (its credentials live in the CLI
//! runner's per-account home and are not read or written here). It is kept apart from the provider rows, which
//! hold sealed keys.
//!
//! `users/<id>/cli-provider-prefs.json`: `{ "disabled": ["claude", ...] }`. A sign-in is on unless it is named
//! there, so an account that never used the switch, and every account from before it, is unchanged.
//!
//! Reads fail closed: a file that exists but cannot be read as this shape (or at all) turns every sign-in off
//! for that read, so a damaged file can never quietly turn a switched-off sign-in back on. A write refuses such a
//! file and never replaces it for a switch-on. The one way out of a damaged file is to turn a sign-in off: that
//! rewrites the file with every sign-in off, which is exactly what the damaged file already meant, so nothing is
//! ever turned on by it. The account then turns back on what it wants, one at a time.
//!
//! A turn already running when a sign-in is switched off finishes: the switch is read when a turn starts, and it
//! never signs out or stops a program that is already answering.

use crate::lock;
use crate::store::{self, StoreError};
use js_json::JValue;
use std::path::Path;

/// The account's file, in its user directory.
pub const FILE: &str = "cli-provider-prefs.json";

/// The sign-in names a switch can name (`cli_runner_proto::Cli::as_str` of the CLIs that run turns).
pub const SWITCHABLE: &[&str] = &["claude", "codex", "agy"];

/// What a read found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prefs {
    /// These are switched off.
    Off(Vec<String>),
    /// The file is there but unreadable: every sign-in counts as off.
    Unreadable,
}

impl Prefs {
    /// Whether `cli` is switched off.
    pub fn is_off(&self, cli: &str) -> bool {
        match self {
            Prefs::Off(names) => names.iter().any(|n| n == cli),
            Prefs::Unreadable => true,
        }
    }
}

fn off_of(doc: &JValue) -> Option<Vec<String>> {
    let JValue::Arr(items) = doc.get("disabled") else {
        return None;
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let name = item.as_str()?;
        if SWITCHABLE.contains(&name) && !out.iter().any(|n| n == name) {
            out.push(name.to_owned());
        }
    }
    Some(out)
}

/// The bytes written: `JSON.stringify({ disabled }, null, 2)`.
pub fn serialise(off: &[String]) -> String {
    let names = off.iter().map(|n| JValue::from(n.as_str())).collect();
    js_json::wtf16::stringify_pretty(&JValue::obj([("disabled", JValue::Arr(names))]))
        .unwrap_or_default()
}

/// The account's switches as a reader sees them now.
pub fn read_user(dir: &Path) -> Prefs {
    let file = dir.join(FILE);
    match std::fs::metadata(&file) {
        Ok(_) => match store::read_json(&file) {
            Ok(Some(doc)) => off_of(&doc).map_or(Prefs::Unreadable, Prefs::Off),
            _ => Prefs::Unreadable,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Prefs::Off(Vec::new()),
        Err(_) => Prefs::Unreadable,
    }
}

/// Turns `cli` on or off: one read-modify-write under the file's lock with an atomic write. Returns the
/// switches after the change. The user's directory must exist ([`StoreError::Gone`]: the account was removed).
/// A file that exists but is not this shape is [`StoreError::Corrupt`] and is left as it is.
pub fn set_enabled(
    dir: &Path,
    switch: server_store::RustProjects,
    cli: &str,
    enabled: bool,
) -> Result<Vec<String>, StoreError> {
    store::existing(dir)?;
    let file = dir.join(FILE);
    let _held = lock::acquire(&file).map_err(|e| store::gone_if_missing(StoreError::from(e)))?;
    let found = match std::fs::metadata(&file) {
        Ok(_) => match store::read_json(&file) {
            Ok(Some(doc)) => off_of(&doc),
            Ok(None) | Err(StoreError::Corrupt | StoreError::Unsupported) => None,
            Err(e) => return Err(e),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
        Err(e) => return Err(StoreError::Io(e)),
    };
    let Some(mut off) = found else {
        // Damaged: only a switch-off may replace it, and then with everything off (what it already meant).
        if enabled {
            return Err(StoreError::Corrupt);
        }
        let all: Vec<String> = SWITCHABLE.iter().map(|n| (*n).to_owned()).collect();
        server_store::json::write_shared_projects(dir, FILE, &serialise(&all), switch)
            .map_err(|e| store::gone_if_missing(StoreError::Write(e)))?;
        return Ok(all);
    };
    let was_off = off.iter().any(|n| n == cli);
    if enabled != was_off {
        return Ok(off);
    }
    if enabled {
        off.retain(|n| n != cli);
    } else {
        off.push(cli.to_owned());
    }
    server_store::json::write_shared_projects(dir, FILE, &serialise(&off), switch)
        .map_err(|e| store::gone_if_missing(StoreError::Write(e)))?;
    Ok(off)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn on() -> server_store::RustProjects {
        server_store::RustProjects::owned()
    }

    #[test]
    fn nothing_is_off_until_someone_switches_it_and_the_switch_is_its_own_file() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        assert_eq!(read_user(dir), Prefs::Off(vec![]));
        std::fs::write(dir.join("providers.json"), r#"{"providers":[]}"#).unwrap();
        set_enabled(dir, on(), "agy", false).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("providers.json")).unwrap(),
            r#"{"providers":[]}"#
        );
        let read = read_user(dir);
        assert!(read.is_off("agy"));
        assert!(!read.is_off("claude"));
        assert!(!read.is_off("codex"));
        set_enabled(dir, on(), "agy", true).unwrap();
        assert_eq!(read_user(dir), Prefs::Off(vec![]));
    }

    #[test]
    fn switching_twice_is_one_name_and_each_name_is_its_own() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        set_enabled(dir, on(), "claude", false).unwrap();
        set_enabled(dir, on(), "claude", false).unwrap();
        set_enabled(dir, on(), "codex", false).unwrap();
        assert_eq!(
            read_user(dir),
            Prefs::Off(vec!["claude".into(), "codex".into()])
        );
        set_enabled(dir, on(), "claude", true).unwrap();
        assert_eq!(read_user(dir), Prefs::Off(vec!["codex".into()]));
    }

    #[test]
    fn a_damaged_file_counts_as_everything_off_and_is_never_replaced() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let file = dir.join(FILE);
        for text in [
            "not json",
            "[1]",
            r#"{"disabled":"claude"}"#,
            r#"{"disabled":[1]}"#,
        ] {
            std::fs::write(&file, text).unwrap();
            let read = read_user(dir);
            assert_eq!(read, Prefs::Unreadable, "{text}");
            assert!(read.is_off("claude"), "{text}");
            assert!(matches!(
                set_enabled(dir, on(), "claude", true),
                Err(StoreError::Corrupt)
            ));
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        }
    }

    #[test]
    fn a_damaged_file_is_reset_to_everything_off_by_a_switch_off_and_never_by_a_switch_on() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let file = dir.join(FILE);
        std::fs::write(&file, "not json").unwrap();
        assert!(matches!(
            set_enabled(dir, on(), "claude", true),
            Err(StoreError::Corrupt)
        ));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "not json");
        let off = set_enabled(dir, on(), "codex", false).unwrap();
        assert_eq!(
            off.len(),
            SWITCHABLE.len(),
            "nothing was turned on by the reset"
        );
        let read = read_user(dir);
        assert!(SWITCHABLE.iter().all(|n| read.is_off(n)));
        set_enabled(dir, on(), "claude", true).unwrap();
        let read = read_user(dir);
        assert!(!read.is_off("claude") && read.is_off("codex") && read.is_off("agy"));
    }

    #[test]
    fn unknown_names_are_dropped_and_a_missing_directory_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        std::fs::write(dir.join(FILE), r#"{"disabled":["claude","nope","claude"]}"#).unwrap();
        assert_eq!(read_user(dir), Prefs::Off(vec!["claude".into()]));
        let gone = dir.join("removed");
        assert!(matches!(
            set_enabled(&gone, on(), "claude", false),
            Err(StoreError::Gone)
        ));
        assert!(!gone.exists());
    }
}
