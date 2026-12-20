//! Auto-git for an agent sandbox's tools folder.
//!
//! Each folder directly under `tools` is one tool with its own history, kept in the vault where
//! the sandbox cannot reach it (so an agent can never rewrite what it did). Every settled change
//! is committed with the agent's reason, self-tested, and rolled back to the last passing version
//! when it breaks. History is only ever added to: a rollback or an undo is a new commit.
#![forbid(unsafe_code)]

pub mod git;
pub mod test_job;
pub mod tree;

use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use git::{fresh_dir, is_sha, Author, Repo};
use tree::TreeError;

/// The largest diff returned for one file.
pub const MAX_PATCH: usize = 64 * 1024;
const MAX_DIFF_FILES: usize = 200;
/// The author of an undo the person asked for.
const OWNER: &str = "Owner";

/// The result of running a tool's self-test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail(String),
    /// The runner did not answer: never a reason to roll back.
    Unavailable,
}

pub trait Tester: Send + Sync {
    /// Run the self-test of the tool copied at `source`. `id` is unique to this run.
    fn run(&self, source: &Path, id: &str) -> Outcome;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestResult {
    Pass,
    Fail,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verb {
    Built,
    Changed,
    Repaired,
    Reverted,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Letter {
    pub id: String,
    pub at: u64,
    pub agent: String,
    pub tool: String,
    pub verb: Verb,
    pub summary: String,
    pub sha: Option<String>,
    /// The run that made the change, as the agent named it: a claim, for the app server only,
    /// which must check the run belongs to the person before using it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub agent: String,
    pub head: String,
    pub last_good: Option<String>,
    pub updated_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Commit {
    pub sha: String,
    pub at: u64,
    pub author: String,
    pub message: String,
    pub test: TestResult,
    pub files: usize,
    pub reverts: Option<String>,
    /// The commit that has undone this one and was not itself undone.
    #[serde(rename = "revertedBy")]
    pub reverted_by: Option<String>,
    pub revertable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub tool: String,
    pub head: String,
    pub last_good: Option<String>,
    pub commits: Vec<Commit>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitFile {
    pub path: String,
    pub status: &'static str,
    pub additions: u64,
    pub deletions: u64,
    pub patch: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reverted {
    pub head: String,
    pub revert_sha: String,
}

#[derive(Debug)]
pub enum Error {
    NotFound,
    /// The tool changed since the caller looked.
    HeadMoved,
    /// Later commits build on the one to undo.
    RevertConflict,
    /// The change is already undone.
    AlreadyReverted,
    /// The folder holds work that is not committed yet.
    ToolBusy,
    /// The first version of a tool cannot be undone on its own.
    NotRevertable,
    /// This key was used for a different undo.
    KeyReused,
    BadCursor,
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// What is known about one tool's commits.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    #[serde(default)]
    tests: BTreeMap<String, TestResult>,
    #[serde(default)]
    last_good: Option<String>,
    /// The last folder problem reported, so it is written once and not every pass.
    #[serde(default)]
    problem: Option<String>,
}

#[derive(Debug, Default)]
struct Reason {
    text: Option<String>,
    run: Option<String>,
}

/// Whether `name` can be a tool: the contract's folder-name rule.
#[must_use]
pub fn is_tool_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() <= 64
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Whether `key` can name one undo or one reply.
#[must_use]
pub fn is_key(key: &str) -> bool {
    key.len() >= 8 && is_run_id(key)
}

fn is_run_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Characters that hide or reorder text on screen.
fn hides_text(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Make hidden or reordering characters visible as a replacement mark.
fn visible(text: &str) -> String {
    text.chars()
        .map(|c| if hides_text(c) { '\u{fffd}' } else { c })
        .collect()
}

/// One plain line: no control or direction-changing characters, at most 200 characters.
fn plain_line(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !hides_text(*c))
        .take(200)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// What every folder the keeper makes beside a tool starts with. The dot means none is a tool.
const LEFTOVER: &str = ".keeper-";
/// The most leftover folders the vault keeps, and their total size. When new crash leftovers
/// arrive past either limit, the oldest kept leftovers are evicted first so recovery keeps
/// recording and removing new leftovers beside tools.
const MAX_LEFTOVERS: usize = 32;
const MAX_LEFTOVER_BYTES: u64 = 4 * tree::MAX_TOTAL_BYTES;

/// `(moved aside, tool)` for a name the keeper itself makes, `.keeper-(new|old)-<32 hex>.<tool>`.
/// Any other name is the sandbox's own, whatever it starts with.
fn leftover(name: &str) -> Option<(bool, &str)> {
    let rest = name.strip_prefix(LEFTOVER)?;
    let (aside, rest) = match rest.strip_prefix("old-") {
        Some(rest) => (true, rest),
        None => (false, rest.strip_prefix("new-")?),
    };
    let (hex, tool) = rest.split_once('.')?;
    let ours = hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (ours && is_tool_name(tool)).then_some((aside, tool))
}

/// The size of what `dir`, a folder only the keeper writes, holds. Links are not followed.
fn bytes_under(dir: &Path) -> io::Result<u64> {
    let mut total = 0u64;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        total = total.saturating_add(if meta.is_dir() {
            bytes_under(&entry.path())?
        } else {
            meta.len()
        });
    }
    Ok(total)
}

/// Evict the oldest entries in `kept` (other than the newly written `keep_name`) until the kept
/// count is at most `MAX_LEFTOVERS` and the total size is at most `MAX_LEFTOVER_BYTES`.
fn prune_leftovers(kept: &Path, keep_name: &str, keep_bytes: u64) -> io::Result<()> {
    let mut others = Vec::new();
    let mut total_bytes = keep_bytes;
    for entry in std::fs::read_dir(kept)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy() == keep_name {
            continue;
        }
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        let is_dir = meta.is_dir();
        let size = if is_dir {
            bytes_under(&path)?
        } else {
            meta.len()
        };
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        total_bytes = total_bytes.saturating_add(size);
        others.push((
            modified,
            name.to_string_lossy().into_owned(),
            path,
            is_dir,
            size,
        ));
    }
    others.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut total_count = others.len() + 1;
    let mut iter = others.into_iter();
    while total_count > MAX_LEFTOVERS || total_bytes > MAX_LEFTOVER_BYTES {
        let Some((_mtime, _name, path, is_dir, size)) = iter.next() else {
            return Err(io::Error::other("the vault keeps no more leftovers"));
        };
        if is_dir {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
        total_count -= 1;
        total_bytes = total_bytes.saturating_sub(size);
    }
    Ok(())
}

/// Lets a test act between two steps the sandbox could race; nothing outside tests.
#[cfg(test)]
type Seam = Box<dyn Fn(&str, &Path) -> bool>;
#[cfg(test)]
thread_local! {
    static SEAM: std::cell::RefCell<Option<Seam>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
fn seam(point: &str, at: &Path) -> bool {
    SEAM.with_borrow(|hook| hook.as_ref().is_some_and(|hook| hook(point, at)))
}
#[cfg(not(test))]
fn seam(_point: &str, _at: &Path) -> bool {
    false
}

pub struct Vault {
    tools: PathBuf,
    root: PathBuf,
    agent: String,
    tester: Box<dyn Tester>,
    last_letter_at: u64,
    /// The tree each tool had on the previous pass: a change is committed once it has settled.
    seen: BTreeMap<String, String>,
}

impl Vault {
    /// `tools` is the folder the sandbox writes; `root` is the keeper's alone.
    ///
    /// # Errors
    /// When the vault folders cannot be made.
    pub fn open(
        tools: PathBuf,
        root: PathBuf,
        agent: &str,
        tester: Box<dyn Tester>,
    ) -> io::Result<Self> {
        let root = std::path::absolute(root)?;
        std::fs::create_dir_all(root.join("repos"))?;
        std::fs::create_dir_all(root.join("staging"))?;
        std::fs::create_dir_all(root.join("records"))?;
        let mut vault = Self {
            tools,
            root,
            agent: match plain_line(agent) {
                a if a == OWNER => "Agent".to_owned(),
                a => a,
            },
            tester,
            last_letter_at: 0,
            seen: BTreeMap::new(),
        };
        vault.last_letter_at = vault.read_letters().iter().map(|l| l.at).max().unwrap_or(0);
        Ok(vault)
    }

    /// A name beside `tool` for one step of replacing its folder: `new` for the folder being
    /// built, `old` for the one moved aside.
    fn beside(&self, kind: &str, tool: &str) -> io::Result<PathBuf> {
        let name = format!("{LEFTOVER}{kind}-{}.{tool}", random_hex()?);
        Ok(self.tools.join(name))
    }

    /// Clear what a crash left beside the tools. A folder moved aside goes back when its tool is
    /// missing. Anything else may hold work that was never committed, so it is copied into the
    /// vault before it is removed; what cannot be copied stays where it is.
    ///
    /// For the one writer, before its first pass: run while a folder is being replaced, it would
    /// take the working copies for leftovers.
    pub fn recover(&self) {
        let Ok(folders) = tree::sub_directories(&self.tools) else {
            return;
        };
        for name in &folders {
            let Some((aside, tool)) = leftover(name) else {
                continue;
            };
            let left = self.tools.join(name);
            let target = self.tools.join(tool);
            let missing = std::fs::symlink_metadata(&target)
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
            let done = if aside && missing {
                std::fs::rename(&left, &target).map(|()| "restored")
            } else {
                self.set_aside(name, &left).map(|()| "kept in the vault")
            };
            let done = done.unwrap_or("left in place");
            eprintln!(
                "{}",
                serde_json::json!({ "keeper_leftover": name, "outcome": done })
            );
        }
    }

    /// Copy a leftover folder into the vault without following a link, then remove it. Nothing the
    /// vault already keeps is overwritten, and a copy that fails or alone exceeds the byte cap is
    /// taken away without evicting older leftovers. Once copied, the oldest kept leftovers are
    /// evicted if needed to stay within `MAX_LEFTOVERS` and `MAX_LEFTOVER_BYTES`.
    fn set_aside(&self, name: &str, left: &Path) -> io::Result<()> {
        let kept = self.root.join("leftovers");
        std::fs::create_dir_all(&kept)?;
        let full = || io::Error::other("the vault keeps no more leftovers");
        let keep_name = format!("{name}.{}", random_hex()?);
        let keep = kept.join(&keep_name);
        std::fs::create_dir(&keep)?;
        let copied = tree::open_dir(left)
            .and_then(|from| {
                tree::copy_in(from.as_fd(), &keep).map_err(|_| io::Error::other("not copied"))
            })
            .and_then(|()| {
                let keep_bytes = bytes_under(&keep)?;
                if keep_bytes > MAX_LEFTOVER_BYTES {
                    return Err(full());
                }
                prune_leftovers(&kept, &keep_name, keep_bytes)
            });
        if copied.is_err() {
            let _ = std::fs::remove_dir_all(&keep);
            return copied;
        }
        tree::remove(left)
    }

    fn repo(&self, tool: &str) -> Repo {
        Repo {
            git_dir: self.root.join("repos").join(format!("{tool}.git")),
            work_tree: self.root.join("staging").join(tool),
        }
    }

    fn record(&self, tool: &str) -> Record {
        std::fs::read(self.root.join("records").join(format!("{tool}.json")))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save(&self, tool: &str, record: &Record) -> io::Result<()> {
        let path = self.root.join("records").join(format!("{tool}.json"));
        let partial = path.with_extension("partial");
        std::fs::write(&partial, serde_json::to_vec(record)?)?;
        std::fs::rename(partial, path)
    }

    /// Tools that have at least one commit.
    fn known(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.root.join("repos")) else {
            return Vec::new();
        };
        let mut out: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".git"))
                    .map(str::to_owned)
            })
            .filter(|n| is_tool_name(n))
            .collect();
        out.sort();
        out
    }

    /// Copy the agent's folder into the private staging tree. `false` when the folder is gone.
    fn take_copy(&self, tool: &str) -> Result<bool, TreeError> {
        self.copy_from(tool, &self.tools.join(tool))
    }

    fn copy_from(&self, tool: &str, at: &Path) -> Result<bool, TreeError> {
        let staging = self.repo(tool).work_tree;
        fresh_dir(&staging)?;
        let source = match tree::open_dir(at) {
            Ok(fd) => fd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        tree::copy_in(source.as_fd(), &staging)?;
        Ok(true)
    }

    fn reason(&self, tool: &str) -> Reason {
        let mut out = Reason::default();
        let Ok(dir) = tree::open_dir(&self.tools.join(tool)) else {
            return out;
        };
        let Some(bytes) = tree::read_small(dir.as_fd(), tree::REASON_FILE, 2048) else {
            return out;
        };
        for line in String::from_utf8_lossy(&bytes).lines() {
            match line.split_once(':').map(|(k, v)| (k.trim(), v.trim())) {
                Some(("run", id)) if is_run_id(id) => out.run = Some(id.to_owned()),
                Some(("run" | "session", _)) => {}
                _ => {
                    if out.text.is_none() {
                        out.text = Some(plain_line(line)).filter(|t| !t.is_empty());
                    }
                }
            }
        }
        out
    }

    fn drop_reason(&self, tool: &str) {
        // Through the folder's own handle: a link put in its place must not lead elsewhere.
        let folder = self.tools.join(tool);
        if let Ok(dir) = tree::open_dir(&folder) {
            seam("tool-opened", &folder);
            let _ = rustix::fs::unlinkat(&dir, tree::REASON_FILE, rustix::fs::AtFlags::empty());
        }
    }

    /// Look at every tool once and commit the ones whose change has settled (the same on two
    /// passes running), or that came with a reason.
    pub fn pass(&mut self) {
        let listed = tree::sub_directories(&self.tools);
        if let Err(error) = self.report_folder(listed.is_err()) {
            eprintln!(
                "{}",
                serde_json::json!({ "keeper_error": error.kind().to_string() })
            );
        }
        let mut tools: Vec<String> = listed
            .unwrap_or_default()
            .into_iter()
            .filter(|n| is_tool_name(n))
            .collect();
        tools.extend(self.known());
        tools.sort();
        tools.dedup();
        for tool in tools {
            if let Err(error) = self.look(&tool, false) {
                eprintln!(
                    "{}",
                    serde_json::json!({ "tool": tool, "keeper_error": error.kind().to_string() })
                );
            }
        }
    }

    /// Say once that new tools cannot be seen. Its record name starts with a dot, so no tool can
    /// share it.
    fn report_folder(&mut self, unreadable: bool) -> io::Result<()> {
        const SUMMARY: &str =
            "The tools folder holds too much to be listed, so new tools are not saved.";
        let mut record = self.record(".tools-folder");
        if record.problem.is_some() == unreadable {
            return Ok(());
        }
        record.problem = unreadable.then(|| SUMMARY.to_owned());
        self.save(".tools-folder", &record)?;
        if !unreadable {
            return Ok(());
        }
        self.write_letter("tools-folder", Verb::Failed, SUMMARY.to_owned(), None, None)
    }

    /// Commit what the tool's folder holds now if it differs from the newest commit. Without
    /// `now`, only a change seen unchanged on the previous pass (or one with a reason) is taken.
    fn look(&mut self, tool: &str, now: bool) -> io::Result<()> {
        let repo = self.repo(tool);
        let present = match self.take_copy(tool) {
            Ok(present) => present,
            Err(TreeError::Io(e)) => return Err(e),
            Err(problem) => return self.report(tool, &problem),
        };
        repo.init()?;
        let tree = repo.stage()?;
        let head = repo.head();
        let current = head
            .as_deref()
            .and_then(|h| repo.rev(&format!("{h}^{{tree}}")));
        let empty = std::fs::read_dir(&repo.work_tree)?.next().is_none();
        if current.as_deref() == Some(tree.as_str()) || (head.is_none() && empty) {
            self.seen.remove(tool);
            return Ok(());
        }
        let reason = self.reason(tool);
        let settled = self.seen.get(tool) == Some(&tree);
        if !(now || settled || reason.text.is_some()) {
            self.seen.insert(tool.to_owned(), tree);
            return Ok(());
        }
        self.seen.remove(tool);
        self.accept(tool, &tree, head.as_deref(), present && !empty, reason)
    }

    fn report(&mut self, tool: &str, problem: &TreeError) -> io::Result<()> {
        let summary = match problem {
            TreeError::NestedRepository => "It has a .git folder inside, so nothing was saved.",
            TreeError::TooLarge => "It grew too large, so nothing was saved.",
            TreeError::SpecialFile => "It holds a special file, so nothing was saved.",
            TreeError::Link => "It holds a link, so nothing was saved.",
            TreeError::Io(_) => "It could not be read, so nothing was saved.",
        };
        let mut record = self.record(tool);
        if record.problem.as_deref() == Some(summary) {
            return Ok(());
        }
        record.problem = Some(summary.to_owned());
        self.save(tool, &record)?;
        self.write_letter(tool, Verb::Failed, summary.to_owned(), None, None)
    }

    fn has_self_test(repo: &Repo, commit: &str) -> Option<String> {
        test_job::SELF_TESTS
            .iter()
            .find_map(|name| repo.rev(&format!("{commit}:{name}")))
    }

    /// Test `commit` as laid out in `source`.
    fn run_test(&self, repo: &Repo, sha: &str, source: &Path) -> io::Result<Option<Outcome>> {
        if Self::has_self_test(repo, sha).is_none() {
            return Ok(None);
        }
        // Unguessable, so one self-test cannot write a later one's verdict ahead of it.
        let id = format!("job-{}", random_hex()?);
        Ok(Some(self.tester.run(source, &id)))
    }

    /// Commit a changed tool, test it, and roll back a regression.
    fn accept(
        &mut self,
        tool: &str,
        tree: &str,
        parent: Option<&str>,
        has_files: bool,
        reason: Reason,
    ) -> io::Result<()> {
        let repo = self.repo(tool);
        let mut record = self.record(tool);
        record.problem = None;
        let why = reason.text.clone().unwrap_or_else(|| {
            match (parent, has_files) {
                (None, _) => "First version",
                (_, false) => "Removed",
                _ => "Changed without a reason",
            }
            .to_owned()
        });
        let agent = self.agent.clone();
        let author = Author {
            name: &agent,
            at_seconds: now_ms() / 1000,
        };
        let sha = repo.commit(tree, parent, &why, &author)?;
        self.drop_reason(tool);
        let outcome = self.run_test(&repo, &sha, &repo.work_tree)?;
        let result = match &outcome {
            Some(Outcome::Pass) => TestResult::Pass,
            Some(Outcome::Fail(_)) => TestResult::Fail,
            _ => TestResult::None,
        };
        record.tests.insert(sha.clone(), result);
        let was_broken = parent.is_some_and(|p| record.tests.get(p) == Some(&TestResult::Fail));
        let good = record.last_good.clone();
        let old_test = good.as_deref().and_then(|g| Self::has_self_test(&repo, g));
        let new_test = Self::has_self_test(&repo, &sha);
        // Deleting the self-test of a tool that passed one is a regression; removing the whole
        // tool is not (the owner can undo it).
        let test_removed = has_files && old_test.is_some() && new_test.is_none();
        let broke = result == TestResult::Fail || test_removed;
        let test_edited = old_test.is_some() && new_test.is_some() && old_test != new_test;

        if broke {
            let log = match &outcome {
                Some(Outcome::Fail(log)) => log.as_str(),
                _ => "the self-test was removed",
            };
            self.log_failure(tool, &sha, &why, log)?;
            if let Some(good) = good {
                self.save(tool, &record)?;
                return self.roll_back(tool, &sha, &good, &why, reason.run);
            }
            self.save(tool, &record)?;
            let summary = format!("Its self-test failed: {why}");
            return self.write_letter(tool, Verb::Failed, summary, Some(sha), reason.run);
        }
        if result == TestResult::Pass {
            record.last_good = Some(sha.clone());
        }
        self.save(tool, &record)?;
        let verb = match (parent, was_broken && result == TestResult::Pass) {
            (None, _) => Verb::Built,
            (_, true) => Verb::Repaired,
            _ => Verb::Changed,
        };
        let summary = if test_edited {
            format!("{why} (its self-test changed too)")
        } else {
            why
        };
        self.write_letter(tool, verb, summary, Some(sha), reason.run)
    }

    /// Commit the last passing tree again on top of the failing one and write it to the folder.
    fn roll_back(
        &mut self,
        tool: &str,
        bad: &str,
        good: &str,
        why: &str,
        run: Option<String>,
    ) -> io::Result<()> {
        let repo = self.repo(tool);
        let bad_tree = repo.rev(&format!("{bad}^{{tree}}"));
        let changed_again =
            format!("Its self-test failed, and it changed again before it could be undone: {why}");
        // Do not overwrite work the agent has done since the failing version was taken.
        let Some(bad_tree) = bad_tree else {
            return Ok(());
        };
        let Some(good_tree) = repo.rev(&format!("{good}^{{tree}}")) else {
            return Ok(());
        };
        let message = format!("Back to the last version that passed\n\nReverts: {bad}\n");
        let author = Author {
            name: "Self-test",
            at_seconds: now_ms() / 1000,
        };
        let sha = repo.commit(&good_tree, Some(bad), &message, &author)?;
        match self.put(tool, &sha, &bad_tree) {
            Ok(true) => {}
            Ok(false) => {
                repo.reset(bad)?;
                let bad = Some(bad.to_owned());
                return self.write_letter(tool, Verb::Failed, changed_again, bad, run);
            }
            Err(error) => {
                repo.reset(bad)?;
                return Err(error);
            }
        }
        let mut record = self.record(tool);
        record.tests.insert(sha.clone(), TestResult::Pass);
        record.last_good = Some(sha.clone());
        self.save(tool, &record)?;
        let summary = format!(
            "Its self-test failed after “{why}”, so I went back to the last version that passed."
        );
        self.write_letter(tool, Verb::Reverted, plain_line(&summary), Some(sha), run)
    }

    /// Where a commit is laid out before it is written back to the agent's folder.
    fn checkout(&self, tool: &str) -> PathBuf {
        self.root.join("checkout").join(tool)
    }

    /// Make the tool's folder hold exactly what `commit` holds, if it still holds `expected`.
    /// `false` when the agent changed it: then nothing is written.
    fn put(&self, tool: &str, commit: &str, expected: &str) -> io::Result<bool> {
        let repo = self.repo(tool);
        let out = Repo {
            git_dir: repo.git_dir.clone(),
            work_tree: self.checkout(tool),
        };
        fresh_dir(&out.work_tree)?;
        out.check_out(commit)?;
        // Compared after the slow part; `swap_in` looks again at what it actually replaced.
        if !self.holds(tool, &self.tools.join(tool), expected)? {
            return Ok(false);
        }
        self.replace(tool, &out.work_tree, expected)
    }

    /// Whether the folder at `at` holds exactly the tree `expected`.
    fn holds(&self, tool: &str, at: &Path, expected: &str) -> io::Result<bool> {
        Ok(self.copy_from(tool, at).is_ok() && self.repo(tool).stage()? == expected)
    }

    /// Build the new folder beside the tool's and swap the two by name, so a write that fails
    /// part way never leaves half a tool. The spare name starts with a dot: it is no tool.
    fn replace(&self, tool: &str, source: &Path, expected: &str) -> io::Result<bool> {
        let spare = self.beside("new", tool)?;
        std::fs::create_dir(&spare)?;
        let filled = tree::open_dir(&spare).and_then(|dir| {
            tree::write_out(source, dir.as_fd())
                .map_err(|_| io::Error::other("the folder could not be written"))
        });
        if let Err(error) = filled {
            let _ = tree::remove(&spare);
            return Err(error);
        }
        self.swap_in(tool, &spare, expected)
    }

    /// Put `spare` in the tool's place. The folder taken out must still hold `expected`: if the
    /// agent edited it meanwhile it goes straight back and nothing changes.
    ///
    /// Whatever is left under the spare name is removed only once it is known to be unwanted.
    fn swap_in(&self, tool: &str, spare: &Path, expected: &str) -> io::Result<bool> {
        let target = self.tools.join(tool);
        // The names a swap in three renames needs, should the mount not swap in one.
        let (aside, park) = (self.beside("old", tool)?, self.beside("new", tool)?);
        let old = match std::fs::symlink_metadata(&target) {
            Ok(old) => old,
            // The tool's folder is gone, which the caller saw. A rename only replaces an empty
            // folder, so work that appeared there since is kept.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return match std::fs::rename(spare, &target) {
                    Ok(()) => Ok(true),
                    Err(_) => tree::remove(spare).map(|()| false),
                };
            }
            Err(e) => return Err(e),
        };
        // The mode goes on by handle, never by name: the agent can swap a link in under the spare
        // name, and a mode set by path would land on whatever it points at.
        let swapped = tree::open_dir(spare).and_then(|dir| {
            seam("spare-opened", spare);
            if old.is_dir() {
                let mode = old.permissions().mode() & 0o777;
                rustix::fs::fchmod(&dir, rustix::fs::Mode::from_raw_mode(mode as _))?;
            }
            exchange(spare, &target, &aside, &park)
        });
        if let Err(error) = swapped {
            let _ = tree::remove(spare);
            return Err(error);
        }
        let same = self.holds(tool, spare, expected);
        if !matches!(same, Ok(true)) {
            // The names the other way round, so the agent's folder is again the one moved aside.
            let (aside, park) = (self.beside("old", tool)?, self.beside("new", tool)?);
            if let Err(error) = exchange(&target, spare, &aside, &park) {
                // The agent's folder is still under the spare name. Keep it in the vault now, not
                // at the keeper's next start; if that fails too it stays where it is.
                if let Some(name) = spare.file_name().and_then(|n| n.to_str()) {
                    let _ = self.set_aside(name, spare);
                }
                return Err(error);
            }
        }
        let _ = tree::remove(spare);
        same
    }

    fn existing(&self, tool: &str) -> Result<(Repo, String), Error> {
        if !is_tool_name(tool) {
            return Err(Error::NotFound);
        }
        let repo = self.repo(tool);
        if !repo.git_dir.join("HEAD").is_file() {
            return Err(Error::NotFound);
        }
        let head = repo.head().ok_or(Error::NotFound)?;
        Ok((repo, head))
    }

    #[must_use]
    pub fn tools(&self) -> Vec<Tool> {
        self.known()
            .into_iter()
            .filter_map(|name| {
                let (repo, head) = self.existing(&name).ok()?;
                let at = repo.run(&["log", "-1", "--format=%at", &head]).ok()?;
                let seconds: u64 = String::from_utf8_lossy(&at).trim().parse().ok()?;
                Some(Tool {
                    agent: self.agent.clone(),
                    last_good: self.record(&name).last_good,
                    updated_at: seconds.saturating_mul(1000),
                    head,
                    name,
                })
            })
            .collect()
    }

    /// Newest first; `before` is the `next` of the previous page.
    ///
    /// # Errors
    /// `NotFound` for an unknown tool or commit.
    pub fn history(
        &self,
        tool: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<History, Error> {
        let (repo, head) = self.existing(tool)?;
        let from = match before {
            None => head.clone(),
            Some(sha) if is_sha(sha) && repo.in_history(sha) => sha.to_owned(),
            Some(_) => return Err(Error::NotFound),
        };
        let limit = limit.clamp(1, 100);
        let count = format!("--max-count={}", limit + 1);
        let out = repo.run(&[
            "log",
            "--first-parent",
            "--no-show-signature",
            &count,
            "-z",
            "--format=%H%x01%P%x01%at%x01%an%x01%B",
            &from,
        ])?;
        let record = self.record(tool);
        let undone = reverted(&repo, &head)?;
        let text = String::from_utf8_lossy(&out);
        let mut commits = Vec::new();
        for entry in text.split('\0').filter(|e| !e.trim().is_empty()) {
            let mut parts = entry.splitn(5, '\u{1}');
            let (Some(sha), Some(parents), Some(at), Some(author), Some(body)) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                continue;
            };
            let sha = sha.trim();
            let names = repo.run(&[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "--no-renames",
                "--root",
                "-r",
                "-z",
                sha,
            ])?;
            commits.push(Commit {
                sha: sha.to_owned(),
                at: at.parse::<u64>().unwrap_or(0).saturating_mul(1000),
                author: author.to_owned(),
                message: body.lines().next().unwrap_or_default().to_owned(),
                test: record.tests.get(sha).copied().unwrap_or(TestResult::None),
                files: names.split(|b| *b == 0).filter(|n| !n.is_empty()).count(),
                reverts: reverts_of(body),
                reverted_by: undone.get(sha).cloned(),
                revertable: !parents.is_empty(),
            });
        }
        let next = if commits.len() > limit {
            commits.pop().map(|c| c.sha)
        } else {
            None
        };
        Ok(History {
            tool: tool.to_owned(),
            head,
            last_good: record.last_good,
            commits,
            next,
        })
    }

    /// What one commit changed, file by file.
    ///
    /// # Errors
    /// `NotFound` for an unknown tool or commit.
    pub fn files(&self, tool: &str, sha: &str) -> Result<Vec<CommitFile>, Error> {
        let (repo, _) = self.existing(tool)?;
        if !is_sha(sha) || !repo.in_history(sha) {
            return Err(Error::NotFound);
        }
        let diff = |extra: &[&str]| {
            let mut args = vec![
                "diff-tree",
                "--no-commit-id",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--root",
                "-r",
            ];
            args.extend_from_slice(extra);
            repo.run(&args)
        };
        let listed = diff(&["--name-status", "-z", sha])?;
        let mut fields = listed.split(|b| *b == 0).filter(|f| !f.is_empty());
        let mut out = Vec::new();
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            if out.len() >= MAX_DIFF_FILES {
                break;
            }
            let path = String::from_utf8_lossy(path).into_owned();
            let literal = format!(":(literal){path}");
            let stat = diff(&["--numstat", sha, "--", &literal])?;
            let stat = String::from_utf8_lossy(&stat);
            let mut counts = stat.split('\t');
            let additions = counts.next().and_then(|n| n.parse().ok());
            let deletions = counts.next().and_then(|n| n.parse().ok());
            let binary = additions.is_none();
            let (patch, truncated) = if binary {
                (None, false)
            } else {
                let raw = diff(&["--patch", sha, "--", &literal])?;
                let mut text = String::from_utf8_lossy(&raw).into_owned();
                let truncated = text.len() > MAX_PATCH;
                if truncated {
                    let mut end = MAX_PATCH;
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    text.truncate(end);
                }
                (Some(text), truncated)
            };
            out.push(CommitFile {
                path: visible(&path),
                status: match status.first() {
                    Some(b'A') => "added",
                    Some(b'D') => "deleted",
                    _ => "modified",
                },
                additions: additions.unwrap_or(0),
                deletions: deletions.unwrap_or(0),
                patch: patch.map(|p| visible(&p)),
                truncated,
            });
        }
        Ok(out)
    }

    /// Undo one commit with a new commit. The same `key` again gets the same answer, also after
    /// a restart: the key is kept in the commit itself.
    ///
    /// # Errors
    /// `ToolBusy` while the folder holds uncommitted work, `HeadMoved` when the tool changed,
    /// `AlreadyReverted`, `NotRevertable` for a first version, `RevertConflict` when later commits
    /// build on `sha`, `KeyReused`, and `NotFound` for an unknown tool or commit.
    pub fn revert(
        &mut self,
        tool: &str,
        sha: &str,
        expect_head: &str,
        key: &str,
    ) -> Result<Reverted, Error> {
        let (repo, head) = self.existing(tool)?;
        if !is_key(key) {
            return Err(Error::KeyReused);
        }
        if let Some((done, target)) = undo_with_key(&repo, &head, key)? {
            return if target == sha {
                Ok(Reverted {
                    head: done.clone(),
                    revert_sha: done,
                })
            } else {
                Err(Error::KeyReused)
            };
        }
        // A key names one undo in the whole vault, not one per tool.
        for other in self.known().iter().filter(|other| *other != tool) {
            let Ok((other, newest)) = self.existing(other) else {
                continue;
            };
            if undo_with_key(&other, &newest, key)?.is_some() {
                return Err(Error::KeyReused);
            }
        }
        if !is_sha(sha) || !repo.in_history(sha) {
            return Err(Error::NotFound);
        }
        if repo.rev(&format!("{sha}^")).is_none() {
            return Err(Error::NotRevertable);
        }
        if reverted(&repo, &head)?.contains_key(sha) {
            return Err(Error::AlreadyReverted);
        }
        if head != expect_head {
            return Err(Error::HeadMoved);
        }
        // Never write over work the agent has not had committed yet.
        let head_tree = repo.rev(&format!("{head}^{{tree}}"));
        if self.take_copy(tool).is_err() || Some(repo.stage()?) != head_tree {
            return Err(Error::ToolBusy);
        }
        let tree = repo
            .tree_without(&head, sha)?
            .ok_or(Error::RevertConflict)?;
        if head_tree.as_deref() == Some(tree.as_str()) {
            return Err(Error::AlreadyReverted);
        }
        let subject = repo.run(&["log", "-1", "--format=%s", sha])?;
        let subject = plain_line(&String::from_utf8_lossy(&subject));
        let message = format!("Undo: {subject}\n\nReverts: {sha}\nUndo-Key: {key}\n");
        let author = Author {
            name: OWNER,
            at_seconds: now_ms() / 1000,
        };
        let new = repo.commit(&tree, Some(&head), &message, &author)?;
        let written = head_tree
            .as_deref()
            .map_or(Ok(false), |expected| self.put(tool, &new, expected));
        match written {
            Ok(true) => {}
            Ok(false) => {
                repo.reset(&head)?;
                return Err(Error::ToolBusy);
            }
            Err(error) => {
                repo.reset(&head)?;
                return Err(error.into());
            }
        }
        // The owner asked for this state: test it and say how it went, but never undo it.
        let outcome = self.run_test(&repo, &new, &self.checkout(tool))?;
        let result = match outcome {
            Some(Outcome::Pass) => TestResult::Pass,
            Some(Outcome::Fail(_)) => TestResult::Fail,
            _ => TestResult::None,
        };
        let mut record = self.record(tool);
        record.tests.insert(new.clone(), result);
        match result {
            TestResult::Pass => record.last_good = Some(new.clone()),
            // Never roll forward again to the version the owner just undid.
            _ => record.last_good = None,
        }
        self.save(tool, &record)?;
        let mut summary = format!("You undid “{subject}”.");
        if result == TestResult::Fail {
            summary.push_str(" Its self-test fails now.");
        }
        self.write_letter(
            tool,
            Verb::Reverted,
            plain_line(&summary),
            Some(new.clone()),
            None,
        )?;
        Ok(Reverted {
            head: new.clone(),
            revert_sha: new,
        })
    }

    fn read_letters(&self) -> Vec<Letter> {
        let Ok(file) = std::fs::File::open(self.root.join("letters.jsonl")) else {
            return Vec::new();
        };
        io::BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str(&line).ok())
            .collect()
    }

