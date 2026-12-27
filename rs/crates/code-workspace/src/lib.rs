//! noevia-core `server/code-workspace.cjs` in Rust (R7 step 2, part 1): one writer per workspace.
//! A Code task never runs in the registered repository's own tree; it gets a git worktree (or,
//! when the harness runs as another user, a `git clone --shared`) on its own branch, recorded in
//! `<dir>/code-workspaces/<task>.json`: the claim, the release (with the clone's save-back),
//! restart recovery, containment and the live head here; the pipeline's reads (`change`,
//! `projectSnapshot`, `reclaim`, the verified merge, `verifyCheckout`) in [`pipeline`].
//!
//! Records and the trust file are byte-compatible with Node's (`JSON.stringify` of the record in
//! its key order), so either side can read what the other wrote. Every git call is
//! [`git::Git::run`], with Node's environment, deadline and error text.
//!
//! A tree a harness has held is hostile input: git runs commands its `.git/config`, hooks and
//! attributes name. Every git call on such a tree switches those off ([`HOSTILE_OFF`], and for the
//! release's own status, add and commit also [`CLONE_EXTRA`]), a clone whose configuration (or
//! per-worktree config, `commondir`, nested repository, attributes) reaches for them anyway is
//! refused before anything is run on it, and the pinned configuration files (they hold the engine
//! key) are removed without following a link. A clone is taken back from the harness user sealed
//! ([`seal_tree`]) and its `.git/config` replaced by a copy only noevia has open, all through
//! directory descriptors (noevia-core#2528, #2529; core 0c294a3).
//!
//! **Fixed on purpose against Node** (tested in tests/replay.rs, recorded in the fixture's
//! `differences` scenario):
//! 1. A stray `*.json` in `code-workspaces/` whose name is not a task id is skipped by [`Workspaces::list`];
//!    in Node it made `list()` throw inside its own `try` and return `[]`, which switched off the
//!    one-writer check for every repository.
//! 2. A git failure that escapes a claim (git's own refusal of the worktree or clone) carries no
//!    status (a 500 for the route); Node's error kept execFileSync's exit code as its `status`
//!    (128), which a route then answered with.
//! 3. A record file that is not a JSON object reads as absent.
//! 4. The pinned files are removed through directory file descriptors opened with `O_NOFOLLOW`
//!    (`openat`/`unlinkat`), so a link the harness swaps in after a check is never followed; Node
//!    still checks by path and then acts by path (the hand-over, the seal and the removal of a
//!    tree are descriptor walks in Node now too, and are parity).
//! 5. The config copy that freezes a released clone's `.git/config` is not written when `.git` is
//!    a link or a file rather than a directory (the refusal that follows is the same answer):
//!    Node wrote it, and renamed it over `config`, in whatever directory the link named.
//!
//! 6. A released clone's attribute files (`.git/info/attributes` and every `.gitattributes`) are
//!    opened relative to the descriptor of the directory the walk holds, with `O_NOFOLLOW` and
//!    `O_NONBLOCK`, checked with `fstat` and read through a cap (4 MiB each, 32 MiB together): one
//!    that is a link, a FIFO, a device, a socket or too large is hostile and ends the release
//!    `stuck` with that reason. Node read them by path with `readFileSync`, which follows a link
//!    (`/dev/zero` is read until memory runs out) and blocks on a FIFO (the whole server's lock is
//!    held meanwhile); a link that dangles was skipped there and is refused here.
//! 7. The config copy that freezes a clone's `.git/config` is read from the descriptor whose
//!    `fstat` was checked (the same device and inode as the `lstat` before it), through a cap of
//!    1 MiB, and a larger config is refused (a sparse file of any length is not read into memory);
//!    [`Workspaces::release`] also refuses one over the cap when no copy is made. Node reads it whole.
//! 8. A partial clone cannot make noevia contact a remote the harness chose: the release's `status`,
//!    `add` and `commit` run with `-c protocol.allow=never` (in [`CLONE_EXTRA`]), every git call
//!    carries `GIT_NO_LAZY_FETCH=1`, and a config that sets `extensions.partialclone`,
//!    `remote.<name>.promisor` or `remote.<name>.partialclonefilter` is refused (`HOSTILE_KEYS`). Node runs `status --porcelain` (rename detection reads blobs) and git fetches whatever
//!    is missing from the promisor remote the config names.
//! 9. Sealing a tree ([`seal_tree`]) also removes `system.posix_acl_access` from each directory,
//!    file and FIFO, and `system.posix_acl_default` from each directory, through the open
//!    descriptor (ENODATA and ENOTSUP are no error), before the modes are cut back: a default ACL
//!    would give the harness user write on whatever noevia creates there, and an access ACL entry
//!    for it survives a `chmod` of the group bits. Node leaves them.
//! 10. Sealing strips group and other write from a FIFO (opened `O_NONBLOCK`, `fstat`-checked,
//!     `fchmod`) and from a socket (an `O_PATH` descriptor, checked with `fstat`, changed through
//!     `/proc/self/fd/<n>` where `/proc` is mounted, else left). Remaining gap: a device node, which
//!     is neither opened nor changed (none can be made without CAP_MKNOD), and a FIFO or socket
//!     with a second link, which keeps its mode (the other name may be anywhere; same as a file).
//! 11. In worktree mode `branch -D` runs with [`HOSTILE_OFF`] (Node runs it bare).
//!
//! Parity with Node 0c294a3 that was a difference before: a released clone is refused when its
//! config turns on commit signing or names any program, hook, further config file or repository
//! (`HOSTILE_KEYS`), has `extensions.worktreeConfig`, `.git/config.worktree`, `.git/commondir` or
//! a nested repository, or has attributes nested 65 levels down or unreadable (names are walked as
//! bytes, a name that is not UTF-8 is no reason to refuse); `contains` answers false for a path
//! that exists but cannot be resolved; an empty branch is no branch. No `/proc` is needed (Node
//! refuses a hand-over without `/proc/self/fd`), and a tree or home is removed through directory
//! descriptors that are never followed, stopping 256 levels down with an error ([`remove_all`];
//! the release ignores it for a home, as Node does, and keeps the clone it cannot remove `stuck`).
//!
//! OS error texts: libuv's for the few the records can carry (`ENOENT: no such file or directory,
//! lstat '<path>'`), Rust's for any other (an `lchown` that failed, an unremovable tree).

#![forbid(unsafe_code)]

pub mod git;
pub mod paths;
pub mod pipeline;

use git::{Git, GitError, RunOptions};
use js_json::{wtf16, JValue};
use paths::{dirname, join, realpath, relative, resolve};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Mutex;

/// code-workspace.cjs `BRANCH_PREFIX`.
pub const BRANCH_PREFIX: &str = "noevia/task-";
/// Switches off what git would run from a tree's own config, hooks and attributes.
pub const HOSTILE_OFF: [&str; 10] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "commit.gpgSign=false",
    "-c",
    "tag.gpgSign=false",
];
/// What the release's own `status`, `add` and `commit` in a clone add to [`HOSTILE_OFF`]: no
/// auto-maintenance (a commit starts it, and it reads the clone's config), no submodule recursion,
/// and no transport at all (`protocol.allow=never`: a partial clone's lazy fetch, which a rename
/// detection in `status` can start, would otherwise contact the remote the harness named).
pub const CLONE_EXTRA: [&str; 12] = [
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "-c",
    "diff.ignoreSubmodules=all",
    "-c",
    "submodule.recurse=false",
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "protocol.allow=never",
];
const COMMITTER_NAME: &str = "noevia";
const COMMITTER_EMAIL: &str = "noevia@localhost";
/// Harness state and generated bytecode/cache directories that are never the task's work.
const HARNESS_LEAVINGS: [&str; 28] = [
    ".cache/",
    ".config/",
    ".local/",
    ".opencode/",
    ".claude/",
    ".codex/",
    ".qwen/",
    ".pi/",
    ".dsh/",
    "opencode.json",
    "opencode.jsonc",
    ".aider*",
    "node_modules/.cache/",
    "__pycache__/",
    "*.py[cod]",
    ".pytest_cache/",
    ".mypy_cache/",
    ".ruff_cache/",
    ".tox/",
    ".nox/",
    ".hypothesis/",
    ".coverage",
    "*.egg-info/",
    ".eslintcache",
    "*.tsbuildinfo",
    ".parcel-cache/",
    ".turbo/",
    ".DS_Store",
];

/// A refused operation: Node's `Error` with its `status` (`None`: a 500) and message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub status: Option<u16>,
    /// The pipeline reads' stable reason (`no_workspace`, `too_large`, `stale_sha`, …).
    pub code: Option<&'static str>,
    pub message: String,
}

impl Error {
    fn new(status: Option<u16>, message: impl Into<String>) -> Error {
        Error {
            status,
            code: None,
            message: message.into(),
        }
    }
}

fn os(e: &io::Error) -> Error {
    Error::new(None, e.to_string())
}

fn raw(e: GitError) -> Error {
    Error::new(None, e.message)
}

/// A user and group id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ids {
    pub uid: u32,
    pub gid: u32,
}

/// How a task's tree is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A `git worktree` of the repository: the harness runs as noevia.
    Worktree,
    /// A `git clone --shared`: the harness runs as another user and must own its repository.
    Clone,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Worktree => "worktree",
            Mode::Clone => "clone",
        }
    }
}

/// `createCodeWorkspaces` options.
#[derive(Debug, Clone)]
pub struct Options {
    /// The tenant's directory (absolute); records live in `<dir>/code-workspaces`.
    pub dir: String,
    /// Where the trees go when not beside the records (a volume the sandbox mounts at the same path).
    pub tree_root: Option<String>,
    /// Who the harness runs as: each new tree is handed to them.
    pub owner: Option<Ids>,
    /// Who this process runs as (Node's `process.getuid()`), to take a clone back on release;
    /// `None` is this process's own ids.
    pub noevia: Option<Ids>,
    /// `None`: a clone when there is an owner, else a worktree.
    pub mode: Option<Mode>,
    /// This process: claims of another epoch are interrupted by [`Workspaces::recover`].
    pub epoch: String,
    /// The output cap for a diff read for review (`None`: [`pipeline::CHANGE_MAX_BUFFER`]).
    pub change_max_buffer: Option<usize>,
}

/// What [`Workspaces::claim`] takes.
#[derive(Debug, Clone, Default)]
pub struct Claim<'a> {
    pub task_id: &'a str,
    pub repo_path: &'a str,
    pub branch: Option<&'a str>,
    pub capabilities: &'a [String],
    pub domains: &'a [String],
    /// The harness's pinned config paths, as given (anything not a plain relative path is dropped).
    pub pinned: &'a [JValue],
}

type Clock = Box<dyn Fn() -> f64 + Send + Sync>;
type Chown = Box<dyn Fn(&Path, Ids) -> io::Result<()> + Send + Sync>;
/// How a tree is taken back from the harness user: like a [`Chown`], and sealed (see [`seal_tree`]).
pub type Seal = Box<dyn Fn(&Path, Ids) -> io::Result<()> + Send + Sync>;
/// How a worktree or harness-home directory is removed (default: [`remove_all`]).
pub type Cleaner = Box<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;

fn cwd_or_root() -> String {
    std::env::current_dir()
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .unwrap_or_else(|| "/".into())
}

/// One tenant's task workspaces.
pub struct Workspaces {
    root: String,
    trees: String,
    trust_file: String,
    owner: Option<Ids>,
    noevia: Option<Ids>,
    mode: Mode,
    epoch: String,
    now: Clock,
    git: Git,
    chown: Chown,
    seal: Seal,
    cleaner: Option<Cleaner>,
    defer_handover: bool,
    change_max_buffer: usize,
    lock: Mutex<()>,
}

/// `/^[0-9a-f-]{36}$/`.
pub fn valid_task_id(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
}

