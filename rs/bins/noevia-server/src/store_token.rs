//! Per-start project store secret loader (sbstndalton/noevia#4174).
//!
//! The web supervisor passes the per-start store secret over a private read-only file descriptor
//! (`NOEVIA_PROJECT_STORE_TOKEN_FD`) instead of an environment variable so `/proc/<pid>/environ`
//! never contains it. Deployments or tests may alternatively pass a mode-0600 file path via
//! `NOEVIA_PROJECT_STORE_TOKEN_FILE`, or fall back to `NOEVIA_PROJECT_STORE_TOKEN` when neither
//! is set.
//!
//! When loaded from a file descriptor, the descriptor is always closed immediately after the
//! single startup read (even on error), so no child process can inherit it or inspect it via
//! `/proc/<pid>/fd`.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use zeroize::Zeroizing;

pub const STORE_TOKEN_ENV: &str = "NOEVIA_PROJECT_STORE_TOKEN";
pub const STORE_TOKEN_FD_ENV: &str = "NOEVIA_PROJECT_STORE_TOKEN_FD";
pub const STORE_TOKEN_FILE_ENV: &str = "NOEVIA_PROJECT_STORE_TOKEN_FILE";

const MAX_TOKEN_BYTES: u64 = 4096;
const TOKEN_MAX: usize = 512;

fn validate_secret(source: &str, raw: &str) -> Result<Zeroizing<String>, String> {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if !(crate::project_store::TOKEN_MIN..=TOKEN_MAX).contains(&trimmed.len())
        || !trimmed.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(format!(
            "{source} must hold one token of {} to {TOKEN_MAX} visible ASCII characters",
            crate::project_store::TOKEN_MIN
        ));
    }
    Ok(Zeroizing::new(trimmed.to_owned()))
}

pub(crate) fn read_bounded(reader: impl Read, source: &str) -> Result<Zeroizing<String>, String> {
    let mut buf = Vec::new();
    reader
        .take(MAX_TOKEN_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| format!("{source}: cannot read the store secret"))?;
    if buf.len() as u64 > MAX_TOKEN_BYTES {
        return Err(format!(
            "{source}: store secret exceeds {MAX_TOKEN_BYTES} bytes"
        ));
    }
    let text = Zeroizing::new(
        String::from_utf8(buf).map_err(|_| format!("{source}: store secret is not valid UTF-8"))?,
    );
    validate_secret(source, &text)
}

/// Reads a per-start secret once from the inherited file descriptor `raw_fd` and closes `raw_fd`
/// unconditionally so it can never be inherited by child processes or read a second time.
pub fn read_secret_from_fd_named(
    env_name: &str,
    raw_fd: &str,
) -> Result<Zeroizing<String>, String> {
    if raw_fd.is_empty() || !raw_fd.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{env_name}: must be a file descriptor number >= 3"));
    }
    let fd: i32 = raw_fd
        .parse()
        .map_err(|_| format!("{env_name}: must be a file descriptor number >= 3"))?;
    if fd < 3 {
        return Err(format!("{env_name}: must be a file descriptor number >= 3"));
    }
    // Workspace lints forbid `unsafe_code`, so `File::from_raw_fd` is unavailable; opening
    // `/proc/self/fd/{fd}` yields a safe `File` without `unsafe`, and `nix::unistd::close(fd)`
    // unconditionally closes the original inherited descriptor below.
    #[cfg(target_os = "linux")]
    let fd_path = format!("/proc/self/fd/{fd}");
    #[cfg(not(target_os = "linux"))]
    let fd_path = format!("/dev/fd/{fd}");

    let open_res = File::open(&fd_path);
    let read_res = match open_res {
        Ok(file) => read_bounded(file, env_name),
        Err(_) => Err(format!("{env_name}: cannot open inherited descriptor {fd}")),
    };
    // Always close the inherited descriptor, even if reading or validation failed, so it never
    // lingers in /proc/<pid>/fd or leaks to children.
    let _ = nix::unistd::close(fd);
    read_res
}

/// Reads the store secret once from the inherited file descriptor `raw_fd` and closes `raw_fd`
/// unconditionally so it can never be inherited by child processes or read a second time.
pub fn read_token_from_fd(raw_fd: &str) -> Result<Zeroizing<String>, String> {
    read_secret_from_fd_named(STORE_TOKEN_FD_ENV, raw_fd)
}

/// Reads the store secret from an absolute, owner-only (mode 0600 or stricter) regular file.
/// Uses O_NOFOLLOW | O_CLOEXEC and fstat on the opened descriptor to prevent symlink/TOCTOU races.
pub fn read_token_from_file(path: &str) -> Result<Zeroizing<String>, String> {
    use nix::fcntl::{open, OFlag};
    use nix::sys::stat::{fstat, Mode, SFlag};

    if path.contains('\0') || !Path::new(path).is_absolute() {
        return Err(format!("{STORE_TOKEN_FILE_ENV}: must be an absolute path"));
    }
    let fd = open(
        path,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| format!("{STORE_TOKEN_FILE_ENV}: cannot open the file (symlinks are refused)"))?;
    let stat = fstat(&fd).map_err(|_| format!("{STORE_TOKEN_FILE_ENV}: cannot stat the file"))?;
    let file_type = SFlag::from_bits_truncate(stat.st_mode) & SFlag::S_IFMT;
    if file_type != SFlag::S_IFREG || (stat.st_mode & 0o077) != 0 {
        return Err(format!(
            "{STORE_TOKEN_FILE_ENV}: must be a regular file readable by its owner only (0600)"
        ));
    }
    read_bounded(File::from(fd), STORE_TOKEN_FILE_ENV)
}

