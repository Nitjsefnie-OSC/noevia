//! The supervisor's view of its environment: a snapshot it edits (scrubs) and hands to every
//! process it starts, so an inherited value never reaches a child the script would have unset.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

/// Values only the supervisor may set; an inherited copy is dropped before anything runs.
/// (Same list as build/web-supervisor.sh's `unset` line.)
pub const SCRUBBED: &[&str] = &[
    "NOEVIA_RUST_AUTH_CONFIRMED",
    "NOEVIA_RUST_PROJECTS_CONFIRMED",
    "NOEVIA_RUST_PROJECT_CHATS_CONFIRMED",
    "NOEVIA_RUST_FREE_CHATS_CONFIRMED",
    "NOEVIA_RUST_USAGE_CONFIRMED",
    "NOEVIA_RUST_SAMPLING_SETTINGS_CONFIRMED",
    "NOEVIA_RUST_REASONING_SETTINGS_CONFIRMED",
    "NOEVIA_RUST_ROUTING_MODE_CONFIRMED",
    "NOEVIA_RUST_ROUTING_DEFAULT_CONFIRMED",
    "NOEVIA_RUST_STATS_CONFIRMED",
    "NOEVIA_RUST_EXPORT_CONFIRMED",
    "NOEVIA_RUST_STORAGE_READS_CONFIRMED",
    "NOEVIA_RUST_STORAGE_BROWSE_CONFIRMED",
    "NOEVIA_RUST_CHATGPT_STATUS_CONFIRMED",
    "NOEVIA_RUST_PROJECT_WRITES_CONFIRMED",
    "NOEVIA_RUST_PROJECT_STORE_CONFIRMED",
    "NOEVIA_PROJECT_STORE_PORT",
    "NOEVIA_PROJECT_STORE_TOKEN",
    "NOEVIA_PROJECT_STORE_TOKEN_FD",
    "NOEVIA_PROJECT_STORE_TOKEN_FILE",
    "NOEVIA_OWNER_LOOP_SIGNING_KEY",
    "NOEVIA_OWNER_LOOP_SIGNING_KEY_FD",
    "NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE",
    "NOEVIA_OWNER_LOOP_VERIFY_KEY",
    "NOEVIA_OWNER_LOOP_VERIFY_KEY_FD",
    "NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE",
    "NOEVIA_OWNER_LOOP_SECRET",
    "NOEVIA_OWNER_LOOP_SECRET_FD",
    "NOEVIA_OWNER_LOOP_SECRET_FILE",
    "NOEVIA_FRONT_CLIENT_IP",
    "NOEVIA_FRONT_WRITE_FENCE",
    "NOEVIA_LEGACY_CLAIM_BIN",
    "NOEVIA_START_ID",
    "NOEVIA_FRONT_ONLY",
];

/// Retired deployment switches (sbstndalton/noevia#1071): a leftover only warns and reaches no process.
pub const RETIRED: &[&str] = &[
    "NOEVIA_RUST_AUTH",
    "NOEVIA_RUST_USAGE",
    "NOEVIA_RUST_SAMPLING_SETTINGS",
    "NOEVIA_RUST_REASONING_SETTINGS",
    "NOEVIA_RUST_ROUTING_MODE",
    "NOEVIA_RUST_ROUTING_DEFAULT",
    "NOEVIA_RUST_STATS",
    "NOEVIA_RUST_EXPORT",
    "NOEVIA_RUST_CHATGPT_STATUS",
    "NOEVIA_RUST_STORAGE_READS",
    "NOEVIA_RUST_STORAGE_BROWSE",
    "NOEVIA_RUST_PROJECTS",
    "NOEVIA_RUST_PROJECT_WRITES",
];