    /// Newest first. `cursor` is the `next` of the previous page.
    ///
    /// # Errors
    /// `BadCursor` for anything this did not hand out.
    pub fn letters(
        &self,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<(Vec<Letter>, Option<String>), Error> {
        let before = match cursor {
            None => None,
            Some(c) => Some(
                c.strip_prefix('c')
                    .and_then(|n| n.parse::<u64>().ok())
                    .ok_or(Error::BadCursor)?,
            ),
        };
        let limit = limit.clamp(1, 100);
        let mut all = self.read_letters();
        all.retain(|l| before.is_none_or(|b| l.at < b));
        all.sort_by_key(|l| std::cmp::Reverse(l.at));
        let more = all.len() > limit;
        all.truncate(limit);
        let next = all.last().filter(|_| more).map(|l| format!("c{}", l.at));
        Ok((all, next))
    }

    #[must_use]
    pub fn letter(&self, id: &str) -> Option<Letter> {
        self.read_letters().into_iter().find(|l| l.id == id)
    }

    fn append(&self, file: &str, value: &impl Serialize) -> io::Result<()> {
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join(file))?
            .write_all(&line)
    }

    fn write_letter(
        &mut self,
        tool: &str,
        verb: Verb,
        summary: String,
        sha: Option<String>,
        run: Option<String>,
    ) -> io::Result<()> {
        // Strictly increasing, so paging by time never skips a letter.
        let at = now_ms().max(self.last_letter_at + 1);
        self.last_letter_at = at;
        let letter = Letter {
            id: format!("l{at}"),
            at,
            agent: self.agent.clone(),
            tool: tool.to_owned(),
            verb,
            summary,
            sha,
            run,
        };
        self.append("letters.jsonl", &letter)
    }