fn branch_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
        && !name.contains("..")
        && !name.starts_with('-')
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

fn hostile(list: &[&str]) -> Vec<String> {
    HOSTILE_OFF
        .iter()
        .chain(list.iter())
        .map(|s| (*s).to_string())
        .collect()
}

/// code-workspace.cjs `CLONE_OFF`: [`HOSTILE_OFF`] and [`CLONE_EXTRA`], then `list`.
fn clone_off(list: &[&str]) -> Vec<String> {
    HOSTILE_OFF
        .iter()
        .chain(CLONE_EXTRA.iter())
        .chain(list.iter())
        .map(|s| (*s).to_string())
        .collect()
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn opt_str(v: Option<String>) -> JValue {
    v.map_or(JValue::Null, JValue::Str)
}

fn ids_value(ids: Option<Ids>) -> JValue {
    ids.map_or(JValue::Null, |i| {
        JValue::obj([
            ("uid", JValue::Num(f64::from(i.uid))),
            ("gid", JValue::Num(f64::from(i.gid))),
        ])
    })
}

fn ids_of(v: &JValue) -> Option<Ids> {
    let uid = v.get("uid").as_num()?;
    let gid = v.get("gid").as_num()?;
    let ok = |n: f64| n >= 0.0 && n <= f64::from(u32::MAX) && n.fract() == 0.0;
    (ok(uid) && ok(gid)).then_some(Ids {
        uid: uid as u32,
        gid: gid as u32,
    })
}

/// `{...record, k: v, ...}`: an existing key keeps its place, a new one goes at the end.
fn with(record: &JValue, pairs: Vec<(&str, JValue)>) -> JValue {
    let mut items = match record {
        JValue::Obj(items) => items.clone(),
        _ => Vec::new(),
    };
    for (k, v) in pairs {
        wtf16::set(&mut items, k, v);
    }
    JValue::Obj(items)
}

fn text_of(v: &JValue) -> String {
    js_json::to_js_string(v).unwrap_or_default()
}

/// The first line of `text`.
fn first_line(text: &str) -> &str {
    text.split('\n').next().unwrap_or("")
}

/// `gitReason`: what git actually refused.
fn git_reason(error: &GitError) -> String {
    let text = if error.stderr.is_empty() {
        error.message.as_str()
    } else {
        error.stderr.as_str()
    };
    let lower = text.to_lowercase();
    if lower.contains("dubious ownership") {
        return "That repository is owned by another user and git refused to read it.".into();
    }
    if lower.contains("not a git repository") {
        return "Not a git repository".into();
    }
    let first = js_slice(first_line(text), 200);
    let first = if first.is_empty() {
        "unknown error"
    } else {
        first.as_str()
    };
    format!("git could not read that repository: {first}")
}

/// `s.slice(0, n)` in UTF-16 units.
fn js_slice(text: &str, n: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in text.chars() {
        let w = c.len_utf16();
        if units + w > n {
            if units < n {
                // JS keeps the high surrogate of a cut pair; held as U+FFFD here.
                out.push('\u{FFFD}');
            }
            break;
        }
        units += w;
        out.push(c);
    }
    out
}

/// `pinnedPaths`: relative, plain paths only.
pub fn pinned_paths(list: &[JValue]) -> Vec<String> {
    list.iter()
        .filter_map(|v| js_json::to_js_string(v).ok())
        .filter(|p| {
            !p.is_empty()
                && !p.starts_with('/')
                && !p.split(['/', '\\']).any(|part| part == "..")
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
        })
        .collect()
}

fn pins_of(record: &JValue) -> Vec<String> {
    match record.get("pinned") {
        JValue::Arr(items) => pinned_paths(items),
        _ => Vec::new(),
    }
}

/// A key a released clone's `.git/config` must not set (code-workspace.cjs `HOSTILE_KEYS`): every
/// key git-config(1) documents as naming a program, a hook, a file of more configuration or
/// another repository. `k` is lower-cased.
fn hostile_key(k: &str) -> bool {
    let rest_ends = |prefix: &str, suffix: &str| {
        k.strip_prefix(prefix)
            .is_some_and(|rest| rest.ends_with(suffix))
    };
    let prefixed = |prefixes: &[&str]| prefixes.iter().any(|p| k.starts_with(p));
    let one_of = |keys: &[&str]| keys.contains(&k);
    k.starts_with("filter.")
        || rest_ends("diff.", ".command")
        || rest_ends("diff.", ".textconv")
        || rest_ends("merge.", ".driver")
        // `core.fsmonitor` and anything that continues it (`core.fsmonitorHookVersion`).
        || k.starts_with("core.fsmonitor")
        || one_of(&[
            "core.hookspath",
            "core.sshcommand",
            "core.gitproxy",
            "core.worktree",
            "core.askpass",
            "core.editor",
            "core.pager",
        ])
        || k.strip_prefix("credential.")
            .is_some_and(|rest| rest == "helper" || rest.ends_with(".helper"))
        || prefixed(&["alias.", "include.", "includeif.", "uploadpack.", "receive.", "sendemail."])
        // Signing runs gpg.program (or gpg.<format>.program, gpg.ssh.defaultKeyCommand) on commit.
        || k.starts_with("gpg.")
        || one_of(&[
            "commit.gpgsign",
            "tag.gpgsign",
            "push.gpgsign",
            "tag.forcesignannotated",
        ])
        // With this set git also reads `.git/config.worktree`, which nothing here reads.
        || k == "extensions.worktreeconfig"
        // A partial clone fetches what is missing from its promisor remote, whatever git command
        // wants the object (a rename detection in `status`).
        || k == "extensions.partialclone"
        || rest_ends("remote.", ".promisor")
        || rest_ends("remote.", ".partialclonefilter")
        || one_of(&[
            "core.alternaterefscommand",
            "core.alternaterefsprefixes",
            "sequence.editor",
            "diff.external",
            "diff.tool",
            "diff.guitool",
            "merge.tool",
            "merge.guitool",
            "interactive.difffilter",
            "web.browser",
            "help.browser",
            "gc.recentobjectshook",
            "gc.repackfilter",
            "gc.repackfilterto",
        ])
        || prefixed(&[
            "fsmonitor.",
            "difftool.",
            "mergetool.",
            "guitool.",
            "pager.",
            "browser.",
            "man.",
            "instaweb.",
            "gitcvs.",
            "trailer.",
            "maintenance.",
            "submodule.",
            "url.",
            "protocol.",
        ])
        || ["uploadpack", "receivepack", "proxy", "vcs"]
            .iter()
            .any(|name| rest_ends("remote.", &format!(".{name}")))
}

/// JS `\s`.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// `/(^|\s)filter=/m`.
fn names_filter(body: &str) -> bool {
    body.match_indices("filter=").any(|(i, _)| {
        i == 0
            || body
                .get(..i)
                .and_then(|head| head.chars().next_back())
                .is_some_and(js_space)
    })
}

/// Directory entries in byte order (Node's readdirSync: libuv sorts them).
fn sorted_entries(dir: &str) -> io::Result<Vec<(String, fs::FileType)>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        out.push((name, entry.file_type()?));
    }
    out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    Ok(out)
}

fn mkdirs(dir: &str, mode: u32) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    builder.create(dir)
}