/// Every variable the supervisor itself reads.
pub const READ: &[&str] = &[
    "CODE_HARNESS_COMMAND",
    "CODE_HARNESS_ENDPOINT",
    "CODE_HARNESS_USER",
    "COWORK_CODE_NET_ADDR",
    "COWORK_DAV_PORT",
    "NODE_OPTIONS",
    "NOEVIA_ALLOW_UNSAFE_CODE_SPAWN",
    "NOEVIA_CODE_WORKTREE_HELPER_SOCKET",
    "NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE",
    "NOEVIA_FEATURE_CODE_HARNESS",
    "NOEVIA_FRONT",
    "NOEVIA_OWNER_LOOP",
    "NOEVIA_OWNER_LOOP_STATE_DIR",
    "NOEVIA_SERVER_BIN",
    "OPENSSL_CONF",
    "PATH",
    "UI_DATA_DIR",
    "UI_HOST",
    "UI_PORT",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    vars: BTreeMap<OsString, OsString>,
}

impl Env {
    pub fn from_process() -> Self {
        Self {
            vars: std::env::vars_os().collect(),
        }
    }

    pub fn from_pairs<K: Into<OsString>, V: Into<OsString>>(
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        Self {
            vars: pairs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        }
    }

    /// `${NAME+set}`: present, even when empty.
    pub fn is_set(&self, name: &str) -> bool {
        self.vars.contains_key(OsStr::new(name))
    }

    /// Refuses a value in [`READ`] that is not UTF-8: [`Env::get`] could only read it as empty.
    pub fn readable(&self) -> Result<(), String> {
        for name in READ {
            if self
                .vars
                .get(OsStr::new(name))
                .is_some_and(|v| v.to_str().is_none())
            {
                return Err(format!(
                    "web-supervisor: {name} is not valid text (UTF-8); refusing to start"
                ));
            }
        }
        Ok(())
    }

    /// `${NAME:-}`: the value, or empty when unset. Values that are not UTF-8 read as empty (see [`Env::readable`]).
    pub fn get(&self, name: &str) -> &str {
        self.vars
            .get(OsStr::new(name))
            .and_then(|v| v.to_str())
            .unwrap_or("")
    }