    /// Failures are kept for the agent and the owner to learn from.
    fn log_failure(&self, tool: &str, sha: &str, reason: &str, log: &str) -> io::Result<()> {
        self.append(
            "failures.jsonl",
            &serde_json::json!({ "at": now_ms(), "tool": tool, "sha": sha, "reason": reason, "log": log }),
        )
    }
}

fn random_hex() -> io::Result<String> {
    let mut random = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(format!("{:032x}", u128::from_ne_bytes(random)))
}

/// Swap what two names in one folder hold. Some mounts (FUSE, network) cannot do it in one step:
/// then `b` is moved to `aside` first, so after a crash `aside` holds what `b` held.
fn exchange(a: &Path, b: &Path, aside: &Path, park: &Path) -> io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    use rustix::io::Errno;
    if seam("exchange", a) {
        return exchange_by_moves(a, b, aside, park);
    }
    match renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE) {
        Ok(()) => Ok(()),
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => exchange_by_moves(a, b, aside, park),
        Err(e) => Err(e.into()),
    }
}

/// The same in three renames through `aside`. A failure undoes the moves made; if the sandbox
/// took the name `a` meanwhile, what it put there is kept under `park`.
fn exchange_by_moves(a: &Path, b: &Path, aside: &Path, park: &Path) -> io::Result<()> {
    std::fs::rename(b, aside)?;
    seam("first-move", aside);
    if let Err(error) = std::fs::rename(a, b) {
        std::fs::rename(aside, b)?;
        return Err(error);
    }
    seam("second-move", a);
    if let Err(error) = std::fs::rename(aside, a) {
        if std::fs::symlink_metadata(a).is_ok() {
            std::fs::rename(a, park)?;
        }
        std::fs::rename(b, a)?;
        std::fs::rename(aside, b)?;
        return Err(error);
    }
    Ok(())
}

