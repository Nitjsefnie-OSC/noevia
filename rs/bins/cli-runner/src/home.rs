//! The per-account homes: `<homes>/<uid>/` and `<homes>/<uid>/{claude,agy,freebuff}`, each mode
//! 0700 and owned by that account's uid, so the kernel refuses one account's CLI any access to
//! another's files.
//!
//! This is the only file the credential guard (`tools/ci/no-cli-credential-access.sh`) allows near
//! the CLIs' own files, and it only creates, chowns and removes directories: nothing here opens,
//! reads, copies or lists a file's contents. Whole homes are removed with `remove_dir_all`, which
//! does not follow symbolic links (a link an account's CLI planted is removed, never its target).
//!
//! The runner is root, and an account's uid owns everything below `<homes>/<uid>`: it can rename a
//! directory there and put a link in its place at any moment. So nothing below the account's home
//! is reached by walking a path. Each step opens a directory without following a link and works
//! relative to that handle (T2 #4063 M2).

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, Gid, Mode, OFlags, Uid, CWD};
use rustix::io::Errno;

/// `<homes>/<uid>`.
pub fn account_dir(homes: &Path, uid: u32) -> PathBuf {
    homes.join(uid.to_string())
}

/// `<homes>/<uid>/<cli>`.
pub fn cli_dir(homes: &Path, uid: u32, cli: &str) -> PathBuf {
    account_dir(homes, uid).join(cli)
}

/// Only a directory opens with these, so a handle made here can read no file (the credential guard holds this line
/// and the one open below, exactly as written).
#[rustfmt::skip]
const DIRECTORY_ONLY: OFlags = OFlags::DIRECTORY.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// A handle on the directory `name` under `parent`, which never goes through a link at `name`.
#[rustfmt::skip]
fn open_dir(parent: BorrowedFd<'_>, name: impl rustix::path::Arg) -> io::Result<OwnedFd> {
    Ok(rustix::fs::openat(parent, name, DIRECTORY_ONLY, Mode::empty())?) // guard:directory-only
}

/// Make `name` under `parent` a real directory (never a link) with `mode`, owned by `owner` when
/// given, and return a handle on it.
fn ensure_at(
    parent: BorrowedFd<'_>,
    name: impl rustix::path::Arg + Copy,
    mode: u32,
    owner: Option<u32>,
) -> io::Result<OwnedFd> {
    match rustix::fs::mkdirat(parent, name, Mode::from_raw_mode(mode)) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(e.into()),
    }
    let dir = open_dir(parent, name).map_err(|_| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "a home path is not a directory",
        )
    })?;
    // The mode is set while the runner owns the directory, then it is given to the account: so the
    // runner needs CAP_CHOWN for this, never CAP_FOWNER (a directory made before is tightened the
    // same way: back to the runner, chmod, back to the account).
    let meta = rustix::fs::fstat(&dir)?;
    let me = rustix::process::geteuid().as_raw();
    if meta.st_mode & 0o7777 != mode {
        if meta.st_uid != me {
            rustix::fs::fchown(&dir, Some(Uid::from_raw(me)), None)?;
        }
        rustix::fs::fchmod(&dir, Mode::from_raw_mode(mode))?;
    }
    if let Some(uid) = owner {
        if meta.st_uid != uid || meta.st_gid != uid || meta.st_mode & 0o7777 != mode {
            rustix::fs::fchown(&dir, Some(Uid::from_raw(uid)), Some(Gid::from_raw(uid)))?;
        }
    }
    Ok(dir)
}

/// The homes root (`0711`: anyone may pass through to their own home, nobody may list it) and the
/// runner's own state directory (`0700`, the runner's uid).
pub fn ensure_root(homes: &Path, state: &Path) -> io::Result<()> {
    std::fs::create_dir_all(homes)?;
    std::fs::set_permissions(homes, std::fs::Permissions::from_mode(0o711))?;
    let (Some(parent), Some(name)) = (state.parent(), state.file_name()) else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    ensure_at(open_dir(CWD, parent)?.as_fd(), name, 0o700, None)?;
    Ok(())
}