/// Resolves the per-start store secret once during startup.
/// Precedence: `NOEVIA_PROJECT_STORE_TOKEN_FD` > `NOEVIA_PROJECT_STORE_TOKEN_FILE` >
/// `NOEVIA_PROJECT_STORE_TOKEN` (legacy/unit-test fallback).
pub fn resolve_store_token(
    get: &impl Fn(&str) -> Option<String>,
) -> Result<Option<Zeroizing<String>>, String> {
    if let Some(raw_fd) = get(STORE_TOKEN_FD_ENV).filter(|v| !v.is_empty()) {
        return read_token_from_fd(&raw_fd).map(Some);
    }
    if let Some(path) = get(STORE_TOKEN_FILE_ENV).filter(|v| !v.is_empty()) {
        return read_token_from_file(&path).map(Some);
    }
    Ok(get(STORE_TOKEN_ENV)
        .filter(|v| !v.is_empty())
        .map(Zeroizing::new))
}

/// Hardens the process against core dumps and same-UID memory/procfs inspection before secrets
/// are held in memory (follow-up to sbstndalton/noevia#4174 / #4182).
///
/// - Sets `RLIMIT_CORE` soft and hard limits to `0` so crashes never write core dumps to disk.
/// - On Linux, sets `PR_SET_DUMPABLE=0`, which disables core dumps and makes
///   `/proc/<pid>/{mem,environ,fd}` owned by root so same-UID child processes cannot attach via
///   `ptrace`/`process_vm_readv` or read process memory/environment/descriptors.
pub fn harden_process_memory() -> Result<(), String> {
    #[cfg(unix)]
    {
        use rustix::process::{setrlimit, Resource, Rlimit};
        setrlimit(
            Resource::Core,
            Rlimit {
                current: Some(0),
                maximum: Some(0),
            },
        )
        .map_err(|e| format!("cannot disable core dumps (RLIMIT_CORE=0): {e}"))?;
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{set_dumpable_behavior, DumpableBehavior};
        set_dumpable_behavior(DumpableBehavior::NotDumpable)
            .map_err(|e| format!("cannot set PR_SET_DUMPABLE=0: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::IntoRawFd;
    use std::os::unix::fs::PermissionsExt;

    const VALID_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// What descriptor `fd` points at now. Once the code under test has closed a descriptor, any
    /// other test thread may be given the same number, so a test must never close or read that
    /// number again: closing a stranger's descriptor makes std abort the whole test binary
    /// ("IO Safety violation"), and every test that had not run yet goes unreported. A pipe's
    /// inode is unique, so comparing the link tells "closed" from "reused" without touching it.
    #[cfg(target_os = "linux")]
    fn points_at(fd: i32) -> Option<std::path::PathBuf> {
        std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()
    }

    #[test]
    fn reads_token_from_pipe_fd_and_closes_it() {
        let (r_fd, w_fd) = nix::unistd::pipe().unwrap();
        {
            let mut w = File::from(w_fd);
            w.write_all(VALID_TOKEN.as_bytes()).unwrap();
        }
        let raw = r_fd.into_raw_fd();
        #[cfg(target_os = "linux")]
        let pipe = points_at(raw).unwrap();
        let got = read_token_from_fd(&raw.to_string()).unwrap();
        assert_eq!(got.as_str(), VALID_TOKEN);
        // The number no longer leads to the secret's pipe, so nothing can read it a second time.
        #[cfg(target_os = "linux")]
        assert_ne!(points_at(raw), Some(pipe), "fd must already be closed");
    }

    #[test]
    fn rejects_invalid_fd_numbers_and_bad_tokens() {
        for bad in ["0", "1", "2", "-1", "abc", " 7", "999999999999999999"] {
            assert!(read_token_from_fd(bad).is_err(), "bad fd {bad:?}");
        }
        // Short token over a real pipe is rejected AND the pipe fd is still closed.
        let (r_fd, w_fd) = nix::unistd::pipe().unwrap();
        {
            let mut w = File::from(w_fd);
            w.write_all(b"too-short").unwrap();
        }
        let raw = r_fd.into_raw_fd();
        #[cfg(target_os = "linux")]
        let pipe = points_at(raw).unwrap();
        assert!(read_token_from_fd(&raw.to_string()).is_err());
        #[cfg(target_os = "linux")]
        assert_ne!(points_at(raw), Some(pipe), "fd must already be closed");
    }

    #[test]
    fn reads_mode_0600_file_and_refuses_loose_perms_or_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let secret_file = dir.path().join("store.token");
        std::fs::write(&secret_file, format!("{VALID_TOKEN}\n")).unwrap();
        std::fs::set_permissions(&secret_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let got = read_token_from_file(secret_file.to_str().unwrap()).unwrap();
        assert_eq!(got.as_str(), VALID_TOKEN);

        for mode in [0o644, 0o640, 0o604, 0o660] {
            std::fs::set_permissions(&secret_file, std::fs::Permissions::from_mode(mode)).unwrap();
            let err = read_token_from_file(secret_file.to_str().unwrap()).unwrap_err();
            assert!(err.contains("0600"), "mode {mode:o}: {err}");
        }
        std::fs::set_permissions(&secret_file, std::fs::Permissions::from_mode(0o600)).unwrap();

        let link = dir.path().join("store.link");
        std::os::unix::fs::symlink(&secret_file, &link).unwrap();
        assert!(read_token_from_file(link.to_str().unwrap()).is_err());

        assert!(read_token_from_file("relative/path").is_err());
    }
}