/// A trailer below the subject line. An agent's reason is one line, so it cannot write one.
fn trailer<'a>(message: &'a str, name: &str) -> Option<&'a str> {
    message
        .lines()
        .skip(1)
        .find_map(|l| l.strip_prefix(name))
        .map(str::trim)
}

fn reverts_of(message: &str) -> Option<String> {
    trailer(message, "Reverts: ")
        .filter(|s| is_sha(s))
        .map(str::to_owned)
}

/// `(sha, author, message)` of every commit, newest first.
fn messages(repo: &Repo, head: &str) -> io::Result<Vec<(String, String, String)>> {
    let out = repo.run(&[
        "log",
        "--first-parent",
        "--no-show-signature",
        "-z",
        "--format=%H%x01%an%x01%B",
        head,
    ])?;
    Ok(String::from_utf8_lossy(&out)
        .split('\0')
        .filter_map(|entry| {
            let mut parts = entry.splitn(3, '\u{1}');
            Some((
                parts.next()?.trim().to_owned(),
                parts.next()?.to_owned(),
                parts.next()?.to_owned(),
            ))
        })
        .collect())
}

/// Which commits are undone now, and by what. An undo that was itself undone no longer counts.
fn reverted(repo: &Repo, head: &str) -> io::Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    // Newest first, so whether a commit was undone is known before what it undid.
    for (sha, _, message) in messages(repo, head)? {
        if let Some(target) = reverts_of(&message) {
            if !out.contains_key(&sha) {
                out.entry(target).or_insert(sha);
            }
        }
    }
    Ok(out)
}