/// The nearest directory at or above `path` (itself included) that holds a `.git` entry (a directory, or the file a
/// worktree or submodule leaves), or `None`. The pinned agy reads the git remote of the repository it runs in and
/// contacts that remote's host before it asks the model anything (found against the pinned 1.5.31: a workspace inside a
/// checkout whose `origin` is github.com made it CONNECT to github.com:443). Only the name `.git` is looked for in each
/// ancestor, nothing is read inside one, and nothing under `path` is opened. Any other error than "no such entry" is
/// returned, so a directory that cannot be looked at is not taken for clean.
pub fn git_ancestor(path: &Path) -> io::Result<Option<PathBuf>> {
    let start = match std::fs::canonicalize(path) {
        Ok(p) => p,
        Err(_) => std::path::absolute(path)?,
    };
    for dir in start.ancestors() {
        match std::fs::symlink_metadata(dir.join(".git")) {
            Ok(_) => return Ok(Some(dir.to_path_buf())),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// The account's home and one cli's directory in it (plus that directory's `.tmp`), all 0700 and
/// owned by `uid` when the runner can chown (`owner` is `None` only in the unprivileged test mode).
pub fn ensure_cli_home(
    homes: &Path,
    uid: u32,
    cli: &str,
    owner: Option<u32>,
) -> io::Result<PathBuf> {
    open_cli_home(homes, uid, cli, owner)?;
    Ok(cli_dir(homes, uid, cli))
}

/// [`ensure_cli_home`], returning a handle on the cli directory's `.tmp`.
fn open_cli_home(homes: &Path, uid: u32, cli: &str, owner: Option<u32>) -> io::Result<OwnedFd> {
    let root = open_dir(CWD, homes)?;
    let account = ensure_at(root.as_fd(), uid.to_string().as_str(), 0o700, owner)?;
    let dir = ensure_at(account.as_fd(), cli, 0o700, owner)?;
    ensure_at(dir.as_fd(), ".tmp", 0o700, owner)
}

/// What a Codex home keeps between turns: the sign-in and the installation id.
const CODEX_KEPT: [&str; 2] = ["auth.json", "installation_id"];

/// Empties a Codex home of everything but [`CODEX_KEPT`], by name: nothing in it is opened. `codex app-server` reads
/// its config (MCP servers it would start), `.env` and more from there and has no switch to ignore them, so only the
/// sign-in carries over into a turn, or out of it. A link is removed, never followed. `dir` is `<homes>/<uid>/codex`:
/// its parents are the runner's homes root and a name in it, neither of which an account can replace.
pub fn sweep_codex_home(dir: &Path) -> io::Result<()> {
    let home = open_dir(CWD, dir)?;
    empty(home.as_fd(), &CODEX_KEPT, 0)
}

/// Where agy keeps its sign-in (`--app-data-dir`), and what of it a turn may find there: the sign-in and the two
/// state files the pinned build writes beside it while signing in (names as listed in a signed-in home). History,
/// logs, settings, hooks, MCP servers and plugins never carry over into a turn, or out of it.
const AGY_STORE: &str = "antigravity-acp";
const AGY_STORE_KEPT: [&str; 2] = ["antigravity-oauth-token", "cache"];
const AGY_CACHE_KEPT: [&str; 2] = ["acp-auth-state.json", "onboarding.json"];

/// Empties an agy home of everything but the sign-in, by name: nothing in it is opened. A link is removed, never
/// followed; a link where a kept directory belongs fails the sweep. `dir` is `<homes>/<uid>/agy`.
pub fn sweep_agy_home(dir: &Path) -> io::Result<()> {
    let home = open_dir(CWD, dir)?;
    empty(home.as_fd(), &[AGY_STORE], 0)?;
    let Some(store) = kept_dir(home.as_fd(), AGY_STORE)? else {
        return Ok(());
    };
    empty(store.as_fd(), &AGY_STORE_KEPT, 1)?;
    if let Some(cache) = kept_dir(store.as_fd(), "cache")? {
        empty(cache.as_fd(), &AGY_CACHE_KEPT, 2)?;
    }
    Ok(())
}

/// A handle on a directory a sweep keeps, if it is there.
fn kept_dir(parent: BorrowedFd<'_>, name: &str) -> io::Result<Option<OwnedFd>> {
    match open_dir(parent, name) {
        Ok(dir) => Ok(Some(dir)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// How deep a home may nest before a sweep gives up (codex's own layout is a few levels).
const MAX_DEPTH: usize = 64;

/// Removes everything in the open directory `dir` but the names in `keep`.
fn empty(dir: BorrowedFd<'_>, keep: &[&str], depth: usize) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(io::Error::other("a home is nested too deeply"));
    }
    let entries = rustix::fs::Dir::read_from(dir)?; // guard:names-only
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let bytes = name.to_bytes();
        if bytes != b"." && bytes != b".." && !keep.iter().any(|k| k.as_bytes() == bytes) {
            remove_at(dir, name, depth)?;
        }
    }
    Ok(())
}

/// Removes the entry `name` of `dir`: a file or link itself, a directory with all in it.
fn remove_at(dir: BorrowedFd<'_>, name: &CStr, depth: usize) -> io::Result<()> {
    match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => return Ok(()),
        // It is a directory (Linux: EISDIR; the standard also allows EPERM).
        Err(Errno::ISDIR | Errno::PERM) => {}
        Err(e) => return Err(e.into()),
    }
    let sub = open_dir(dir, name)?;
    empty(sub.as_fd(), &[], depth + 1)?;
    rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

/// A Codex or agy home made ready for one turn.
pub struct TurnDirs {
    pub cli_home: PathBuf,
    /// The turn's working directory: empty.
    pub work: PathBuf,
    /// Its database and logs.
    pub scratch: PathBuf,
}

/// The account's Codex home, swept, with an empty scratch and working directory.
pub fn fresh_codex_home(homes: &Path, uid: u32, owner: Option<u32>) -> io::Result<TurnDirs> {
    let home = ensure_cli_home(homes, uid, "codex", owner)?;
    sweep_codex_home(&home)?;
    turn_dirs(homes, uid, "codex", owner, home)
}

/// The scratch and working directory of a turn, made new in a swept home.
fn turn_dirs(
    homes: &Path,
    uid: u32,
    cli: &str,
    owner: Option<u32>,
    home: PathBuf,
) -> io::Result<TurnDirs> {
    let tmp = open_cli_home(homes, uid, cli, owner)?;
    ensure_at(tmp.as_fd(), "work", 0o700, owner)?;
    let scratch = home.join(".tmp");
    Ok(TurnDirs {
        work: scratch.join("work"),
        cli_home: home,
        scratch,
    })
}

/// The account's agy home, swept, with an empty scratch and working directory.
pub fn fresh_agy_home(homes: &Path, uid: u32, owner: Option<u32>) -> io::Result<TurnDirs> {
    let home = ensure_cli_home(homes, uid, "agy", owner)?;
    sweep_agy_home(&home)?;
    turn_dirs(homes, uid, "agy", owner, home)
}

/// Delete one cli's directory of an account, without reading it. Missing is done.
pub fn remove_cli_home(homes: &Path, uid: u32, cli: &str) -> io::Result<()> {
    remove(&cli_dir(homes, uid, cli))
}

/// Delete an account's whole home (account deletion), without reading it. Missing is done.
pub fn remove_account(homes: &Path, uid: u32) -> io::Result<()> {
    remove(&account_dir(homes, uid))
}

fn remove(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(meta) if meta.file_type().is_dir() => std::fs::remove_dir_all(path),
        // A link or file where a directory should be: remove the entry itself, never its target.
        Ok(_) => std::fs::remove_file(path),
    }
}

/// The owner of an existing home directory (tests and the startup check).
pub fn owner_of(path: &Path) -> io::Result<u32> {
    Ok(std::fs::symlink_metadata(path)?.uid())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn homes_are_0700_dirs_and_removal_needs_no_read_access() {
        let t = tempfile::tempdir().unwrap();
        let homes = t.path().join("homes");
        ensure_root(&homes, &homes.join(".runner")).unwrap();
        let dir = ensure_cli_home(&homes, 20001, "claude", None).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&homes), 0o711);
        assert_eq!(mode(&account_dir(&homes, 20001)), 0o700);
        assert_eq!(mode(&dir), 0o700);
        // A file nobody may read, and a FIFO a reader would block on: removal reads neither.
        let secret = dir.join("unreadable");
        std::fs::write(&secret, b"x").unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();
        remove_cli_home(&homes, 20001, "claude").unwrap();
        assert!(!dir.exists());
        assert!(account_dir(&homes, 20001).exists());
        remove_account(&homes, 20001).unwrap();
        assert!(!account_dir(&homes, 20001).exists());
        remove_account(&homes, 20001).unwrap();
    }

    #[test]
    fn a_git_ancestor_is_found_at_or_above_the_path_and_never_below_it() {
        let t = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(t.path()).unwrap();
        let deep = base.join("a/b/c");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(git_ancestor(&deep).unwrap(), None);
        // Below the path does not count: only its ancestors and itself are asked.
        std::fs::create_dir_all(deep.join("below/.git")).unwrap();
        assert_eq!(git_ancestor(&deep).unwrap(), None);
        // A checkout's directory.
        std::fs::create_dir(base.join("a/.git")).unwrap();
        assert_eq!(git_ancestor(&deep).unwrap(), Some(base.join("a")));
        // The path itself.
        std::fs::create_dir(deep.join(".git")).unwrap();
        assert_eq!(git_ancestor(&deep).unwrap(), Some(deep.clone()));
        std::fs::remove_dir(deep.join(".git")).unwrap();
        // A worktree or submodule leaves a file, a link to a repo something too.
        std::fs::remove_dir(base.join("a/.git")).unwrap();
        std::fs::write(base.join("a/b/.git"), "gitdir: /elsewhere\n").unwrap();
        assert_eq!(git_ancestor(&deep).unwrap(), Some(base.join("a/b")));
        std::fs::remove_file(base.join("a/b/.git")).unwrap();
        std::os::unix::fs::symlink("/nonexistent", base.join("a/.git")).unwrap();
        assert_eq!(git_ancestor(&deep).unwrap(), Some(base.join("a")));
        // A path that does not exist yet is read through its existing ancestors.
        assert_eq!(
            git_ancestor(&deep.join("not/yet")).unwrap(),
            Some(base.join("a"))
        );
        std::fs::remove_file(base.join("a/.git")).unwrap();
        assert_eq!(git_ancestor(&deep.join("not/yet")).unwrap(), None);
    }

    #[test]
    fn a_codex_home_keeps_only_the_sign_in() {
        let t = tempfile::tempdir().unwrap();
        let homes = t.path().join("homes");
        ensure_root(&homes, &homes.join(".runner")).unwrap();
        let other = ensure_cli_home(&homes, 20002, "codex", None).unwrap();
        std::fs::write(other.join("keep"), b"other account").unwrap();
        let dir = ensure_cli_home(&homes, 20001, "codex", None).unwrap();
        for name in CODEX_KEPT {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::fs::write(dir.join("config.toml"), b"[mcp_servers.x]").unwrap();
        std::fs::write(dir.join(".env"), b"HTTPS_PROXY=").unwrap();
        std::fs::create_dir_all(dir.join("rules")).unwrap();
        std::fs::write(dir.join("rules/a"), b"x").unwrap();
        std::os::unix::fs::symlink(&other, dir.join("skills")).unwrap();
        let dirs = fresh_codex_home(&homes, 20001, None).unwrap();
        assert!(dirs.work.is_dir() && dirs.scratch.is_dir());
        for name in CODEX_KEPT {
            assert!(dirs.cli_home.join(name).exists(), "{name}");
        }
        for name in ["config.toml", ".env", "rules", "skills"] {
            assert!(!dirs.cli_home.join(name).exists(), "{name}");
        }
        assert!(
            other.join("keep").exists(),
            "the link's target is untouched"
        );
        sweep_codex_home(&dirs.cli_home).unwrap();
        assert!(!dirs.scratch.exists(), "nothing of a turn stays");
    }

    #[test]
    fn an_agy_home_keeps_only_the_sign_in() {
        let t = tempfile::tempdir().unwrap();
        let homes = t.path().join("homes");
        ensure_root(&homes, &homes.join(".runner")).unwrap();
        let dir = ensure_cli_home(&homes, 20001, "agy", None).unwrap();
        let store = dir.join(AGY_STORE);
        let kept = [
            "antigravity-oauth-token",
            "cache/acp-auth-state.json",
            "cache/onboarding.json",
        ];
        let dropped = [
            "config/hooks.json",
            "config/mcp_config.json",
            "antigravity-acp/log/acp-login.log",
            "antigravity-acp/conversation_summaries.db",
            "antigravity-acp/settings.json",
            "antigravity-acp/cache/other.json",
        ];
        for path in kept
            .iter()
            .map(|k| store.join(k))
            .chain(dropped.iter().map(|d| dir.join(d)))
        {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        let dirs = fresh_agy_home(&homes, 20001, None).unwrap();
        assert!(dirs.work.is_dir() && dirs.scratch.is_dir());
        for name in kept {
            assert!(store.join(name).exists(), "{name}");
        }
        for name in dropped {
            assert!(!dir.join(name).exists(), "{name}");
        }
        // A home that never signed in sweeps too.
        std::fs::remove_dir_all(&store).unwrap();
        sweep_agy_home(&dir).unwrap();
        // A link where the store belongs is not gone through.
        let other = ensure_cli_home(&homes, 20002, "agy", None).unwrap();
        std::fs::write(other.join("keep"), b"other account").unwrap();
        std::os::unix::fs::symlink(&other, &store).unwrap();
        assert!(sweep_agy_home(&dir).is_err());
        assert!(
            other.join("keep").exists(),
            "the link's target is untouched"
        );
    }

    #[test]
    fn a_link_in_place_of_a_home_is_refused_and_removed_without_following_it() {
        let t = tempfile::tempdir().unwrap();
        let homes = t.path().join("homes");
        ensure_root(&homes, &homes.join(".runner")).unwrap();
        let other = ensure_cli_home(&homes, 20002, "claude", None).unwrap();
        std::fs::write(other.join("keep"), b"other account").unwrap();
        std::fs::create_dir_all(account_dir(&homes, 20001)).unwrap();
        std::os::unix::fs::symlink(&other, cli_dir(&homes, 20001, "claude")).unwrap();
        assert!(ensure_cli_home(&homes, 20001, "claude", None).is_err());
        remove_cli_home(&homes, 20001, "claude").unwrap();
        assert!(
            other.join("keep").exists(),
            "the link's target is untouched"
        );
    }

    /// An account's Codex home and another account's, both holding files a sweep removes.
    fn two_codex_homes(homes: &Path) -> (PathBuf, PathBuf) {
        ensure_root(homes, &homes.join(".runner")).unwrap();
        let mine = ensure_cli_home(homes, 20001, "codex", None).unwrap();
        let other = ensure_cli_home(homes, 20002, "codex", None).unwrap();
        for dir in [&mine, &other] {
            std::fs::create_dir_all(dir.join("sessions/a")).unwrap();
            std::fs::write(dir.join("sessions/a/b"), b"x").unwrap();
            std::fs::write(dir.join("config.toml"), b"x").unwrap();
        }
        (mine, other)
    }

    fn untouched(dir: &Path) -> bool {
        dir.join("config.toml").exists() && dir.join("sessions/a/b").exists()
    }

    /// T2 #4063 M2: the sweep has the home open when the account swaps it for a link to another account's: it keeps
    /// working in the home it opened.
    #[test]
    fn a_home_swapped_for_a_link_during_a_sweep_leads_it_nowhere() {
        let t = tempfile::tempdir().unwrap();
        let homes = t.path().join("homes");
        let (mine, other) = two_codex_homes(&homes);
        let held = open_dir(CWD, &mine).unwrap();
        let moved = account_dir(&homes, 20001).join("moved");
        std::fs::rename(&mine, &moved).unwrap();
        std::os::unix::fs::symlink(&other, &mine).unwrap();
        empty(held.as_fd(), &CODEX_KEPT, 0).unwrap();
        assert!(untouched(&other));
        assert!(!moved.join("config.toml").exists() && !moved.join("sessions").exists());
        // Found already swapped: refused.
        assert!(sweep_codex_home(&mine).is_err());
        assert!(untouched(&other));
    }

    /// The same, raced: sweeps run while the home keeps turning into a link to another account's.
    #[test]
    fn sweeps_raced_by_link_swaps_never_reach_another_account() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let t = tempfile::tempdir().unwrap();
        let homes = t.path().join("homes");
        let (mine, other) = two_codex_homes(&homes);
        let done = AtomicBool::new(false);
        let aside = account_dir(&homes, 20001).join("aside");
        std::thread::scope(|s| {
            s.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let _ = std::fs::rename(&mine, &aside);
                    let _ = std::os::unix::fs::symlink(&other, &mine);
                    let _ = std::fs::remove_file(&mine);
                    let _ = std::fs::rename(&aside, &mine);
                }
            });
            for _ in 0..20000 {
                // A lost race is an error (the turn is refused); reaching the other home would not be.
                let _ = sweep_codex_home(&mine);
            }
            done.store(true, Ordering::Relaxed);
        });
        assert!(untouched(&other));
    }

    #[test]
    fn a_home_nested_past_any_real_layout_fails_the_sweep() {
        let t = tempfile::tempdir().unwrap();
        let homes = t.path().join("homes");
        let (mine, _) = two_codex_homes(&homes);
        let mut deep = mine.clone();
        for _ in 0..=MAX_DEPTH + 1 {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep).unwrap();
        assert!(sweep_codex_home(&mine).is_err());
        // Sign-out still removes it.
        remove_cli_home(&homes, 20001, "codex").unwrap();
        assert!(!mine.exists());
    }
}