fn write_private(path: &str, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

/// `removeTree`: `target` and everything under it removed, never following a link. The walk goes
/// through directory descriptors opened with `O_NOFOLLOW` (`unlinkat` relative to each), so a
/// directory swapped for a link while it runs is refused instead of followed and emptied, and it
/// stops with an error 256 levels down ([`MAX_CHOWN_DEPTH`]: what Node's `removeTree` allows), leaving
/// what it has not reached. A missing `target` is no error; a file or link is unlinked itself.
pub fn remove_all(target: &str) -> io::Result<()> {
    use rustix::fs::{open, Mode, OFlags};
    use rustix::io::Errno;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let top = match open(target, flags, Mode::empty()) {
        Ok(top) => top,
        Err(Errno::NOENT) => return Ok(()),
        Err(Errno::NOTDIR | Errno::LOOP) => {
            return match fs::remove_file(target) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        }
        Err(e) => return Err(e.into()),
    };
    empty_dir(&top, 0)?;
    drop(top);
    fs::remove_dir(target)
}

/// Removes the immediate child directory `child` inside the pinned directory descriptor `parent`,
/// never following symlinks (`openat(O_NOFOLLOW | O_DIRECTORY)` + `unlinkat(REMOVEDIR)`). A missing
/// child returns `Ok(false)`; a removed directory returns `Ok(true)`. Symlinks and non-directories
/// are refused with an error so callers cannot trick removal across a root boundary.
pub fn remove_child_dir_fd(parent: &rustix::fd::OwnedFd, child: &str) -> io::Result<bool> {
    use rustix::fs::{openat, unlinkat, AtFlags, Mode, OFlags};
    use rustix::io::Errno;
    if child.is_empty()
        || child == "."
        || child == ".."
        || child.contains('/')
        || child.contains('\0')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid child name",
        ));
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = match openat(parent, child, flags, Mode::empty()) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(false),
        Err(Errno::LOOP | Errno::NOTDIR) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target is not a real directory",
            ));
        }
        Err(e) => return Err(e.into()),
    };
    empty_dir(&dir, 0)?;
    drop(dir);
    match unlinkat(parent, child, AtFlags::REMOVEDIR) {
        Ok(()) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Removes every entry of the open directory `fd` (see [`remove_all`]).
fn empty_dir(fd: &rustix::fd::OwnedFd, depth: usize) -> io::Result<()> {
    use rustix::fs::{fstat, openat, statat, unlinkat, AtFlags, Dir, FileType, Mode, OFlags};
    use rustix::io::Errno;
    if depth > MAX_CHOWN_DEPTH {
        return Err(io::Error::other("the tree is nested too deeply to remove"));
    }
    let mut names = Vec::new();
    for entry in Dir::read_from(fd)? {
        let entry = entry?;
        if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
            names.push(entry.file_name().to_owned());
        }
    }
    for name in names {
        let st = match statat(fd, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => continue,
            Err(e) => return Err(e.into()),
        };
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
            match unlinkat(fd, name.as_c_str(), AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(e) => return Err(e.into()),
            }
            continue;
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let child = match openat(fd, name.as_c_str(), flags, Mode::empty()) {
            Ok(child) => child,
            Err(Errno::NOENT) => continue,
            Err(Errno::LOOP | Errno::NOTDIR) => {
                return Err(io::Error::other(format!(
                    "{}: it was replaced while it was being removed",
                    name.to_string_lossy()
                )))
            }
            Err(e) => return Err(e.into()),
        };
        let now = fstat(&child)?;
        if FileType::from_raw_mode(now.st_mode) != FileType::Directory
            || now.st_dev != st.st_dev
            || now.st_ino != st.st_ino
        {
            return Err(io::Error::other(format!(
                "{}: it was replaced while it was being removed",
                name.to_string_lossy()
            )));
        }
        empty_dir(&child, depth + 1)?;
        drop(child);
        match unlinkat(fd, name.as_c_str(), AtFlags::REMOVEDIR) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// How deep [`chown_tree`] and [`seal_tree`] go before they refuse the tree (code-workspace.cjs
/// `defaultChown`).
const MAX_CHOWN_DEPTH: usize = 256;
/// The most one attribute file of a released clone may weigh before it is refused (git's own limit
/// is 100 MiB; a harness that wants more than this in a `.gitattributes` has no honest reason).
const ATTRIBUTES_FILE_MAX: usize = 4 * 1024 * 1024;
/// The most all of a clone's attribute files may weigh together (bounds the time one release
/// spends reading files a harness made large).
const ATTRIBUTES_TOTAL_MAX: usize = 32 * 1024 * 1024;
/// The most entries the attribute walk of a released clone visits, and the most bytes of
/// `.gitattributes` paths it keeps, before it refuses the tree (a harness can make millions of
/// empty files under long names; the read budget above does not count those).
const ATTRIBUTES_WALK_ENTRIES: usize = 1_000_000;
const ATTRIBUTES_WALK_PATHS: usize = 4 * 1024 * 1024;
/// The most a clone's `.git/config` may weigh before the release refuses it.
const CONFIG_MAX: usize = 1024 * 1024;
/// The most a clone's `.git/objects/info/alternates` may weigh (it names one directory).
const ALTERNATES_MAX: u64 = 64 * 1024;
/// The most entries of a released clone's `.git/objects` the release checks before refusing it.
const OBJECTS_WALK_ENTRIES: usize = 1_000_000;
/// How deep a released clone's `.git/objects` may nest (git's own layout is two levels).
const OBJECTS_WALK_DEPTH: usize = 4;

/// Node's error code for an OS error, as far as this crate names them.
fn errno_code(e: &io::Error) -> Option<&'static str> {
    Some(match e.raw_os_error()? {
        1 => "EPERM",
        2 => "ENOENT",
        5 => "EIO",
        9 => "EBADF",
        12 => "ENOMEM",
        13 => "EACCES",
        16 => "EBUSY",
        17 => "EEXIST",
        18 => "EXDEV",
        20 => "ENOTDIR",
        21 => "EISDIR",
        24 => "EMFILE",
        28 => "ENOSPC",
        30 => "EROFS",
        36 => "ENAMETOOLONG",
        39 => "ENOTEMPTY",
        40 => "ELOOP",
        _ => return None,
    })
}

/// libuv's text for a failed call: `ENOENT: no such file or directory, lstat '<path>'` (an error
/// this crate has no name for keeps Rust's own text).
fn uv_error(e: &io::Error, syscall: &str, path: &str) -> io::Error {
    let desc = match errno_code(e) {
        Some("EPERM") => "operation not permitted",
        Some("ENOENT") => "no such file or directory",
        Some("EIO") => "i/o error",
        Some("EBADF") => "bad file descriptor",
        Some("ENOMEM") => "not enough memory",
        Some("EACCES") => "permission denied",
        Some("EBUSY") => "resource busy or locked",
        Some("EEXIST") => "file already exists",
        Some("EXDEV") => "cross-device link not permitted",
        Some("ENOTDIR") => "not a directory",
        Some("EISDIR") => "illegal operation on a directory",
        Some("EMFILE") => "too many open files",
        Some("ENOSPC") => "no space left on device",
        Some("EROFS") => "read-only file system",
        Some("ENAMETOOLONG") => "name too long",
        Some("ENOTEMPTY") => "directory not empty",
        Some("ELOOP") => "too many symbolic links encountered",
        _ => return io::Error::new(e.kind(), e.to_string()),
    };
    let code = errno_code(e).unwrap_or("");
    io::Error::other(format!("{code}: {desc}, {syscall} '{path}'"))
}

/// code-workspace.cjs `defaultChown`: `target` and every entry under it handed to `ids`, links
/// themselves not followed. The walk goes through directory file descriptors opened with
/// `O_NOFOLLOW` (`fchownat` relative to each), so a directory swapped for a link, or for another
/// directory, while it runs is refused and the walk stops (Node walked by path: noevia-core#2529).
/// A directory is given away only after everything in it, so nothing can be planted ahead of the
/// walk in a tree noevia made. A regular file with a second link is left as it is: the other name
/// may be anywhere.
pub fn chown_tree(target: &Path, ids: Ids) -> io::Result<()> {
    walk_tree(target, ids, false, &|_| {})
}

/// [`chown_tree`] with `seal`: taking a tree back. Each directory is taken and loses group and
/// other write (and setuid, setgid and sticky) before it is read, so nothing can be added behind
/// the walk, and its regular files lose them too: the kernel clears setuid and setgid on chown, and
/// putting them back on a file that is now noevia's would make a setuid program out of whatever
/// the harness wrote.
pub fn seal_tree(target: &Path, ids: Ids) -> io::Result<()> {
    walk_tree(target, ids, true, &|_| {})
}

/// Runs [`chown_tree`] directly on an already-opened directory descriptor (`O_NOFOLLOW | O_DIRECTORY`)
/// in strict helper mode (#4317 / #4325 H1):
/// - opens every entry via `openat(O_PATH | O_NOFOLLOW | O_CLOEXEC)` and operates strictly via fd
///   (`/proc/self/fd` / `AT_EMPTY_PATH`), never by name after `statat`;
/// - refuses any non-directory with `st_nlink > 1` (regular file, FIFO, socket, symlink);
/// - refuses FIFOs, sockets, and device nodes outright (allows only directories, regular files,
///   and symlinks; symlinks are skipped and never followed);
/// - refuses mount crossings (`st_dev != root_dev`);
/// - when running as uid 0, holds each walked directory at `0:0 0700` during traversal and
///   applies target ownership only after children finish.
pub fn chown_dir_fd(dir: &rustix::fd::OwnedFd, name: &str, ids: Ids) -> io::Result<()> {
    use rustix::fs::{fstat, Gid, Uid};
    let root_dev = fstat(dir)?.st_dev;
    let walker = TreeWalk {
        uid: Some(Uid::from_raw(ids.uid)),
        gid: Some(Gid::from_raw(ids.gid)),
        seal: false,
        strict_helper: true,
        lock_dirs: rustix::process::geteuid().as_raw() == 0,
        root_dev,
        between: &|_| {},
    };
    walker.dir(dir, name, 0)
}

/// Runs [`seal_tree`] directly on an already-opened directory descriptor (`O_NOFOLLOW | O_DIRECTORY`)
/// in strict helper mode (see [`chown_dir_fd`]).
pub fn seal_dir_fd(dir: &rustix::fd::OwnedFd, name: &str, ids: Ids) -> io::Result<()> {
    use rustix::fs::{fstat, Gid, Uid};
    let root_dev = fstat(dir)?.st_dev;
    let walker = TreeWalk {
        uid: Some(Uid::from_raw(ids.uid)),
        gid: Some(Gid::from_raw(ids.gid)),
        seal: true,
        strict_helper: true,
        lock_dirs: rustix::process::geteuid().as_raw() == 0,
        root_dev,
        between: &|_| {},
    };
    walker.dir(dir, name, 0)
}

/// [`chown_tree`], calling `between(name)` after each entry has been looked at and before it is
/// opened to descend: where a racing harness would swap it (tests use it to do exactly that).
#[doc(hidden)]
pub fn chown_tree_with(
    target: &Path,
    ids: Ids,
    between: &dyn Fn(&std::ffi::CStr),
) -> io::Result<()> {
    walk_tree(target, ids, false, between)
}

/// [`chown_tree_with`] for either direction.
#[doc(hidden)]
pub fn walk_tree(
    target: &Path,
    ids: Ids,
    seal: bool,
    between: &dyn Fn(&std::ffi::CStr),
) -> io::Result<()> {
    use rustix::fs::{open, Gid, Mode, OFlags, Uid};
    let shown_target = target.to_string_lossy().into_owned();
    let top = open(
        target,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| uv_error(&io::Error::from(e), "open", &shown_target))?;
    let root_dev = rustix::fs::fstat(&top)?.st_dev;
    let walker = TreeWalk {
        uid: Some(Uid::from_raw(ids.uid)),
        gid: Some(Gid::from_raw(ids.gid)),
        seal,
        strict_helper: false,
        lock_dirs: false,
        root_dev,
        between,
    };
    let name = target
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    walker.dir(&top, &name, 0)
}

/// Removes the ACLs of an open file or directory (`system.posix_acl_default` only a directory
/// has): a default ACL gives its named users write on whatever is made in the directory, an
/// access ACL entry survives `chmod`. "No such attribute" and "not supported here" are the usual
/// answers and not errors.
fn strip_acls(fd: &rustix::fd::OwnedFd, is_dir: bool) -> io::Result<()> {
    use rustix::io::Errno;
    let access = "system.posix_acl_access";
    let default = "system.posix_acl_default";
    let names: &[&str] = if is_dir {
        &[default, access]
    } else {
        &[access]
    };
    for name in names {
        match rustix::fs::fremovexattr(fd, *name) {
            Ok(()) | Err(Errno::NODATA | Errno::NOTSUP) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// One run of [`walk_tree`], [`chown_dir_fd`], or [`seal_dir_fd`].
struct TreeWalk<'a> {
    uid: Option<rustix::fs::Uid>,
    gid: Option<rustix::fs::Gid>,
    seal: bool,
    strict_helper: bool,
    lock_dirs: bool,
    root_dev: u64,
    between: &'a dyn Fn(&std::ffi::CStr),
}

impl TreeWalk<'_> {
    /// Hand an open file or directory over; sealing also strips what must not outlive the hand-over:
    /// the ACLs first (a `chmod` of the group bits would otherwise only move the ACL's mask), then
    /// setuid, setgid, sticky and group/other write.
    fn take(&self, fd: &rustix::fd::OwnedFd, mode: u32, is_dir: bool) -> io::Result<()> {
        rustix::fs::fchown(fd, self.uid, self.gid)?;
        if self.seal {
            strip_acls(fd, is_dir)?;
            rustix::fs::fchmod(fd, rustix::fs::Mode::from_raw_mode(mode & 0o755))?;
        }
        Ok(())
    }

    /// Chown an `O_PATH | O_NOFOLLOW` descriptor directly via `AT_EMPTY_PATH` (never by path name).
    fn chown_path_fd(&self, entry_fd: &rustix::fd::OwnedFd) -> io::Result<()> {
        use rustix::fs::{chownat, AtFlags};
        match chownat(entry_fd, "", self.uid, self.gid, AtFlags::EMPTY_PATH) {
            Ok(()) => Ok(()),
            // On kernels refusing AT_EMPTY_PATH for certain O_PATH types, retry via /proc/self/fd.
            Err(rustix::io::Errno::INVAL | rustix::io::Errno::BADF | rustix::io::Errno::NOTSUP) => {
                use std::os::fd::AsRawFd;
                rustix::fs::chown(
                    format!("/proc/self/fd/{}", entry_fd.as_raw_fd()),
                    self.uid,
                    self.gid,
                )
                .map_err(Into::into)
            }
            Err(e) => Err(e.into()),
        }
    }

    fn dir(&self, fd: &rustix::fd::OwnedFd, shown: &str, depth: usize) -> io::Result<()> {
        use rustix::fs::{fchmod, fchown, fstat, openat, Dir, FileType, Gid, Mode, OFlags, Uid};
        use rustix::io::Errno;
        use std::os::fd::AsRawFd;
        if depth > MAX_CHOWN_DEPTH {
            return Err(io::Error::other(format!(
                "{shown} is nested too deeply to hand over"
            )));
        }
        let dir_st = fstat(fd)?;
        if dir_st.st_dev != self.root_dev {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{shown}: mount crossing refused"),
            ));
        }
        // In strict helper mode running as uid 0, temporarily lock the directory to 0:0 0700 while
        // traversing its entries so neither `web` nor `sandbox` can race directory mutations.
        if self.lock_dirs {
            fchown(fd, Some(Uid::from_raw(0)), Some(Gid::from_raw(0)))?;
            fchmod(fd, Mode::from_raw_mode(0o700))?;
        } else if self.seal && !self.strict_helper {
            self.take(fd, dir_st.st_mode, true)?;
        }
        let mut names = Vec::new();
        for entry in Dir::read_from(fd)? {
            let entry = entry?;
            if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
                names.push(entry.file_name().to_owned());
            }
        }
        // Node's readdirSync: libuv sorts the names.
        names.sort_by(|a, b| a.to_bytes().cmp(b.to_bytes()));
        let replaced = |where_: &str| {
            io::Error::other(format!(
                "{where_}: it was replaced while it was being checked"
            ))
        };
        for name in names {
            let where_ = if shown.is_empty() {
                name.to_string_lossy().into_owned()
            } else {
                format!("{shown}/{}", name.to_string_lossy())
            };
            // Pin the entry ONCE with O_PATH | O_NOFOLLOW | O_CLOEXEC; every subsequent check and
            // mutation uses this exact descriptor (never a by-name chownat after statat).
            let path_fd = match openat(
                fd,
                name.as_c_str(),
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(pfd) => pfd,
                Err(Errno::NOENT) if !self.strict_helper => continue,
                Err(Errno::LOOP) => return Err(replaced(&where_)),
                Err(e) => return Err(uv_error(&io::Error::from(e), "open", &where_)),
            };
            let st = fstat(&path_fd)?;
            // Hook used by race tests between pinning/inspecting the entry and opening/acting.
            (self.between)(name.as_c_str());
            if st.st_dev != self.root_dev {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{where_}: mount crossing refused"),
                ));
            }
            let ftype = FileType::from_raw_mode(st.st_mode);
            // Unconditionally guard every non-directory against hardlinks BEFORE type dispatch.
            if ftype != FileType::Directory && st.st_nlink > 1 {
                if self.strict_helper {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("{where_}: hardlinked non-directory refused"),
                    ));
                }
                continue;
            }
            match ftype {
                FileType::Directory => {
                    let flags =
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                    let child = match openat(fd, name.as_c_str(), flags, Mode::empty()) {
                        Ok(child) => child,
                        // A link, or a file, where the directory was a moment ago.
                        Err(Errno::LOOP | Errno::NOTDIR) => return Err(replaced(&where_)),
                        Err(e) => return Err(e.into()),
                    };
                    let now = fstat(&child)?;
                    if FileType::from_raw_mode(now.st_mode) != FileType::Directory
                        || now.st_dev != st.st_dev
                        || now.st_ino != st.st_ino
                        || now.st_dev != self.root_dev
                    {
                        return Err(replaced(&where_));
                    }
                    self.dir(&child, &where_, depth + 1)?;
                }
                FileType::RegularFile => {
                    // Open the exact pinned inode via /proc/self/fd (never re-resolving `name`).
                    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
                    let file = rustix::fs::open(
                        format!("/proc/self/fd/{}", path_fd.as_raw_fd()),
                        flags,
                        Mode::empty(),
                    )
                    .map_err(|e| uv_error(&io::Error::from(e), "open", &where_))?;
                    let now = fstat(&file)?;
                    if FileType::from_raw_mode(now.st_mode) != FileType::RegularFile
                        || now.st_dev != st.st_dev
                        || now.st_ino != st.st_ino
                        || now.st_dev != self.root_dev
                    {
                        return Err(replaced(&where_));
                    }
                    if now.st_nlink > 1 {
                        if self.strict_helper {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                format!("{where_}: hardlinked regular file refused"),
                            ));
                        }
                        continue;
                    }
                    self.take(&file, now.st_mode, false)?;
                }
                FileType::Symlink => {
                    // Symlinks are never followed and never chown'd by name. In strict helper mode
                    // we skip them outright; in legacy mode we chown only the pinned O_PATH fd.
                    if !self.strict_helper {
                        self.chown_path_fd(&path_fd)?;
                    }
                }
                // In strict helper mode, FIFOs, sockets, and device nodes are refused outright.
                FileType::Fifo
                | FileType::Socket
                | FileType::CharacterDevice
                | FileType::BlockDevice
                    if self.strict_helper =>
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("{where_}: special file type refused"),
                    ));
                }
                // Legacy non-helper seal mode: single-link FIFO opened via pinned /proc/self/fd.
                FileType::Fifo if self.seal => {
                    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
                    let fifo = rustix::fs::open(
                        format!("/proc/self/fd/{}", path_fd.as_raw_fd()),
                        flags,
                        Mode::empty(),
                    )
                    .map_err(|e| uv_error(&io::Error::from(e), "open", &where_))?;
                    let now = fstat(&fifo)?;
                    if FileType::from_raw_mode(now.st_mode) != FileType::Fifo
                        || now.st_dev != st.st_dev
                        || now.st_ino != st.st_ino
                        || now.st_nlink > 1
                    {
                        return Err(replaced(&where_));
                    }
                    self.take(&fifo, now.st_mode, false)?;
                }
                // Legacy non-helper seal mode: single-link socket chowned/chmodded via pinned fd.
                FileType::Socket if self.seal => {
                    self.chown_path_fd(&path_fd)?;
                    let _ = rustix::fs::chmod(
                        format!("/proc/self/fd/{}", path_fd.as_raw_fd()),
                        Mode::from_raw_mode(st.st_mode & 0o755),
                    );
                }
                _ if self.strict_helper => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("{where_}: unsupported file type refused"),
                    ));
                }
                // Legacy non-helper chown mode: chown only the pinned O_PATH fd, never by name.
                _ => {
                    self.chown_path_fd(&path_fd)?;
                }
            }
        }
        // Apply final directory ownership/mode after all entries are processed (and if locked 0:0
        // during traversal, restore original permission bits when !self.seal so chown_dir_fd does
        // not permanently leave 0755 directories as 0700 — #4325 M1).
        if self.lock_dirs || !self.seal || self.strict_helper {
            self.take(fd, dir_st.st_mode, true)?;
            if self.lock_dirs && !self.seal {
                fchmod(fd, Mode::from_raw_mode(dir_st.st_mode & 0o777))?;
            }
        }
        Ok(())
    }
}