/// The undo already made with `key`: `(its sha, what it undid)`.
fn undo_with_key(repo: &Repo, head: &str, key: &str) -> io::Result<Option<(String, String)>> {
    Ok(messages(repo, head)?
        .into_iter()
        .filter(|(_, author, message)| {
            author == OWNER && trailer(message, "Undo-Key: ") == Some(key)
        })
        .find_map(|(sha, _, message)| Some((sha, reverts_of(&message)?))))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    struct NoTests;

    impl Tester for NoTests {
        fn run(&self, _: &Path, _: &str) -> Outcome {
            Outcome::Unavailable
        }
    }

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = tree::remove(&self.0);
        }
    }

    fn hook(f: impl Fn(&str, &Path) -> bool + 'static) {
        SEAM.set(Some(Box::new(f)));
    }

    fn reopened(dir: &Dir) -> Vault {
        let (tools, root) = (dir.0.join("tools"), dir.0.join("vault"));
        Vault::open(tools, root, "Agent", Box::new(NoTests)).unwrap()
    }

    fn folder(path: &Path, file: &str, text: &str) {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join(file), text).unwrap();
    }

    /// A vault holding one tool, "t", with `a` saying "one"; and the tree of that.
    fn saved(label: &str) -> (Dir, Vault, String) {
        let name = format!("vault-swap-{label}-{}", random_hex().unwrap());
        let dir = Dir(std::env::temp_dir().join(name));
        let tool = dir.0.join("tools/t");
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("a"), "one").unwrap();
        fs::write(tool.join(tree::REASON_FILE), "why").unwrap();
        let (tools, root) = (dir.0.join("tools"), dir.0.join("vault"));
        let mut vault = Vault::open(tools, root, "Agent", Box::new(NoTests)).unwrap();
        vault.pass();
        let (repo, head) = vault.existing("t").unwrap();
        let tree = repo.rev(&format!("{head}^{{tree}}")).unwrap();
        (dir, vault, tree)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_write_that_fails_part_way_leaves_the_tool_as_it_was() {
        let (dir, vault, tree) = saved("partial");
        let source = dir.0.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("b"), "new").unwrap();
        symlink("b", source.join("z")).unwrap();
        assert!(vault.replace("t", &source, &tree).is_err());
        assert_eq!(names(&dir.0.join("tools")), ["t"]);
        assert_eq!(names(&dir.0.join("tools/t")), ["a"]);
    }

    #[test]
    fn an_edit_made_before_the_swap_puts_the_folder_back() {
        let (dir, vault, tree) = saved("edit");
        let source = dir.0.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("b"), "new").unwrap();
        // The agent edits after the caller compared: `replace` is past that look.
        fs::write(dir.0.join("tools/t/a"), "mine").unwrap();
        assert!(!vault.replace("t", &source, &tree).unwrap());
        assert_eq!(names(&dir.0.join("tools")), ["t"]);
        assert_eq!(names(&dir.0.join("tools/t")), ["a"]);
        assert_eq!(fs::read_to_string(dir.0.join("tools/t/a")).unwrap(), "mine");

        fs::write(dir.0.join("tools/t/a"), "one").unwrap();
        set_mode(&dir.0.join("tools/t"), 0o750);
        assert!(vault.replace("t", &source, &tree).unwrap());
        assert_eq!(names(&dir.0.join("tools")), ["t"]);
        assert_eq!(names(&dir.0.join("tools/t")), ["b"]);
        assert_eq!(mode(&dir.0.join("tools/t")), 0o750);
    }

    #[test]
    fn a_swap_back_that_fails_keeps_the_agents_folder_in_the_vault() {
        let (dir, vault, tree) = saved("swapback");
        let tools = dir.0.join("tools");
        let source = dir.0.join("source");
        folder(&source, "b", "new");
        // The agent edits after the caller compared, so the swap has to be undone, and the undo
        // (three renames, forced here) fails after the agent's folder was moved out of the way.
        fs::write(tools.join("t/a"), "mine").unwrap();
        let target = tools.join("t");
        hook(move |point, at| match point {
            "exchange" => at == target,
            "first-move" => {
                let _ = tree::remove(&target);
                false
            }
            _ => false,
        });
        assert!(vault.replace("t", &source, &tree).is_err());
        assert!(
            names(&tools).iter().all(|n| !n.starts_with(LEFTOVER)),
            "{:?}",
            names(&tools)
        );
        let kept = dir.0.join("vault/leftovers");
        let entries = names(&kept);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            fs::read_to_string(kept.join(&entries[0]).join("a")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn a_link_in_place_of_the_spare_folder_changes_nothing_outside() {
        let (dir, vault, tree) = saved("link");
        let victim = dir.0.join("victim");
        fs::create_dir(&victim).unwrap();
        set_mode(&victim, 0o700);
        set_mode(&dir.0.join("tools/t"), 0o750);
        // The agent moved the spare folder away and put a link to the keeper's side there.
        symlink(&victim, vault.beside("new", "t").unwrap()).unwrap();
        let spare = dir.0.join("tools").join(&names(&dir.0.join("tools"))[0]);
        assert!(vault.swap_in("t", &spare, &tree).is_err());
        assert_eq!(mode(&victim), 0o700);
        assert_eq!(names(&dir.0.join("tools")), ["t"]);
        assert_eq!(names(&dir.0.join("tools/t")), ["a"]);
    }

    #[test]
    fn dropping_a_reason_never_reaches_through_a_link() {
        let (dir, vault, _) = saved("reason");
        let victim = dir.0.join("victim");
        fs::create_dir(&victim).unwrap();
        fs::write(victim.join(tree::REASON_FILE), "keep").unwrap();
        symlink(&victim, dir.0.join("tools/linked")).unwrap();
        vault.drop_reason("linked");
        assert_eq!(names(&victim), [tree::REASON_FILE]);
    }

    #[test]
    fn what_a_crash_left_beside_a_tool_is_put_back_or_kept_in_the_vault() {
        let (dir, vault, _) = saved("crash");
        let tools = dir.0.join("tools");
        // Between the first two renames: the tool moved aside, the new folder not yet in place.
        let aside = vault.beside("old", "t").unwrap();
        fs::rename(tools.join("t"), &aside).unwrap();
        let built = vault.beside("new", "t").unwrap();
        fs::create_dir(&built).unwrap();
        fs::write(built.join("half"), "written").unwrap();
        reopened(&dir).recover();
        assert_eq!(names(&tools), ["t"]);
        assert_eq!(fs::read_to_string(tools.join("t/a")).unwrap(), "one");
        // The half-built folder is not lost either.
        let kept = dir.0.join("vault/leftovers");
        assert_eq!(names(&kept).len(), 1);

        // With the tool in place, a leftover is kept in the vault: it may hold unsaved work.
        let aside = vault.beside("old", "t").unwrap();
        folder(&aside, "a", "unsaved");
        // Opening alone touches nothing: a second vault must not take a working copy.
        let second = reopened(&dir);
        assert_eq!(names(&tools).len(), 2);
        second.recover();
        assert_eq!(names(&tools), ["t"]);
        let of_aside = || {
            let stem = aside.file_name().unwrap().to_str().unwrap();
            let mut all = names(&kept);
            all.retain(|n| n.starts_with(stem));
            all
        };
        let name = of_aside().remove(0);
        assert_eq!(
            fs::read_to_string(kept.join(&name).join("a")).unwrap(),
            "unsaved"
        );

        // The same name again is kept beside the first, not over it.
        folder(&aside, "a", "later");
        second.recover();
        assert_eq!(of_aside().len(), 2);
        assert_eq!(
            fs::read_to_string(kept.join(&name).join("a")).unwrap(),
            "unsaved"
        );
    }

    #[test]
    fn a_leftover_that_cannot_be_copied_stays_and_leaves_no_half_copy() {
        let (dir, vault, _) = saved("uncopyable");
        let left = vault.beside("old", "t").unwrap();
        folder(&left, "a", "work");
        symlink("a", left.join("z")).unwrap();
        vault.recover();
        assert_eq!(fs::read_to_string(left.join("a")).unwrap(), "work");
        assert_eq!(names(&dir.0.join("vault/leftovers")), Vec::<String>::new());
    }

    #[test]
    fn only_the_keepers_own_names_are_treated_as_leftovers() {
        let (dir, vault, _) = saved("names");
        let tools = dir.0.join("tools");
        let hex = "0".repeat(32);
        let others = [
            ".keeper-aside".to_owned(),
            ".keeper-new-abc.t".to_owned(),
            format!(".keeper-tmp-{hex}.t"),
            format!(".keeper-new-{hex}"),
            format!(".keeper-new-{}.t", "G".repeat(32)),
        ];
        for name in &others {
            folder(&tools.join(name), "a", "mine");
        }
        vault.recover();
        assert_eq!(names(&tools).len(), others.len() + 1);
    }

    #[test]
    fn what_recovery_keeps_is_limited_and_evicts_oldest_first() {
        let (dir, vault, _) = saved("limit");
        let kept = dir.0.join("vault/leftovers");
        let base = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        for n in 0..MAX_LEFTOVERS {
            let p = kept.join(format!("old-{n:02}"));
            fs::create_dir_all(&p).unwrap();
            let f = fs::File::create(p.join("m")).unwrap();
            f.set_modified(base + std::time::Duration::from_secs(n as u64))
                .unwrap();
            drop(f);
            fs::File::open(&p)
                .unwrap()
                .set_modified(base + std::time::Duration::from_secs(n as u64))
                .unwrap();
        }

        // Adding 5 more crash leftovers evicts the 5 oldest and keeps the newest 32,
        // while removing each crash leftover from the tools folder.
        for extra in 0..5 {
            let left = vault.beside("new", "t").unwrap();
            folder(&left, "a", &format!("more-{extra}"));
            vault.recover();
            assert!(
                !left.exists(),
                "leftover {extra} should be removed from tools"
            );
            assert_eq!(names(&kept).len(), MAX_LEFTOVERS);
        }
        let after = names(&kept);
        for evicted in 0..5 {
            assert!(
                !after.contains(&format!("old-{evicted:02}")),
                "old-{evicted:02} should have been evicted: {after:?}"
            );
        }
        for retained in 5..MAX_LEFTOVERS {
            assert!(
                after.contains(&format!("old-{retained:02}")),
                "old-{retained:02} should remain kept: {after:?}"
            );
        }

        // An existing oversized entry is evicted so a small new crash leftover is still recorded.
        fs::remove_dir_all(&kept).unwrap();
        fs::create_dir_all(kept.join("big")).unwrap();
        let file = fs::File::create(kept.join("big/f")).unwrap();
        file.set_len(MAX_LEFTOVER_BYTES).unwrap();
        let left = vault.beside("new", "t").unwrap();
        folder(&left, "a", "more");
        vault.recover();
        assert!(!left.exists());
        assert!(!kept.join("big").exists());
        assert_eq!(names(&kept).len(), 1);
    }

    #[test]
    fn a_single_oversized_leftover_is_refused_without_evicting_existing() {
        let (dir, vault, _) = saved("oversized");
        let kept = dir.0.join("vault/leftovers");
        fs::create_dir_all(kept.join("keep-me")).unwrap();
        let left = vault.beside("new", "t").unwrap();
        fs::create_dir_all(&left).unwrap();
        let file = fs::File::create(left.join("huge")).unwrap();
        file.set_len(MAX_LEFTOVER_BYTES + 1).unwrap();
        drop(file);
        vault.recover();
        assert!(left.exists(), "oversized leftover stays in place");
        assert_eq!(
            names(&kept),
            ["keep-me"],
            "existing leftovers must not be evicted"
        );
    }

    #[test]
    fn a_read_only_folder_is_still_replaced_and_leaves_nothing() {
        let (dir, vault, _) = saved("readonly");
        let tools = dir.0.join("tools");
        let source = dir.0.join("source");
        folder(&source, "b", "new");
        folder(&tools.join("t/sub"), "c", "kept");
        set_mode(&tools.join("t/sub"), 0o500);
        set_mode(&tools.join("t"), 0o555);
        assert!(vault.copy_from("t", &tools.join("t")).is_ok());
        let tree = vault.repo("t").stage().unwrap();
        assert!(vault.replace("t", &source, &tree).unwrap());
        assert_eq!(names(&tools), ["t"]);
        assert_eq!(names(&tools.join("t")), ["b"]);
        assert_eq!(mode(&tools.join("t")), 0o555);
    }

    #[test]
    fn a_folder_closed_before_the_swap_leaves_no_copy_behind() {
        let (dir, vault, tree) = saved("closed");
        let tools = dir.0.join("tools");
        let source = dir.0.join("source");
        folder(&source, "b", "new");
        set_mode(&tools.join("t"), 0o000);
        let _ = vault.replace("t", &source, &tree);
        assert_eq!(names(&tools), ["t"]);
        set_mode(&tools.join("t"), 0o700);
        assert_eq!(names(&tools.join("t")), ["a"]);
    }

    #[test]
    fn the_mode_goes_on_the_spare_folder_opened_not_on_what_takes_its_name() {
        let (dir, vault, tree) = saved("race-mode");
        let victim = dir.0.join("victim");
        fs::create_dir(&victim).unwrap();
        set_mode(&victim, 0o700);
        set_mode(&dir.0.join("tools/t"), 0o750);
        let source = dir.0.join("source");
        folder(&source, "b", "new");
        let (link_to, away) = (victim.clone(), dir.0.join("tools/away"));
        hook(move |point, spare| {
            if point == "spare-opened" {
                fs::rename(spare, &away).unwrap();
                symlink(&link_to, spare).unwrap();
            }
            false
        });
        let _ = vault.replace("t", &source, &tree);
        assert_eq!(mode(&victim), 0o700);
    }

    #[test]
    fn the_reason_is_removed_from_the_folder_opened_not_from_what_takes_its_name() {
        let (dir, vault, _) = saved("race-reason");
        let victim = dir.0.join("victim");
        folder(&victim, tree::REASON_FILE, "keep");
        let tool = dir.0.join("tools/t");
        fs::write(tool.join(tree::REASON_FILE), "why").unwrap();
        let (link_to, away) = (victim.clone(), dir.0.join("tools/away"));
        hook(move |point, folder| {
            if point == "tool-opened" {
                fs::rename(folder, &away).unwrap();
                symlink(&link_to, folder).unwrap();
            }
            false
        });
        vault.drop_reason("t");
        assert_eq!(names(&victim), [tree::REASON_FILE]);
        assert_eq!(names(&dir.0.join("tools/away")), ["a"]);
    }

    #[test]
    fn swapping_back_in_three_renames_moves_the_agents_folder_aside() {
        let (dir, vault, _) = saved("swap-back");
        let source = dir.0.join("source");
        folder(&source, "b", "new");
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let record = std::rc::Rc::clone(&seen);
        hook(move |point, at| {
            if point == "first-move" {
                record.borrow_mut().push(names(at));
            }
            point == "exchange"
        });
        // Not what the folder holds: it must be put back.
        assert!(!vault.replace("t", &source, &"0".repeat(40)).unwrap());
        // After a crash, what was moved aside is restored: both times it is the agent's folder.
        assert_eq!(*seen.borrow(), [vec!["a"], vec!["a"]]);
        assert_eq!(names(&dir.0.join("tools")), ["t"]);
        assert_eq!(names(&dir.0.join("tools/t")), ["a"]);
    }

    #[test]
    fn three_renames_swap_as_one_exchange_does() {
        let (dir, _, _) = saved("moves");
        let (a, b) = (dir.0.join("tools/t"), dir.0.join("tools/other"));
        fs::create_dir(&b).unwrap();
        let (aside, park) = (dir.0.join("tools/.aside"), dir.0.join("tools/.park"));
        exchange_by_moves(&a, &b, &aside, &park).unwrap();
        assert_eq!(names(&a), Vec::<String>::new());
        assert_eq!(names(&b), ["a"]);
        assert_eq!(names(&dir.0.join("tools")), ["other", "t"]);
    }

    #[test]
    fn three_renames_that_fail_part_way_leave_the_folder_in_place() {
        let (dir, _, _) = saved("rollback");
        let (gone, tool) = (dir.0.join("tools/gone"), dir.0.join("tools/t"));
        let (aside, park) = (dir.0.join("tools/.aside"), dir.0.join("tools/.park"));
        assert!(exchange_by_moves(&gone, &tool, &aside, &park).is_err());
        assert_eq!(names(&dir.0.join("tools")), ["t"]);
        assert_eq!(names(&tool), ["a"]);
    }

    #[test]
    fn a_name_taken_before_the_last_rename_undoes_the_swap_and_keeps_what_took_it() {
        let (dir, _, _) = saved("taken");
        let tools = dir.0.join("tools");
        let (a, b) = (tools.join("new"), tools.join("t"));
        folder(&a, "b", "new");
        hook(|point, name| {
            if point == "second-move" {
                folder(name, "c", "squatter");
            }
            false
        });
        let (aside, park) = (tools.join(".aside"), tools.join(".park"));
        assert!(exchange_by_moves(&a, &b, &aside, &park).is_err());
        assert_eq!(names(&tools), [".park", "new", "t"]);
        assert_eq!(names(&a), ["b"]);
        assert_eq!(names(&b), ["a"]);
        assert_eq!(names(&park), ["c"]);
    }
}
