//! The runner's own state, on the persistent homes volume (`<homes>/.runner/state.json`, 0600,
//! runner-only): the account → uid map and each account's last known status per cli, so a
//! recreated runner still reports `signed_in` (contract §13).
//!
//! Accounts are keyed by the SHA-256 of their id, never the id itself. A uid is `base + n`, `n`
//! only ever grows: a deleted account's uid is retired, never given to another account.

use cli_runner_proto::Cli;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// The SHA-256 of an account id, hex: the map key and (cut to 12) the log's account field.
pub fn account_hash(user_id: &str) -> String {
    Sha256::digest(user_id.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Known {
    pub state: String,
    pub version: Option<String>,
    pub plan: Option<String>,
    pub email: Option<String>,
    pub checked_at: Option<i64>,
    /// The models the program offered the signed-in account ([`cli_runner_proto::Facts::models`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<cli_runner_proto::models::Model>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Doc {
    version: u32,
    /// The last `n` given out.
    last: u32,
    users: BTreeMap<String, u32>,
    known: BTreeMap<u32, BTreeMap<Cli, Known>>,
}

pub struct State {
    path: PathBuf,
    base: u32,
    doc: Doc,
}

impl State {
    /// Opens (or starts) the state in `dir`. An unreadable state stops the runner: guessing would
    /// give an account another account's uid.
    pub fn open(dir: &Path, base: u32) -> std::io::Result<State> {
        let path = dir.join("state.json");
        let doc = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "the runner state is not readable",
                )
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Doc {
                version: 1,
                ..Doc::default()
            },
            Err(e) => return Err(e),
        };
        Ok(State { path, base, doc })
    }

    fn save(&self) -> std::io::Result<()> {
        let tmp = self.path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(&self.doc)
            .map_err(|_| std::io::Error::other("the runner state could not be written"))?;
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)
    }

    /// The account's uid, if it has one.
    pub fn uid_of(&self, hash: &str) -> Option<u32> {
        self.doc.users.get(hash).copied()
    }

    /// Whether an account holds `uid` now (a deleted account's never comes back).
    pub fn is_live(&self, uid: u32) -> bool {
        self.doc.users.values().any(|u| *u == uid)
    }

    /// The account's uid, given out now if it has none.
    pub fn uid_for(&mut self, hash: &str) -> std::io::Result<u32> {
        if let Some(uid) = self.uid_of(hash) {
            return Ok(uid);
        }
        let n = self
            .doc
            .last
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("no uid left"))?;
        let uid = self
            .base
            .checked_add(n)
            .ok_or_else(|| std::io::Error::other("no uid left"))?;
        self.doc.last = n;
        self.doc.users.insert(hash.to_owned(), uid);
        self.save()?;
        Ok(uid)
    }

    pub fn known(&self, uid: u32, cli: Cli) -> Option<&Known> {
        self.doc.known.get(&uid).and_then(|m| m.get(&cli))
    }

    pub fn set_known(&mut self, uid: u32, cli: Cli, known: Known) -> std::io::Result<()> {
        self.doc.known.entry(uid).or_default().insert(cli, known);
        self.save()
    }

    /// Every (uid, cli) whose last status is `signed_in`, with when it was read.
    pub fn signed_in(&self) -> Vec<(u32, Cli, i64)> {
        self.doc
            .known
            .iter()
            .flat_map(|(uid, m)| {
                m.iter()
                    .filter(|(_, k)| k.state == "signed_in")
                    .map(move |(cli, k)| (*uid, *cli, k.checked_at.unwrap_or(0)))
            })
            .collect()
    }

    /// Account deletion: the uid is retired (never given out again) and its status forgotten.
    pub fn retire(&mut self, hash: &str) -> std::io::Result<Option<u32>> {
        let uid = self.doc.users.remove(hash);
        if let Some(uid) = uid {
            self.doc.known.remove(&uid);
        }
        self.save()?;
        Ok(uid)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn uids_are_stable_across_opens_and_never_reused() {
        let t = tempfile::tempdir().unwrap();
        let mut s = State::open(t.path(), 20000).unwrap();
        let a = s.uid_for(&account_hash("a")).unwrap();
        let b = s.uid_for(&account_hash("b")).unwrap();
        assert_eq!((a, b), (20001, 20002));
        s.set_known(
            a,
            Cli::Claude,
            Known {
                state: "signed_in".into(),
                ..Known::default()
            },
        )
        .unwrap();
        let mut again = State::open(t.path(), 20000).unwrap();
        assert_eq!(again.uid_for(&account_hash("a")).unwrap(), 20001);
        assert_eq!(again.known(a, Cli::Claude).unwrap().state, "signed_in");
        assert_eq!(again.retire(&account_hash("a")).unwrap(), Some(20001));
        assert_eq!(again.uid_for(&account_hash("c")).unwrap(), 20003);
        assert_eq!(again.uid_for(&account_hash("a")).unwrap(), 20004);
        assert!(!std::fs::read_to_string(t.path().join("state.json"))
            .unwrap()
            .contains("\"a\""));
    }
}