/// A pinned file could not be removed. `link`: a link sat on the way to it.
struct PinError {
    message: String,
    link: bool,
}

impl Workspaces {
    /// The workspaces with the system clock, `git` from PATH and a recursive `lchown`.
    pub fn new(options: Options) -> Workspaces {
        Workspaces::with(
            options,
            Box::new(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0.0, |d| d.as_millis() as f64)
            }),
            Git::default(),
            Box::new(chown_tree),
        )
    }

    pub fn with(options: Options, now: Clock, git: Git, chown: Chown) -> Workspaces {
        let dir = if options.dir.starts_with('/') {
            options.dir.clone()
        } else {
            resolve(&cwd_or_root(), &options.dir)
        };
        let root = join(&dir, "code-workspaces");
        let trees = match &options.tree_root {
            Some(t) if t.starts_with('/') => t.clone(),
            Some(t) => resolve(&cwd_or_root(), t),
            None => root.clone(),
        };
        Workspaces {
            trust_file: join(&root, "trusted-repositories.gitconfig"),
            root,
            trees,
            owner: options.owner,
            // Node's `process.getuid()/getgid()`: who to hand a clone back to on release.
            noevia: options.noevia.or_else(|| {
                Some(Ids {
                    uid: rustix::process::getuid().as_raw(),
                    gid: rustix::process::getgid().as_raw(),
                })
            }),
            mode: options.mode.unwrap_or(if options.owner.is_some() {
                Mode::Clone
            } else {
                Mode::Worktree
            }),
            epoch: options.epoch,
            now,
            git,
            chown,
            seal: Box::new(seal_tree),
            cleaner: None,
            defer_handover: false,
            change_max_buffer: options
                .change_max_buffer
                .unwrap_or(pipeline::CHANGE_MAX_BUFFER),
            lock: Mutex::new(()),
        }
    }

    /// Replaces how a released or interrupted tree is taken back from the harness user (default:
    /// [`seal_tree`]; `chown` given to [`Workspaces::with`] is only the hand-over at claim).
    #[must_use]
    pub fn with_seal(mut self, seal: Seal) -> Workspaces {
        self.seal = seal;
        self
    }

    /// Replaces how a worktree or harness-home directory is removed on release or claim undo
    /// (default: [`remove_all`]). Used by unprivileged deployments that delegate cleanup to
    /// `code-worktree-helper`.
    #[must_use]
    pub fn with_cleaner(mut self, cleaner: Cleaner) -> Workspaces {
        self.cleaner = Some(cleaner);
        self
    }

    /// Defers handing a newly claimed tree and harness home to `owner` until
    /// [`Workspaces::hand_over`] is called (after the caller writes pinned config files as the
    /// unprivileged web uid). Default: `false` (reduced-root hands over inside `claim`).
    #[must_use]
    pub fn with_defer_handover(mut self, defer: bool) -> Workspaces {
        self.defer_handover = defer;
        self
    }

    /// Whether [`Workspaces::claim`] leaves newly created trees owned by the web process until
    /// [`Workspaces::hand_over`] is called.
    pub fn defers_handover(&self) -> bool {
        self.defer_handover
    }

    /// Hands `tree` and optional `home` over to the configured `owner` (no-op when `owner` is
    /// `None`). Used when [`Workspaces::defers_handover`] is true so unprivileged `web` can write
    /// pinned harness configs before delegating `chown_worktree` to `code-worktree-helper`.
    pub fn hand_over(&self, tree: &str, home: Option<&str>) -> io::Result<()> {
        let Some(owner) = self.owner else {
            return Ok(());
        };
        (self.chown)(Path::new(tree), owner)?;
        if let Some(h) = home.filter(|h| !h.is_empty()) {
            (self.chown)(Path::new(h), owner)?;
        }
        Ok(())
    }

    /// Where the tree directories live (`tree_root` when set, else `<dir>/code-workspaces`).
    pub fn trees_root(&self) -> &str {
        &self.trees
    }

    fn clean_tree(&self, target: &str) -> io::Result<()> {
        if let Some(cleaner) = &self.cleaner {
            cleaner(Path::new(target))
        } else {
            remove_all(target)
        }
    }

    /// Where the records live.
    pub fn root(&self) -> &str {
        &self.root
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn env(&self) -> RunOptions {
        RunOptions {
            env: vec![
                ("GIT_CONFIG_GLOBAL".into(), self.trust_file.clone()),
                ("GIT_CONFIG_SYSTEM".into(), "/dev/null".into()),
                // A partial clone's promisor remote is the harness's to name (git 2.44 and newer
                // honour this; `protocol.allow=never` covers the release's own calls either way).
                ("GIT_NO_LAZY_FETCH".into(), "1".into()),
            ],
            ..RunOptions::default()
        }
    }

    fn run(&self, args: &[String], cwd: Option<&str>) -> Result<String, GitError> {
        self.git.run(args, cwd.map(Path::new), &self.env())
    }

    fn check_id(task_id: &str) -> Result<(), Error> {
        if valid_task_id(task_id) {
            Ok(())
        } else {
            Err(Error::new(Some(400), "Invalid task id"))
        }
    }

    fn record_file(&self, task_id: &str) -> String {
        join(&self.root, &format!("{task_id}.json"))
    }

    /// The record, or `None` (no file, or not a JSON object).
    fn read(&self, task_id: &str) -> Result<Option<JValue>, Error> {
        Self::check_id(task_id)?;
        let Ok(text) = fs::read_to_string(self.record_file(task_id)) else {
            return Ok(None);
        };
        Ok(wtf16::parse(&text).ok().filter(JValue::is_object))
    }

    fn write(&self, record: JValue) -> Result<JValue, Error> {
        mkdirs(&self.root, 0o700).map_err(|e| os(&e))?;
        let id = record.get("taskId").as_str().unwrap_or("").to_string();
        Self::check_id(&id)?;
        let text = wtf16::stringify(&record).unwrap_or_default();
        write_private(&self.record_file(&id), text.as_bytes()).map_err(|e| os(&e))?;
        Ok(record)
    }

    /// Every record, newest claim first.
    pub fn list(&self) -> Vec<JValue> {
        let Ok(entries) = sorted_entries(&self.root) else {
            return Vec::new();
        };
        let mut out: Vec<JValue> = entries
            .iter()
            .filter_map(|(name, _)| name.strip_suffix(".json"))
            .filter(|id| valid_task_id(id))
            .filter_map(|id| self.read(id).ok().flatten())
            .collect();
        let at = |r: &JValue| match r.get("claimedAt").as_num() {
            Some(n) if !n.is_nan() => n,
            _ => f64::NEG_INFINITY,
        };
        out.sort_by(|a, b| at(b).total_cmp(&at(a)));
        out
    }

    /// The record of a task (Node's `get`), [`JValue::Null`] when there is none.
    pub fn get(&self, task_id: &str) -> Result<JValue, Error> {
        Ok(self.read(task_id)?.unwrap_or(JValue::Null))
    }

    fn trust(&self, paths: &[&str]) -> io::Result<()> {
        mkdirs(&self.root, 0o700)?;
        let current = fs::read(&self.trust_file)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let lines: Vec<String> = paths
            .iter()
            .filter(|p| !p.is_empty())
            .map(|p| format!("\tdirectory = {p}\n"))
            .filter(|l| !current.contains(l.as_str()))
            .collect();
        if lines.is_empty() {
            return Ok(());
        }
        let head = if current.is_empty() {
            "[safe]\n".to_string()
        } else {
            current
        };
        write_private(
            &self.trust_file,
            format!("{head}{}", lines.concat()).as_bytes(),
        )
    }

    /// Takes the workspace for one task (one live claim per repository and branch).
    pub fn claim(&self, claim: Claim<'_>) -> Result<JValue, Error> {
        let _held = self.guard();
        let id = claim.task_id;
        Self::check_id(id)?;
        if self.read(id)?.is_some() {
            return Err(Error::new(Some(409), "This task already has a workspace"));
        }
        let repo =
            realpath(claim.repo_path).ok_or_else(|| Error::new(Some(400), "No such repository"))?;
        self.trust(&[&repo, &join(&repo, ".git")])
            .map_err(|e| os(&e))?;
        let git_dir = self
            .run(&args(&["rev-parse", "--absolute-git-dir"]), Some(&repo))
            .map_err(|e| Error::new(Some(400), git_reason(&e)))?;
        self.trust(&[&git_dir]).map_err(|e| {
            let as_git = GitError {
                message: e.to_string(),
                stderr: String::new(),
                too_large: false,
            };
            Error::new(Some(400), git_reason(&as_git))
        })?;
        // `branch ? String(branch) : …`: an empty one is no branch.
        let name = match claim.branch.filter(|b| !b.is_empty()) {
            Some(b) => b.to_string(),
            None => format!("{BRANCH_PREFIX}{id}"),
        };
        if !branch_name_ok(&name) {
            return Err(Error::new(Some(400), "Invalid branch name"));
        }
        if let Some(held) = self.list().into_iter().find(|r| {
            r.get("status").as_str() != Some("released")
                && r.get("repo").as_str() == Some(repo.as_str())
                && r.get("branch").as_str() == Some(name.as_str())
        }) {
            return Err(Error::new(
                Some(409),
                format!(
                    "Another task already writes {name} in this repository ({})",
                    text_of(held.get("status"))
                ),
            ));
        }
        let tree = join(&self.trees, id);
        let home = join(&self.trees, &format!(".harness-home/{id}"));
        self.make_dirs(&home).map_err(|e| os(&e))?;
        // Before git 2.42 (the web image ships 2.39.5), `git worktree add -B` refuses an unborn
        // HEAD (a repository with no commits yet). Claim an unborn source in clone mode (`clone
        // --shared` + `checkout -B`), which works on git 2.39+ and keeps Node/Rust parity (#3126).
        let claim_mode = match self.mode {
            Mode::Clone => Mode::Clone,
            Mode::Worktree => {
                let unborn = self
                    .run(
                        &hostile(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]),
                        Some(&repo),
                    )
                    .is_err();
                if unborn {
                    Mode::Clone
                } else {
                    Mode::Worktree
                }
            }
        };
        match claim_mode {
            Mode::Clone => {
                self.run(&args(&["clone", "--quiet", "--shared", &repo, &tree]), None)
                    .map_err(raw)?;
                if let Err(e) = self.run(&args(&["checkout", "--quiet", "-B", &name]), Some(&tree))
                {
                    let _ = remove_all(&tree);
                    return Err(raw(e));
                }
            }
            Mode::Worktree => {
                self.run(&args(&["worktree", "add", "-B", &name, &tree]), Some(&repo))
                    .map_err(raw)?;
            }
        }
        let base_sha = self
            .run(&hostile(&["rev-parse", "HEAD"]), Some(&tree))
            .ok()
            .filter(|s| !s.is_empty());
        let base_branch = self
            .run(
                &hostile(&["symbolic-ref", "--quiet", "--short", "HEAD"]),
                Some(&repo),
            )
            .ok()
            .filter(|s| !s.is_empty());
        let pins = self.prepare_tree(claim_mode, &repo, &tree, &home, claim.pinned)?;
        let path = realpath(&tree).ok_or_else(|| {
            Error::new(
                None,
                format!("ENOENT: no such file or directory, realpath '{tree}'"),
            )
        })?;
        let strings = |list: &[String]| JValue::Arr(list.iter().map(|x| s(x)).collect());
        let mut record = vec![
            ("taskId", s(id)),
            ("repo", s(&repo)),
            ("branch", s(&name)),
            ("path", s(&path)),
            ("home", s(&home)),
            ("status", s("held")),
            ("mode", s(claim_mode.name())),
            ("baseSha", opt_str(base_sha)),
        ];
        if let Some(b) = base_branch.filter(|b| branch_name_ok(b)) {
            record.push(("baseBranch", JValue::Str(b)));
        }
        record.extend([
            ("owner", ids_value(self.owner)),
            ("noevia", ids_value(self.noevia)),
            ("capabilities", strings(claim.capabilities)),
            ("domains", strings(claim.domains)),
            ("pinned", strings(&pins)),
            ("epoch", s(&self.epoch)),
            ("claimedAt", JValue::Num((self.now)())),
        ]);
        self.write(JValue::obj(record))
    }

    fn make_dirs(&self, home: &str) -> io::Result<()> {
        mkdirs(&self.root, 0o700)?;
        if self.trees != self.root {
            mkdirs(&self.trees, 0o755)?;
        }
        // The shared parent must be traversable by the harness user; only the task's own
        // directory in it is private. An existing one left too strict is corrected.
        let parent = dirname(home);
        mkdirs(&parent, 0o755)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&parent, fs::Permissions::from_mode(0o755));
        }
        mkdirs(home, 0o700)
    }

    /// Takes a half-made workspace away again.
    fn undo(&self, mode: Mode, repo: &str, tree: &str, home: &str) {
        match mode {
            Mode::Clone => {
                let _ = self.clean_tree(tree);
            }
            Mode::Worktree => {
                if self
                    .run(
                        &hostile(&["worktree", "remove", "--force", tree]),
                        Some(repo),
                    )
                    .is_err()
                {
                    let _ = self.clean_tree(tree);
                }
                let _ = self.run(&hostile(&["worktree", "prune"]), Some(repo));
            }
        }
        let _ = self.clean_tree(home);
    }

    /// What a new tree needs before a harness may have it: the pinned paths refused when the
    /// repository tracks one, the harness's leavings excluded from git, the hand-over.
    fn prepare_tree(
        &self,
        mode: Mode,
        repo: &str,
        tree: &str,
        home: &str,
        pinned: &[JValue],
    ) -> Result<Vec<String>, Error> {
        let pins = pinned_paths(pinned);
        if !pins.is_empty() {
            let mut list = hostile(&["ls-files", "-z", "--"]);
            list.extend(pins.iter().cloned());
            let tracked = match self.run(&list, Some(tree)) {
                Ok(t) => t,
                Err(e) => {
                    self.undo(mode, repo, tree, home);
                    return Err(Error::new(Some(400), git_reason(&e)));
                }
            };
            let names: Vec<&str> = tracked.split('\0').filter(|n| !n.is_empty()).collect();
            if !names.is_empty() {
                self.undo(mode, repo, tree, home);
                let shown: Vec<&str> = names.iter().take(3).copied().collect();
                return Err(Error::new(
                    Some(409),
                    format!(
                        "This repository tracks {}, which noevia writes the harness configuration (and its key) into. Remove it from the repository to run this harness.",
                        shown.join(", ")
                    ),
                ));
            }
        }
        if let Err(why) = self.exclude(tree, &pins) {
            self.undo(mode, repo, tree, home);
            return Err(Error::new(
                Some(500),
                format!(
                    "Could not keep the harness configuration out of git: {}",
                    first_line(&why)
                ),
            ));
        }
        if !self.defer_handover {
            if let Some(owner) = self.owner {
                let handed = (self.chown)(Path::new(tree), owner)
                    .and_then(|()| (self.chown)(Path::new(home), owner));
                if let Err(e) = handed {
                    self.undo(mode, repo, tree, home);
                    return Err(Error::new(
                        Some(500),
                        format!("Could not hand the workspace to the harness user: {e}"),
                    ));
                }
            }
        }
        Ok(pins)
    }

    /// Adds the harness's leavings and the pins to the exclude file git uses for `tree`.
    fn exclude(&self, tree: &str, pins: &[String]) -> Result<(), String> {
        let where_ = self
            .run(
                &hostile(&["rev-parse", "--git-path", "info/exclude"]),
                Some(tree),
            )
            .map_err(|e| e.message)?;
        if where_.is_empty() {
            return Err("git did not say where its exclude file is".into());
        }
        let file = resolve(tree, &where_);
        let lines: Vec<String> = HARNESS_LEAVINGS
            .iter()
            .map(|l| (*l).to_string())
            .chain(pins.iter().map(|p| format!("/{p}")))
            .collect();
        let current = fs::read(&file)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let have: Vec<&str> = current.split('\n').collect();
        let missing: Vec<&str> = lines
            .iter()
            .map(String::as_str)
            .filter(|l| !have.contains(l))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        mkdirs(&dirname(&file), 0o777).map_err(|e| e.to_string())?;
        use std::io::Write;
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&file)
            .and_then(|mut f| {
                f.write_all(
                    format!(
                        "\n# noevia: harness state, not the task's work\n{}\n",
                        missing.join("\n")
                    )
                    .as_bytes(),
                )
            })
            .map_err(|e| e.to_string())
    }

    /// Deletes the pinned config files from a tree, never following a link on the way down: each
    /// directory is opened relative to its parent with `O_NOFOLLOW`, and the file is unlinked
    /// relative to its own directory, so a link swapped in after a check leads nowhere (Node
    /// checked by path and then unlinked by path).
    fn drop_pinned(&self, record: &JValue) -> Result<(), PinError> {
        use rustix::fs::{open, openat, statat, unlinkat, AtFlags, FileType, Mode, OFlags};
        use rustix::io::Errno;
        let base = resolve("/", record.get("path").as_str().unwrap_or(""));
        let kind = |st: &rustix::fs::Stat| FileType::from_raw_mode(st.st_mode);
        let link = |dir: &str| PinError {
            message: format!("{} is a symbolic link", relative(&base, dir)),
            link: true,
        };
        let dflags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        'pins: for rel in pins_of(record) {
            let target = join(&base, &rel);
            if !target.starts_with(&format!("{base}/")) {
                continue;
            }
            let rel_path = relative(&base, &target);
            let parts: Vec<&str> = rel_path.split('/').collect();
            let Some((last, dirs)) = parts.split_last() else {
                continue;
            };
            // The tree itself is the record's own realpath, opened as Node joined onto it.
            let Ok(mut fd) = open(base.as_str(), dflags, Mode::empty()) else {
                continue;
            };
            let mut dir = base.clone();
            for part in dirs {
                dir = join(&dir, part);
                let Ok(st) = statat(&fd, *part, AtFlags::SYMLINK_NOFOLLOW) else {
                    continue 'pins;
                };
                match kind(&st) {
                    FileType::Symlink => return Err(link(&dir)),
                    // A file where a directory should be: nothing can sit under it.
                    FileType::Directory => {}
                    _ => continue 'pins,
                }
                fd = match openat(&fd, *part, dflags | OFlags::NOFOLLOW, Mode::empty()) {
                    Ok(next) => next,
                    // Swapped for a link (or a file) since the check.
                    Err(Errno::LOOP | Errno::NOTDIR) => return Err(link(&dir)),
                    Err(_) => continue 'pins,
                };
            }
            let Ok(st) = statat(&fd, *last, AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            if kind(&st) == FileType::Directory {
                return Err(PinError {
                    message: format!("{rel} is a directory"),
                    link: false,
                });
            }
            unlinkat(&fd, *last, AtFlags::empty()).map_err(|e| PinError {
                message: io::Error::from(e).to_string(),
                link: false,
            })?;
        }
        Ok(())
    }

    /// The live head of a held tree noevia controls; `None` for an owner-held tree (never read
    /// live: its `.git` is the harness's), a tree with no commits, or no held claim.
    pub fn head_sha(&self, task_id: &str) -> Result<Option<String>, Error> {
        let _held = self.guard();
        let Some(record) = self.read(task_id)? else {
            return Ok(None);
        };
        if record.get("status").as_str() != Some("held") || record.get("owner").truthy() {
            return Ok(None);
        }
        let path = record.get("path").as_str().unwrap_or("").to_string();
        Ok(self
            .run(&hostile(&["rev-parse", "HEAD"]), Some(&path))
            .ok()
            .filter(|s| !s.is_empty()))
    }

    /// Whether `candidate` is inside the task's tree, judged with realpath (a path about to be
    /// created by its nearest existing ancestor). `None` when the task holds no workspace.
    pub fn contains(&self, task_id: &str, candidate: &str) -> Result<Option<bool>, Error> {
        let _held = self.guard();
        let Some(record) = self.read(task_id)? else {
            return Ok(None);
        };
        if record.get("status").as_str() != Some("held") {
            return Ok(None);
        }
        if candidate.is_empty() {
            return Ok(Some(false));
        }
        let root_path = record.get("path").as_str().unwrap_or("");
        let base = resolve("/", root_path);
        let target = resolve(&base, candidate);
        let paths::Real::Named(resolved_root) = paths::realpath_named(root_path) else {
            return Ok(Some(false));
        };
        // A link whose target is missing would be judged by its parent, not where a write lands.
        if fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink())
            && fs::metadata(&target).is_err()
        {
            return Ok(Some(false));
        }
        let mut probe = target.clone();
        let mut unresolved = 0;
        let probe = loop {
            match paths::realpath_named(&probe) {
                paths::Real::Named(real) => break real,
                // It exists but cannot be named as a string: not judged, so not inside.
                paths::Real::Unnamed => return Ok(Some(false)),
                paths::Real::Missing => {}
            }
            // Only a path that is not there yet is judged by its parent. One that exists but has
            // no realpath (a loop, a link to a directory that cannot be named) cannot be placed,
            // so it is outside (noevia-core#2529).
            let absent = match fs::symlink_metadata(&probe) {
                Ok(_) => false,
                Err(e) => matches!(e.raw_os_error(), Some(2 | 20)),
            };
            if !absent {
                return Ok(Some(false));
            }
            let parent = dirname(&probe);
            unresolved += 1;
            if parent == probe || unresolved > 64 {
                return Ok(Some(false));
            }
            probe = parent;
        };
        if relative(&probe, &target).split('/').any(|p| p == "..") {
            return Ok(Some(false));
        }
        let rel = relative(&resolved_root, &probe);
        Ok(Some(
            rel.is_empty() || (!rel.starts_with("..") && !rel.starts_with('/')),
        ))
    }

    /// The branch's tip in the SOURCE repository (never the task's tree).
    fn branch_head(&self, record: &JValue) -> JValue {
        let repo = record.get("repo").as_str().unwrap_or("").to_string();
        let branch = record.get("branch").as_str().unwrap_or("").to_string();
        opt_str(
            self.run(&hostile(&["rev-parse", "--verify", &branch]), Some(&repo))
                .ok()
                .filter(|s| !s.is_empty()),
        )
    }

    fn stuck(&self, record: &JValue, error: String) -> Result<JValue, Error> {
        let at = JValue::Num((self.now)());
        let head = self.branch_head(record);
        self.write(with(
            record,
            vec![
                ("status", s("stuck")),
                ("releasedAt", at),
                ("headSha", head),
                ("error", JValue::Str(error)),
            ],
        ))
    }

    /// Why a released clone's object store must not be fetched from, or `None`. The release's fetch
    /// runs upload-pack as noevia over the clone's `.git/objects`, which the harness wrote: whatever
    /// it can make that store name (an alternate, or a link or hard link to another repository's
    /// loose object or pack) would be packed into the source repository, where a later round reads it
    /// (sbstndalton/noevia#2540). So the whole store is checked through descriptors, never following
    /// a link ([`object_store`]), and its only alternate may be the exact line `git clone --shared`
    /// wrote: the source repository's objects directory as the claim named it. A quoted, relative or
    /// otherwise spelled line that might name the same place is refused too: only the literal line
    /// names no directory the harness could re-point.
    fn object_store_reason(&self, record: &JValue, tree: &str, repo: &str) -> Option<String> {
        // Sealed, every file and directory of the store is noevia's.
        let owner = if record.get("owner").truthy() {
            ids_of(record.get("noevia")).map(|ids| ids.uid)
        } else {
            None
        };
        let alternates = match object_store(tree, owner) {
            Ok(a) => a,
            Err(why) => return Some(why),
        };
        let text = alternates?;
        let own = self.source_objects(repo);
        for line in text.split(|b| *b == b'\n') {
            if line.is_empty() || line.starts_with(b"#") {
                continue;
            }
            if own.as_deref().map(str::as_bytes) != Some(line) {
                return Some(
                    "its .git/objects/info/alternates names objects other than the source repository\u{2019}s"
                        .into(),
                );
            }
        }
        // What git reads from here on is what was checked, whatever a held descriptor writes.
        replace_alternates(tree, &text).err().map(|_| {
            "its .git/objects/info/alternates could not be replaced with the checked copy".into()
        })
    }

    /// The alternates line `git clone --shared <repo>` writes: `<repo>/.git/objects`, or
    /// `<repo>/objects` for a bare repository, spelled as given (`None`: another layout, which no
    /// alternates line may then name).
    fn source_objects(&self, repo: &str) -> Option<String> {
        let common = self
            .run(&hostile(&["rev-parse", "--git-common-dir"]), Some(repo))
            .ok()?;
        match git::js_trim(&common) {
            ".git" => Some(format!("{repo}/.git/objects")),
            "." => Some(format!("{repo}/objects")),
            _ => None,
        }
    }

    /// Why a released clone must not be touched by git, or `None` when it looks inert.
    fn hostile_reason(&self, tree: &str) -> Option<String> {
        let git_dir = join(tree, ".git");
        let Ok(meta) = fs::symlink_metadata(&git_dir) else {
            return Some("the clone has no .git directory".into());
        };
        if !meta.is_dir() {
            return Some("the clone\u{2019}s .git is not a plain directory".into());
        }
        // Either file makes git read configuration the key check below never sees: the
        // per-worktree config, or the config of whatever common directory `commondir` names.
        for name in ["config.worktree", "commondir"] {
            if fs::symlink_metadata(join(&git_dir, name)).is_ok() {
                return Some(format!("the clone has a .git/{name}, which would make git read configuration noevia did not check"));
            }
        }
        let config = join(&git_dir, "config");
        match fs::symlink_metadata(&config) {
            Ok(m) if m.is_file() && m.len() > CONFIG_MAX as u64 => {
                return Some(format!(
                    "the clone\u{2019}s .git/config is larger than {CONFIG_MAX} bytes"
                ))
            }
            Ok(m) if m.is_file() => {}
            Ok(_) => return Some("the clone\u{2019}s .git/config is not a plain file".into()),
            Err(_) => return Some("the clone has no .git/config".into()),
        }
        let listing = match self.run(
            &hostile(&["config", "--file", &config, "--name-only", "--list"]),
            Some(tree),
        ) {
            Ok(l) => l,
            Err(e) => {
                return Some(format!(
                    "its .git/config could not be read: {}",
                    first_line(&e.message)
                ))
            }
        };
        let mut bad: Vec<String> = Vec::new();
        for key in listing.split('\n') {
            let key = git::js_trim(key).to_lowercase();
            if !key.is_empty() && hostile_key(&key) && !bad.contains(&key) {
                bad.push(key);
            }
        }
        if !bad.is_empty() {
            let shown: Vec<&str> = bad.iter().take(5).map(String::as_str).collect();
            return Some(format!(
                "its .git/config sets {}, which would make git run a command",
                shown.join(", ")
            ));
        }
        let hooks = join(&git_dir, "hooks");
        for (name, _) in sorted_entries(&hooks).unwrap_or_default() {
            if name.ends_with(".sample") {
                continue;
            }
            if let Ok(m) = fs::metadata(join(&hooks, &name)) {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if m.is_file() && m.permissions().mode() & 0o111 != 0 {
                        return Some(format!(".git/hooks/{name} is an executable hook"));
                    }
                }
                #[cfg(not(unix))]
                let _ = m;
            }
        }
        // Names are walked as bytes: a directory whose name is not valid UTF-8 has no string
        // spelling, and skipping it would hide a `.gitattributes`. Anything the walk cannot
        // finish is refused. Everything is reached through descriptors opened with `O_NOFOLLOW`.
        let flags = rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::DIRECTORY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC;
        let top = match rustix::fs::open(tree, flags, rustix::fs::Mode::empty()) {
            Ok(top) => top,
            Err(e) => {
                return Some(format!(
                    "the tree could not be read ({})",
                    errno_code(&io::Error::from(e)).unwrap_or("error")
                ))
            }
        };
        let mut attr_files = vec![b".git/info/attributes".to_vec()];
        if let Err(why) = walk_attributes(&top, "", b"", 0, &mut attr_files, &mut (0, 0)) {
            return Some(why);
        }
        // Attributes only name drivers, and every driver lives in configuration refused above
        // (and the global attributes file is /dev/null), so this is a second line, not the only one.
        let mut budget = ATTRIBUTES_TOTAL_MAX;
        for rel in attr_files {
            match read_attributes(&top, &rel, &mut budget) {
                Ok(None) => {}
                Ok(Some(body)) => {
                    if names_filter(&String::from_utf8_lossy(&body)) {
                        return Some(format!(
                            "{} names a filter driver",
                            String::from_utf8_lossy(&rel)
                        ));
                    }
                }
                Err(why) => return Some(why),
            }
        }
        None
    }

    /// Lets the next release save work that no longer fits its branch on a new one beside it. For a task
    /// that takes up a branch with work on it, whose host reads the branch from the released record.
    pub fn may_save_beside(&self, task_id: &str) -> Result<(), Error> {
        let _held = self.guard();
        if let Some(record) = self.read(task_id)? {
            self.write(with(&record, vec![("beside", JValue::Bool(true))]))?;
        }
        Ok(())
    }

    /// Saves `branch` of the clone at `path` in the source under the first name of the task's that is
    /// free there, and says which.
    fn save_beside(&self, path: &str, repo: &str, branch: &str, task_id: &str) -> Option<String> {
        let own = format!("{BRANCH_PREFIX}{task_id}");
        let names = std::iter::once(own.clone()).chain((2..100).map(|n| format!("{own}-{n}")));
        let free = |name: &String| {
            let rev = format!("refs/heads/{name}");
            self.run(
                &hostile(&["rev-parse", "--verify", "--quiet", &rev]),
                Some(repo),
            )
            .is_err()
        };
        let name = names.into_iter().find(free)?;
        self.run(
            &hostile(&[
                "-c",
                "protocol.ext.allow=never",
                "fetch",
                "--quiet",
                path,
                &format!("{branch}:{name}"),
            ]),
            Some(repo),
        )
        .ok()
        .map(|_| name)
    }

    /// Gives the workspace back; the branch survives unless `remove_branch`. A clone's work is
    /// committed (as noevia) and fetched into the source first; anything that fails keeps the
    /// tree and marks the claim stuck. [`JValue::Null`] when the task has no record.
    pub fn release(&self, task_id: &str, remove_branch: bool) -> Result<JValue, Error> {
        let _held = self.guard();
        let Some(mut record) = self.read(task_id)? else {
            return Ok(JValue::Null);
        };
        if record.get("status").as_str() == Some("released") {
            return Ok(record);
        }
        let path = record.get("path").as_str().unwrap_or("").to_string();
        let repo = record.get("repo").as_str().unwrap_or("").to_string();
        let branch = record.get("branch").as_str().unwrap_or("").to_string();
        let mut removed = true;
        let mut error = JValue::Null;
        let clone = record.get("mode").as_str() == Some("clone");
        if clone {
            if let (true, Some(noevia)) =
                (record.get("owner").truthy(), ids_of(record.get("noevia")))
            {
                // Sealed as it is taken: owned by noevia and writable by nobody else, so a harness
                // process still running cannot change what is checked below before git reads it,
                // and the config is a fresh copy no such process holds open (noevia-core#2529).
                if let Err(e) =
                    (self.seal)(Path::new(&path), noevia).and_then(|()| freeze_config(&path))
                {
                    return self.stuck(
                        &record,
                        format!("Could not take the workspace back from the harness user: {e}"),
                    );
                }
            }
            if let Some(why) = self
                .hostile_reason(&path)
                .or_else(|| self.object_store_reason(&record, &path, &repo))
            {
                return self.stuck(&record, format!("Refused to release the workspace: {why}. It was left in place for inspection."));
            }
            if let Err(e) = self.drop_pinned(&record) {
                return self.stuck(
                    &record,
                    format!(
                        "Could not remove the harness configuration before saving: {}",
                        e.message
                    ),
                );
            }
            let saved = (|| -> Result<(), GitError> {
                if !self
                    .run(&clone_off(&["status", "--porcelain"]), Some(&path))?
                    .is_empty()
                {
                    self.run(&clone_off(&["add", "--all"]), Some(&path))?;
                    let name = format!("user.name={COMMITTER_NAME}");
                    let email = format!("user.email={COMMITTER_EMAIL}");
                    let message = format!(
                        "noevia: work in progress from task {}\n\nCommitted by noevia when the task ended, because the harness left it uncommitted.",
                        text_of(record.get("taskId"))
                    );
                    self.run(
                        &clone_off(&[
                            "-c",
                            &name,
                            "-c",
                            &email,
                            "commit",
                            "--quiet",
                            "--no-verify",
                            "-m",
                            &message,
                        ]),
                        Some(&path),
                    )?;
                }
                Ok(())
            })();
            if let Err(e) = saved {
                return self.stuck(
                    &record,
                    format!(
                        "Could not save the task\u{2019}s uncommitted changes: {}",
                        e.message
                    ),
                );
            }
            let refspec = format!("{branch}:{branch}");
            if let Err(e) = self.run(
                &hostile(&[
                    "-c",
                    "protocol.ext.allow=never",
                    "fetch",
                    "--quiet",
                    &path,
                    &refspec,
                ]),
                Some(&repo),
            ) {
                let lower = e.message.to_lowercase();
                // The branch was there before this turn, and the turn rewrote its commits (or somebody
                // added to it meanwhile). Nothing is forced: the work goes on a new branch beside it.
                let beside = (*record.get("beside") == JValue::Bool(true))
                    .then(|| self.save_beside(&path, &repo, &branch, task_id))
                    .flatten();
                if let Some(beside) = beside {
                    record = with(&record, vec![("branch", s(&beside))]);
                } else if !(lower.contains("couldn't find remote ref")
                    || lower.contains("not found in upstream"))
                {
                    return self.stuck(
                        &record,
                        format!("Could not save the task\u{2019}s branch: {}", e.message),
                    );
                }
            }
            if let Err(e) = self.clean_tree(&path) {
                removed = false;
                error = JValue::Str(e.to_string());
            }
            if record.get("home").truthy() {
                let _ = self.clean_tree(record.get("home").as_str().unwrap_or(""));
            }
        } else {
            if let Err(e) = self.drop_pinned(&record) {
                if e.link {
                    return self.stuck(&record, format!("Refused to release the workspace: {}. It was left in place for inspection.", e.message));
                }
            }
            if let Err(e) = self.run(
                &hostile(&["worktree", "remove", "--force", &path]),
                Some(&repo),
            ) {
                removed = false;
                error = JValue::Str(e.message);
            }
            let _ = self.run(&hostile(&["worktree", "prune"]), Some(&repo));
        }
        if removed && remove_branch {
            let _ = self.run(&hostile(&["branch", "-D", &branch]), Some(&repo));
        }
        let at = JValue::Num((self.now)());
        let head = self.branch_head(&record);
        self.write(with(
            &record,
            vec![
                ("status", s(if removed { "released" } else { "stuck" })),
                ("releasedAt", at),
                ("headSha", head),
                ("error", error),
            ],
        ))
    }

    /// After a restart, held claims of another epoch are interrupted: reported, never reused, the
    /// tree kept; only the pinned config (it holds the engine key) is removed.
    pub fn recover(&self) -> Result<Vec<JValue>, Error> {
        let _held = self.guard();
        let mut out = Vec::new();
        for record in self.list() {
            if record.get("status").as_str() != Some("held")
                || record.get("epoch").as_str() == Some(self.epoch.as_str())
            {
                continue;
            }
            let at = JValue::Num((self.now)());
            let mut interrupted = with(
                &record,
                vec![("status", s("interrupted")), ("interruptedAt", at)],
            );
            if let (true, Some(noevia)) = (
                interrupted.get("owner").truthy(),
                ids_of(interrupted.get("noevia")),
            ) {
                let path = interrupted.get("path").as_str().unwrap_or("").to_string();
                let _ = (self.seal)(Path::new(&path), noevia);
            }
            interrupted = match self.drop_pinned(&interrupted) {
                Ok(()) => with(&interrupted, vec![("pinnedDropped", JValue::Bool(true))]),
                Err(e) => with(
                    &interrupted,
                    vec![
                        ("pinnedDropped", JValue::Bool(false)),
                        ("pinnedDropError", JValue::Str(e.message)),
                    ],
                ),
            };
            out.push(self.write(interrupted)?);
        }
        Ok(out)
    }
}

