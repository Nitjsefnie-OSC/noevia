//! Fixed-argument `git` calls on the keeper's own repositories. No shell, no hooks, no global or
//! system configuration, and attributes pinned so nothing in a tool can choose a filter.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub struct Repo {
    pub git_dir: PathBuf,
    pub work_tree: PathBuf,
}

pub struct Author<'a> {
    pub name: &'a str,
    pub at_seconds: u64,
}

fn base() -> Command {
    let mut git = Command::new("git");
    git.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", "/nonexistent")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
    for setting in [
        "core.hooksPath=/dev/null",
        "core.fsmonitor=false",
        "core.autocrlf=false",
        "core.safecrlf=false",
        "core.quotePath=false",
        "commit.gpgSign=false",
        "protocol.allow=never",
        "gc.auto=0",
    ] {
        git.args(["-c", setting]);
    }
    git.stdin(Stdio::null());
    git
}

fn failed(what: &str) -> io::Error {
    io::Error::other(format!("git {what} failed"))
}

impl Repo {
    /// Reading history needs no work tree, so it never depends on the staging folder, which the
    /// writer empties and refills.
    fn command(&self) -> Command {
        let mut git = base();
        git.arg("--git-dir")
            .arg(&self.git_dir)
            .current_dir(&self.git_dir);
        git
    }

    /// Run a command that reads or writes the staging folder.
    fn in_work_tree(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        let out = base()
            .arg("--git-dir")
            .arg(&self.git_dir)
            .arg("--work-tree")
            .arg(&self.work_tree)
            .current_dir(&self.work_tree)
            .args(args)
            .output()?;
        if !out.status.success() {
            return Err(failed(args.first().copied().unwrap_or("command")));
        }
        Ok(out.stdout)
    }

    /// Create the repository when it is missing.
    ///
    /// # Errors
    /// When `git init` or the attribute file cannot be written.
    pub fn init(&self) -> io::Result<()> {
        if self.git_dir.join("HEAD").is_file() {
            return Ok(());
        }
        let out = base()
            .args(["init", "--quiet", "--bare", "--initial-branch=main"])
            .arg(&self.git_dir)
            .output()?;
        if !out.status.success() {
            return Err(failed("init"));
        }
        let info = self.git_dir.join("info");
        std::fs::create_dir_all(&info)?;
        // Highest precedence: an in-tree .gitattributes cannot turn on a filter or line rewriting.
        std::fs::write(
            info.join("attributes"),
            "* -text -filter -ident -eol -working-tree-encoding !diff !merge\n",
        )
    }

    fn output(&self, args: &[&str]) -> io::Result<Output> {
        self.command().args(args).output()
    }

    /// Run and return stdout; a non-zero exit is an error.
    ///
    /// # Errors
    /// When git cannot run or reports failure.
    pub fn run(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        let out = self.output(args)?;
        if !out.status.success() {
            return Err(failed(args.first().copied().unwrap_or("command")));
        }
        Ok(out.stdout)
    }

    fn line(&self, args: &[&str]) -> io::Result<String> {
        Ok(String::from_utf8_lossy(&self.run(args)?).trim().to_owned())
    }

    /// The newest commit, or `None` in an empty repository.
    #[must_use]
    pub fn head(&self) -> Option<String> {
        self.rev("refs/heads/main")
    }

    /// The object a revision names.
    #[must_use]
    pub fn rev(&self, name: &str) -> Option<String> {
        self.line(&["rev-parse", "--verify", "--quiet", name]).ok()
    }

    /// The tree of everything now in the work tree.
    ///
    /// # Errors
    /// When git cannot index the folder.
    pub fn stage(&self) -> io::Result<String> {
        self.run(&["read-tree", "--empty"])?;
        self.in_work_tree(&["add", "--all", "--force", "--", "."])?;
        self.line(&["write-tree"])
    }

    /// Commit `tree` on top of `parent` and move `main`, only if it is still at `parent`.
    ///
    /// # Errors
    /// When `main` moved or git fails.
    pub fn commit(
        &self,
        tree: &str,
        parent: Option<&str>,
        message: &str,
        author: &Author<'_>,
    ) -> io::Result<String> {
        let mut git = self.command();
        let date = format!("{} +0000", author.at_seconds);
        for (role, name) in [("AUTHOR", author.name), ("COMMITTER", "sandbox keeper")] {
            git.env(format!("GIT_{role}_NAME"), name)
                .env(format!("GIT_{role}_EMAIL"), "sandbox@localhost")
                .env(format!("GIT_{role}_DATE"), &date);
        }
        git.args(["commit-tree", tree, "-F", "-"]);
        if let Some(parent) = parent {
            git.args(["-p", parent]);
        }
        let mut child = git
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(message.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(failed("commit-tree"));
        }
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let old = parent.map_or_else(|| "0".repeat(40), str::to_owned);
        self.run(&["update-ref", "refs/heads/main", &sha, &old])?;
        Ok(sha)
    }

    /// Put `main` back to `sha` (only used when a folder could not be written after a commit).
    ///
    /// # Errors
    /// When git fails.
    pub fn reset(&self, sha: &str) -> io::Result<()> {
        self.run(&["update-ref", "refs/heads/main", sha]).map(drop)
    }

    /// Fill the (empty) work tree with the files of `commit`.
    ///
    /// # Errors
    /// When git fails.
    pub fn check_out(&self, commit: &str) -> io::Result<()> {
        self.run(&["read-tree", "--empty"])?;
        self.run(&["read-tree", commit])?;
        self.in_work_tree(&["checkout-index", "--all", "--force"])
            .map(drop)
    }

    /// Whether `sha` is `main` or an ancestor of it.
    #[must_use]
    pub fn in_history(&self, sha: &str) -> bool {
        self.output(&["merge-base", "--is-ancestor", sha, "refs/heads/main"])
            .is_ok_and(|o| o.status.success())
    }

    /// The tree of `head` with the changes of `sha` undone; `None` when later commits conflict.
    ///
    /// # Errors
    /// When git cannot run the merge.
    pub fn tree_without(&self, head: &str, sha: &str) -> io::Result<Option<String>> {
        let base = format!("--merge-base={sha}");
        let parent = format!("{sha}^");
        let out = self.output(&["merge-tree", "--write-tree", &base, head, &parent])?;
        match out.status.code() {
            Some(0) => Ok(String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .map(str::to_owned)),
            Some(1) => Ok(None),
            _ => Err(failed("merge-tree")),
        }
    }
}

/// Whether `text` is a full object id.
#[must_use]
pub fn is_sha(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Remove and recreate a directory the keeper owns.
///
/// # Errors
/// When it cannot be removed or created.
pub fn fresh_dir(path: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::create_dir_all(path)
}