    /// `${NAME:-default}`: unset or empty both give the default.
    pub fn get_or<'a>(&'a self, name: &str, default: &'a str) -> &'a str {
        match self.get(name) {
            "" => default,
            v => v,
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.vars.remove(OsStr::new(name));
    }

    pub fn vars(&self) -> impl Iterator<Item = (&OsString, &OsString)> {
        self.vars.iter()
    }

    /// The script's prologue: drop the supervisor-only values, warn about and drop each retired
    /// switch. Returns the warnings in the script's order.
    pub fn scrub(&mut self) -> Vec<String> {
        for name in SCRUBBED {
            self.remove(name);
        }
        let mut warnings = Vec::new();
        for name in RETIRED {
            if self.is_set(name) {
                warnings.push(format!(
                    "web-supervisor: {name} is retired (sbstndalton/noevia#1071) and ignored; remove it from the environment"
                ));
                self.remove(name);
            }
        }
        warnings
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_unset_read_the_same_for_defaults_but_not_for_is_set() {
        let env = Env::from_pairs([("A", ""), ("B", "x")]);
        assert!(env.is_set("A"));
        assert!(!env.is_set("C"));
        assert_eq!(env.get_or("A", "d"), "d");
        assert_eq!(env.get_or("C", "d"), "d");
        assert_eq!(env.get_or("B", "d"), "x");
    }

    #[test]
    fn scrub_drops_confirmations_and_warns_for_each_retired_switch_even_empty() {
        let mut env = Env::from_pairs([
            ("NOEVIA_RUST_AUTH_CONFIRMED", "1"),
            ("NOEVIA_START_ID", "spoof"),
            ("NOEVIA_PROJECT_STORE_TOKEN", "spoof-token"),
            ("NOEVIA_PROJECT_STORE_TOKEN_FD", "7"),
            ("NOEVIA_PROJECT_STORE_TOKEN_FILE", "/tmp/spoof"),
            ("NOEVIA_OWNER_LOOP_SIGNING_KEY", "spoof-signing"),
            ("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD", "4"),
            ("NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE", "/tmp/spoof-signing"),
            ("NOEVIA_OWNER_LOOP_VERIFY_KEY", "spoof-verify"),
            ("NOEVIA_OWNER_LOOP_VERIFY_KEY_FD", "5"),
            ("NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE", "/tmp/spoof-verify"),
            ("NOEVIA_OWNER_LOOP_SECRET", "spoof-loop"),
            ("NOEVIA_OWNER_LOOP_SECRET_FD", "6"),
            ("NOEVIA_OWNER_LOOP_SECRET_FILE", "/tmp/spoof-loop"),
            ("NOEVIA_FRONT_ONLY", "1"),
            ("NOEVIA_RUST_AUTH", ""),
            ("NOEVIA_RUST_PROJECTS", "1"),
            ("KEEP", "1"),
        ]);
        let warnings = env.scrub();
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("NOEVIA_RUST_AUTH is retired"));
        assert!(warnings[1].contains("NOEVIA_RUST_PROJECTS is retired"));
        assert!(!env.is_set("NOEVIA_RUST_AUTH_CONFIRMED"));
        assert!(!env.is_set("NOEVIA_START_ID"));
        assert!(!env.is_set("NOEVIA_PROJECT_STORE_TOKEN"));
        assert!(!env.is_set("NOEVIA_PROJECT_STORE_TOKEN_FD"));
        assert!(!env.is_set("NOEVIA_PROJECT_STORE_TOKEN_FILE"));
        assert!(!env.is_set("NOEVIA_OWNER_LOOP_SIGNING_KEY"));
        assert!(!env.is_set("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD"));
        assert!(!env.is_set("NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE"));
        assert!(!env.is_set("NOEVIA_OWNER_LOOP_VERIFY_KEY"));
        assert!(!env.is_set("NOEVIA_OWNER_LOOP_VERIFY_KEY_FD"));
        assert!(!env.is_set("NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE"));
        assert!(!env.is_set("NOEVIA_OWNER_LOOP_SECRET"));
        assert!(!env.is_set("NOEVIA_OWNER_LOOP_SECRET_FD"));
        assert!(!env.is_set("NOEVIA_OWNER_LOOP_SECRET_FILE"));
        assert!(!env.is_set("NOEVIA_FRONT_ONLY"));
        assert!(!env.is_set("NOEVIA_RUST_AUTH"));
        assert!(env.is_set("KEEP"));
    }

    #[test]
    fn a_value_that_is_not_text_is_refused_by_name_and_others_pass() {
        use std::os::unix::ffi::OsStringExt;
        let raw = || OsString::from_vec(b"x\xff".to_vec());
        for name in READ {
            let env = Env::from_pairs([(OsString::from(name), raw())]);
            assert!(env.readable().is_err_and(|m| m.contains(name)), "{name}");
        }
        let env = Env::from_pairs([
            (OsString::from("QA_OTHER"), raw()),
            (OsString::from("UI_HOST"), OsString::from("127.0.0.1")),
        ]);
        assert_eq!(env.readable(), Ok(()));
    }

    /// The list stays whole: every name the sources ask for is in it.
    #[test]
    fn every_variable_that_is_read_is_in_the_list() {
        let sources = [
            include_str!("lib.rs"),
            include_str!("pairing.rs"),
            include_str!("plan.rs"),
            include_str!("profile.rs"),
            include_str!("supervise.rs"),
        ];
        let mut found = 0;
        for source in sources {
            let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            let code = code
                .split("#[cfg(test)]\n#[allow")
                .next()
                .unwrap();
            for call in [".get(", ".get_or(", "_ENV: &str = "] {
                for rest in code.split(call).skip(1) {
                    let Some(name) = rest
                        .trim_start()
                        .strip_prefix('"')
                        .and_then(|r| r.split('"').next())
                    else {
                        continue;
                    };
                    if name.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
                        found += 1;
                        assert!(READ.contains(&name), "{name}");
                    }
                }
            }
        }
        assert!(found >= READ.len(), "{found}");
    }
}