/// Every `.gitattributes` under the open directory `dir`, at most 64 levels down, `.git` skipped at
/// the top and a nested one refused, links not followed (each directory is opened relative to its
/// parent with `O_NOFOLLOW`). `shown` is `dir` relative to the tree, for the reason; `rel` the same
/// as bytes, and what goes into `out` is the file's own path as bytes, for [`read_attributes`].
fn walk_attributes(
    dir: &rustix::fd::OwnedFd,
    shown: &str,
    rel: &[u8],
    depth: usize,
    out: &mut Vec<Vec<u8>>,
    seen: &mut (usize, usize),
) -> Result<(), String> {
    use rustix::fs::{fstat, openat, statat, AtFlags, Dir, FileType, Mode, OFlags};
    if depth > 64 {
        return Err(format!("{shown} is nested too deeply to check"));
    }
    let unread = |e: &io::Error| {
        format!(
            "{} could not be read ({})",
            if shown.is_empty() { "the tree" } else { shown },
            errno_code(e).unwrap_or("error")
        )
    };
    let mut named = Vec::new();
    for entry in Dir::read_from(dir).map_err(|e| unread(&io::Error::from(e)))? {
        let entry = entry.map_err(|e| unread(&io::Error::from(e)))?;
        if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
            seen.0 += 1;
            if seen.0 > ATTRIBUTES_WALK_ENTRIES {
                return Err(format!(
                    "the tree has more than {ATTRIBUTES_WALK_ENTRIES} entries to check for attributes"
                ));
            }
            named.push(entry.file_name().to_owned());
        }
    }
    named.sort_by(|a, b| a.to_bytes().cmp(b.to_bytes()));
    for name in named {
        let bytes = name.to_bytes();
        let label = if shown.is_empty() {
            name.to_string_lossy().into_owned()
        } else {
            format!("{shown}/{}", name.to_string_lossy())
        };
        if bytes == b".git" {
            // A repository inside the tree has a config of its own, and `git add` runs its filters.
            if depth > 0 {
                return Err(format!(
                    "{label} is a nested repository, whose own configuration git would read"
                ));
            }
            continue;
        }
        let mut path = rel.to_vec();
        if !path.is_empty() {
            path.push(b'/');
        }
        path.extend_from_slice(bytes);
        let at = |e: rustix::io::Errno| {
            format!(
                "{label} could not be read ({})",
                errno_code(&io::Error::from(e)).unwrap_or("error")
            )
        };
        let st = statat(dir, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(at)?;
        if FileType::from_raw_mode(st.st_mode) == FileType::Directory {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let child = openat(dir, name.as_c_str(), flags, Mode::empty()).map_err(at)?;
            let now = fstat(&child).map_err(at)?;
            if now.st_dev != st.st_dev || now.st_ino != st.st_ino {
                return Err(format!("{label} could not be read (replaced)"));
            }
            walk_attributes(&child, &label, &path, depth + 1, out, seen)?;
        } else if bytes == b".gitattributes" {
            seen.1 += path.len();
            if seen.1 > ATTRIBUTES_WALK_PATHS {
                return Err(format!(
                    "the tree has too many attribute files to check (their paths pass {ATTRIBUTES_WALK_PATHS} bytes)"
                ));
            }
            out.push(path);
        }
    }
    Ok(())
}

