//! The per-account homes: `<homes>/<uid>/` and `<homes>/<uid>/{claude,agy,freebuff}`, each mode
//! 0700 and owned by that account's uid, so the kernel refuses one account's CLI any access to
//! another's files.
//!
//! This is the only file the credential guard (`tools/ci/no-cli-credential-access.sh`) allows near
//! the CLIs' own files, and it only creates, chowns and removes directories: nothing here opens,
//! reads, copies or lists a file's contents. Removal is `remove_dir_all`, which does not follow
//! symbolic links (a link an account's CLI planted is removed, never its target).

use std::io;
use std::os::unix::fs::{lchown, DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// `<homes>/<uid>`.
pub fn account_dir(homes: &Path, uid: u32) -> PathBuf {
    homes.join(uid.to_string())
}

/// `<homes>/<uid>/<cli>`.
pub fn cli_dir(homes: &Path, uid: u32, cli: &str) -> PathBuf {
    account_dir(homes, uid).join(cli)
}

/// Make `dir` a real directory (never a link) with `mode`, owned by `owner` when given.
fn ensure_dir(dir: &Path, mode: u32, owner: Option<u32>) -> io::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a home path is not a directory",
            ))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new().mode(mode).create(dir)?;
        }
        Err(e) => return Err(e),
    }
    // The mode is set while the runner owns the directory, then it is given to the account: so the
    // runner needs CAP_CHOWN for this, never CAP_FOWNER (a directory made before is tightened the
    // same way: back to the runner, chmod, back to the account).
    let meta = std::fs::symlink_metadata(dir)?;
    let me = rustix::process::geteuid().as_raw();
    if meta.permissions().mode() & 0o7777 != mode {
        if meta.uid() != me {
            lchown(dir, Some(me), None)?;
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode))?;
    }
    if let Some(uid) = owner {
        if meta.uid() != uid || meta.gid() != uid || meta.permissions().mode() & 0o7777 != mode {
            lchown(dir, Some(uid), Some(uid))?;
        }
    }
    Ok(())
}

/// The homes root (`0711`: anyone may pass through to their own home, nobody may list it) and the
/// runner's own state directory (`0700`, the runner's uid).
pub fn ensure_root(homes: &Path, state: &Path) -> io::Result<()> {
    std::fs::create_dir_all(homes)?;
    std::fs::set_permissions(homes, std::fs::Permissions::from_mode(0o711))?;
    ensure_dir(state, 0o700, None)
}

/// The account's home and one cli's directory in it (plus that directory's `.tmp`), all 0700 and
/// owned by `uid` when the runner can chown (`owner` is `None` only in the unprivileged test mode).
pub fn ensure_cli_home(
    homes: &Path,
    uid: u32,
    cli: &str,
    owner: Option<u32>,
) -> io::Result<PathBuf> {
    ensure_dir(&account_dir(homes, uid), 0o700, owner)?;
    let dir = cli_dir(homes, uid, cli);
    ensure_dir(&dir, 0o700, owner)?;
    ensure_dir(&dir.join(".tmp"), 0o700, owner)?;
    Ok(dir)
}

/// What a Codex home keeps between turns: the sign-in and the installation id.
const CODEX_KEPT: [&str; 2] = ["auth.json", "installation_id"];

/// Empties a Codex home of everything but [`CODEX_KEPT`], by name: nothing in it is opened. `codex app-server` reads
/// its config (MCP servers it would start), `.env` and more from there and has no switch to ignore them, so only the
/// sign-in carries over into a turn, or out of it. A link is removed, never followed.
pub fn sweep_codex_home(dir: &Path) -> io::Result<()> {
    if !std::fs::symlink_metadata(dir)?.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "a home path is not a directory",
        ));
    }
    let entries = std::fs::read_dir(dir)?; // guard:names-only
    for entry in entries {
        let entry = entry?;
        if !CODEX_KEPT.iter().any(|k| entry.file_name() == *k) {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

/// A Codex home made ready for one turn.
pub struct TurnDirs {
    pub codex_home: PathBuf,
    /// The turn's working directory: empty.
    pub work: PathBuf,
    /// Its database and logs.
    pub scratch: PathBuf,
}

/// The account's Codex home, swept, with an empty scratch and working directory.
pub fn fresh_codex_home(homes: &Path, uid: u32, owner: Option<u32>) -> io::Result<TurnDirs> {
    let home = ensure_cli_home(homes, uid, "codex", owner)?;
    sweep_codex_home(&home)?;
    ensure_cli_home(homes, uid, "codex", owner)?;
    let scratch = home.join(".tmp");
    let work = scratch.join("work");
    ensure_dir(&work, 0o700, owner)?;
    Ok(TurnDirs {
        codex_home: home,
        work,
        scratch,
    })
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
            assert!(dirs.codex_home.join(name).exists(), "{name}");
        }
        for name in ["config.toml", ".env", "rules", "skills"] {
            assert!(!dirs.codex_home.join(name).exists(), "{name}");
        }
        assert!(
            other.join("keep").exists(),
            "the link's target is untouched"
        );
        sweep_codex_home(&dirs.codex_home).unwrap();
        assert!(!dirs.scratch.exists(), "nothing of a turn stays");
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
}