/// The body of the attribute file `rel` (a path of names below `top`), or `None` when there is
/// none. It must be a regular file: each directory on the way is opened with `O_NOFOLLOW`, the
/// file itself with `O_NOFOLLOW` and `O_NONBLOCK` (a FIFO never blocks the open), `fstat` says
/// regular and the same inode as the `lstat` before it, and it is read through a cap
/// ([`ATTRIBUTES_FILE_MAX`], and `budget` for all of a tree's together). Anything else is an `Err`
/// with the reason the release is refused.
fn read_attributes(
    top: &rustix::fd::OwnedFd,
    rel: &[u8],
    budget: &mut usize,
) -> Result<Option<Vec<u8>>, String> {
    use rustix::fs::{fstat, openat, statat, AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;
    use std::io::Read;
    let label = String::from_utf8_lossy(rel).into_owned();
    let unread = |e: Errno| {
        format!(
            "{label} could not be read ({})",
            errno_code(&io::Error::from(e)).unwrap_or("error")
        )
    };
    let not_plain = || format!("{label} is not a regular file, so noevia did not read it");
    let parts: Vec<&[u8]> = rel.split(|b| *b == b'/').collect();
    let Some((last, dirs)) = parts.split_last() else {
        return Ok(None);
    };
    let to_c = |name: &[u8]| {
        std::ffi::CString::new(name).map_err(|_| format!("{label} has a name with a NUL in it"))
    };
    let dflags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut held: Option<rustix::fd::OwnedFd> = None;
    for part in dirs {
        let name = to_c(part)?;
        let from = held.as_ref().unwrap_or(top);
        let next = match openat(from, name.as_c_str(), dflags, Mode::empty()) {
            Ok(next) => next,
            // Nothing there: git finds no attributes either.
            Err(Errno::NOENT) => return Ok(None),
            // `O_NOFOLLOW | O_DIRECTORY` answers a link with ENOTDIR as it does a file. A link on
            // the way is refused (git would follow it); a file where a directory should be is not.
            Err(Errno::LOOP) => return Err(not_plain()),
            Err(Errno::NOTDIR) => {
                return match statat(from, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::Symlink => {
                        Err(not_plain())
                    }
                    _ => Ok(None),
                }
            }
            Err(e) => return Err(unread(e)),
        };
        held = Some(next);
    }
    let from = held.as_ref().unwrap_or(top);
    let name = to_c(last)?;
    let seen = match statat(from, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(Errno::NOENT | Errno::NOTDIR) => return Ok(None),
        Err(e) => return Err(unread(e)),
    };
    // A FIFO, device, socket or link is looked at and refused, never opened for reading.
    if FileType::from_raw_mode(seen.st_mode) != FileType::RegularFile {
        return Err(not_plain());
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match openat(from, name.as_c_str(), flags, Mode::empty()) {
        Ok(file) => file,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(not_plain()),
        Err(e) => return Err(unread(e)),
    };
    let now = fstat(&file).map_err(unread)?;
    if FileType::from_raw_mode(now.st_mode) != FileType::RegularFile
        || now.st_dev != seen.st_dev
        || now.st_ino != seen.st_ino
    {
        return Err(not_plain());
    }
    let cap = ATTRIBUTES_FILE_MAX.min(*budget);
    let mut body = Vec::new();
    std::fs::File::from(file)
        .take(cap as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|e| {
            format!(
                "{label} could not be read ({})",
                errno_code(&e).unwrap_or("error")
            )
        })?;
    if body.len() > cap {
        return Err(if cap < ATTRIBUTES_FILE_MAX {
            format!("the attribute files together are larger than {ATTRIBUTES_TOTAL_MAX} bytes, so noevia did not read {label}")
        } else {
            format!("{label} is larger than {ATTRIBUTES_FILE_MAX} bytes, so noevia did not read it")
        });
    }
    *budget = budget.saturating_sub(body.len());
    Ok(Some(body))
}

/// Checks a released clone's `.git/objects` through descriptors, never following a link: every entry
/// must be a directory or a regular file with one link, owned by `owner` when the clone was sealed
/// (so nothing in it is another repository's object). Answers the text of `info/alternates`, read
/// through the descriptor that was checked, or `None` without one; `Err` is the reason the release
/// is refused. A descriptor the harness opened before the seal can still write a file's contents:
/// the alternates file is therefore replaced after its check ([`replace_alternates`]).
fn object_store(tree: &str, owner: Option<u32>) -> Result<Option<Vec<u8>>, String> {
    use rustix::fs::{openat, OFlags, CWD};
    let open_dir = |at: &rustix::fd::OwnedFd, name: &str| {
        openat(
            at,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
    };
    let not_dir = |name: &str| format!("the clone\u{2019}s {name} is not a plain directory");
    let root = openat(
        CWD,
        tree,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map_err(|_| not_dir("tree"))?;
    let git_dir = open_dir(&root, ".git").map_err(|_| not_dir(".git"))?;
    let objects = open_dir(&git_dir, "objects").map_err(|_| not_dir(".git/objects"))?;
    let mut walk = ObjectWalk {
        owner,
        entries: 0,
        alternates: None,
    };
    walk.dir(&objects, ".git/objects", 0)?;
    Ok(walk.alternates)
}

struct ObjectWalk {
    owner: Option<u32>,
    entries: usize,
    alternates: Option<Vec<u8>>,
}

impl ObjectWalk {
    fn owned(&self, st: &rustix::fs::Stat, shown: &str) -> Result<(), String> {
        match self.owner {
            Some(uid) if st.st_uid != uid => Err(format!(
                "the clone\u{2019}s {shown} was not taken back from the harness user"
            )),
            _ => Ok(()),
        }
    }

    fn dir(&mut self, fd: &rustix::fd::OwnedFd, shown: &str, depth: usize) -> Result<(), String> {
        use rustix::fs::{fstat, openat, statat, AtFlags, Dir, FileType, Mode, OFlags};
        let failed = |what: &str| format!("its {what} could not be checked");
        self.owned(&fstat(fd).map_err(|_| failed(shown))?, shown)?;
        let mut names = Vec::new();
        for entry in Dir::read_from(fd).map_err(|_| failed(shown))? {
            let entry = entry.map_err(|_| failed(shown))?;
            if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
                names.push(entry.file_name().to_owned());
            }
        }
        for name in names {
            self.entries += 1;
            if self.entries > OBJECTS_WALK_ENTRIES {
                return Err(format!(
                    "the clone\u{2019}s .git/objects holds more than {OBJECTS_WALK_ENTRIES} entries"
                ));
            }
            let here = format!("{shown}/{}", name.to_string_lossy());
            let st = statat(fd, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|_| failed(&here))?;
            let same = |now: &rustix::fs::Stat| now.st_dev == st.st_dev && now.st_ino == st.st_ino;
            match FileType::from_raw_mode(st.st_mode) {
                FileType::Directory if depth + 1 < OBJECTS_WALK_DEPTH => {
                    let flags =
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                    let child = openat(fd, name.as_c_str(), flags, Mode::empty())
                        .map_err(|_| failed(&here))?;
                    let now = fstat(&child).map_err(|_| failed(&here))?;
                    if FileType::from_raw_mode(now.st_mode) != FileType::Directory || !same(&now) {
                        return Err(failed(&here));
                    }
                    self.dir(&child, &here, depth + 1)?;
                }
                FileType::Directory => {
                    return Err(format!("the clone\u{2019}s {here} is nested too deeply"))
                }
                FileType::RegularFile if st.st_nlink == 1 => {
                    self.owned(&st, &here)?;
                    if here == ".git/objects/info/alternates" {
                        self.alternates = Some(read_alternates(fd, &name, &st, &here)?);
                    }
                }
                FileType::RegularFile => {
                    return Err(format!("the clone\u{2019}s {here} is a hard link"))
                }
                _ => {
                    return Err(format!(
                        "the clone\u{2019}s {here} is not a plain file or directory"
                    ))
                }
            }
        }
        Ok(())
    }
}

/// Replaces a checked clone's `.git/objects/info/alternates` with a fresh file holding `body`, what
/// was checked, as [`freeze_config`] does for `.git/config`: a harness process that opened the old
/// file for writing before the seal keeps only the old inode, which git no longer reads (review r2
/// of sbstndalton/noevia-rs#812). The copy is made and renamed relative to the descriptor of
/// `info`, reached without following a link; the sealed tree lets nothing else into its place.
fn replace_alternates(tree: &str, body: &[u8]) -> io::Result<()> {
    use rustix::fs::{openat, renameat, unlinkat, AtFlags, Mode, OFlags, CWD};
    use std::io::Write;
    let dflags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut dir = openat(CWD, tree, dflags, Mode::empty())?;
    for name in [".git", "objects", "info"] {
        dir = openat(&dir, name, dflags, Mode::empty())?;
    }
    let name = format!("alternates.noevia-{}", std::process::id());
    let _ = unlinkat(&dir, name.as_str(), AtFlags::empty());
    let out = openat(
        &dir,
        name.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    )?;
    fs::File::from(out).write_all(body)?;
    renameat(&dir, name.as_str(), &dir, "alternates")?;
    Ok(())
}

/// The alternates file read through the descriptor of the very inode the walk looked at.
fn read_alternates(
    dir: &rustix::fd::OwnedFd,
    name: &std::ffi::CStr,
    st: &rustix::fs::Stat,
    shown: &str,
) -> Result<Vec<u8>, String> {
    use rustix::fs::{fstat, openat, FileType, Mode, OFlags};
    use std::io::Read;
    let refused = || {
        format!("the clone\u{2019}s {shown} is not a plain file of at most {ALTERNATES_MAX} bytes")
    };
    // O_NONBLOCK: an entry swapped for a fifo must not hang the release; it fails the check below.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = openat(dir, name, flags, Mode::empty()).map_err(|_| refused())?;
    let now = fstat(&fd).map_err(|_| refused())?;
    if FileType::from_raw_mode(now.st_mode) != FileType::RegularFile
        || now.st_dev != st.st_dev
        || now.st_ino != st.st_ino
        || now.st_nlink != 1
        || now.st_uid != st.st_uid
        || u64::try_from(now.st_size)
            .ok()
            .is_none_or(|n| n > ALTERNATES_MAX)
    {
        return Err(refused());
    }
    let mut text = Vec::new();
    std::fs::File::from(fd)
        .take(ALTERNATES_MAX + 1)
        .read_to_end(&mut text)
        .map_err(|_| refused())?;
    if text.len() as u64 > ALTERNATES_MAX {
        return Err(refused());
    }
    Ok(text)
}

/// Replace the clone's `.git/config` with a copy only noevia has open (noevia-core#2529). A harness
/// process that opened the old file for writing before the tree was taken back keeps only the old
/// inode, so the configuration checked next is the one git reads. The tree is sealed by then, so
/// nothing can put another file in its place. A `.git` that is not a plain directory is not
/// written through (the check that follows refuses it); Node wrote the copy into whatever
/// directory such a link named. The config is read from the descriptor of the very file that was
/// looked at (same device and inode as the `lstat`), through a cap of [`CONFIG_MAX`]; a larger one
/// is refused (Node read it whole, and a sparse file of any size would be read into memory). The
/// copy is made and renamed relative to the descriptor of `.git`.
fn freeze_config(tree: &str) -> io::Result<()> {
    use rustix::fs::{fstat, open, openat, renameat, unlinkat, AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;
    use std::io::{Read, Write};
    use std::os::unix::fs::MetadataExt;
    let git_dir = join(tree, ".git");
    let file = join(&git_dir, "config");
    let plain = fs::symlink_metadata(&file).map_err(|e| uv_error(&e, "lstat", &file))?;
    if !plain.is_file() {
        return Err(io::Error::other(
            "the clone\u{2019}s .git/config is not a plain file",
        ));
    }
    let dflags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = match open(git_dir.as_str(), dflags, Mode::empty()) {
        Ok(dir) => dir,
        // A link or a file: no copy (the check that follows refuses it).
        Err(Errno::LOOP | Errno::NOTDIR) => return Ok(()),
        Err(e) => return Err(uv_error(&io::Error::from(e), "open", &git_dir)),
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let source = openat(&dir, "config", flags, Mode::empty())
        .map_err(|e| uv_error(&io::Error::from(e), "open", &file))?;
    let now = fstat(&source).map_err(io::Error::from)?;
    if FileType::from_raw_mode(now.st_mode) != FileType::RegularFile
        || now.st_dev != plain.dev()
        || now.st_ino != plain.ino()
    {
        return Err(io::Error::other(
            "the clone\u{2019}s .git/config is not a plain file",
        ));
    }
    let mut body = Vec::new();
    fs::File::from(source)
        .take(CONFIG_MAX as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|e| uv_error(&e, "read", &file))?;
    if body.len() > CONFIG_MAX {
        return Err(io::Error::other(format!(
            "the clone\u{2019}s .git/config is larger than {CONFIG_MAX} bytes"
        )));
    }
    let name = format!("config.noevia-{}", std::process::id());
    let copy = join(&git_dir, &name);
    let _ = unlinkat(&dir, name.as_str(), AtFlags::empty());
    let out = openat(
        &dir,
        name.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    )
    .map_err(|e| uv_error(&io::Error::from(e), "open", &copy))?;
    fs::File::from(out)
        .write_all(&body)
        .map_err(|e| uv_error(&e, "write", &copy))?;
    renameat(&dir, name.as_str(), &dir, "config")
        .map_err(|e| uv_error(&io::Error::from(e), "rename", &copy))
}
