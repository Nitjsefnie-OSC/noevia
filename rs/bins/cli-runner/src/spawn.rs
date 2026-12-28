//! Starting an official CLI as an account (plan §D "Runner").
//!
//! - The environment is cleared and rebuilt from a fixed list ([`child_env`]); `ANTHROPIC_*`,
//!   Google keys and anything else the runner was started with never reach a CLI.
//! - Privileged (the container): the child gets the account's uid and gid (std clears the
//!   supplementary groups when root drops to another uid), then runs through the runner's own
//!   `__exec` wrapper, which makes it a session and process-group leader (the PTY becomes its
//!   controlling terminal), sets `PR_SET_NO_NEW_PRIVS` and the rlimits, and only then executes the
//!   unmodified official binary. All of it in safe Rust: std's `CommandExt::{uid,gid,exec}` and
//!   rustix's syscall wrappers.
//! - Unprivileged test mode (no root, `CLI_RUNNER_UNPRIVILEGED_TEST=1`): same, without the uid.

use crate::config::Config;
use cli_runner_proto::Cli;
use rustix::fd::OwnedFd;
use std::collections::HashSet;
use std::ffi::OsString;
use std::future::Future;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub const EXEC_ARG: &str = "__exec";

/// The environment a CLI runs with: nothing inherited.
pub fn child_env(cfg: &Config, cli: Cli, home: &Path, tty: bool) -> Vec<(String, String)> {
    let home_s = home.display().to_string();
    let mut env = vec![
        ("PATH".to_owned(), cfg.child_path()),
        ("LANG".to_owned(), "C.UTF-8".to_owned()),
        ("HOME".to_owned(), home_s.clone()),
        ("TMPDIR".to_owned(), home.join(".tmp").display().to_string()),
    ];
    if tty {
        env.push(("TERM".to_owned(), "xterm-256color".to_owned()));
    }
    // Slice 1b: with the cli-egress proxy, each CLI goes out under its own grant (egress.rs), and a CLI without one
    // gets no proxy (the runner's network has no other way out).
    let proxy = match &cfg.egress_proxy {
        Some(base) => cfg
            .egress_tokens
            .get(&cli)
            .map(|token| crate::egress::proxy_url(base, token)),
        None => cfg.https_proxy.clone(),
    };
    if let Some(proxy) = proxy {
        for k in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            env.push((k.to_owned(), proxy.clone()));
        }
        env.push(("NO_PROXY".to_owned(), "localhost,127.0.0.1".to_owned()));
    }
    match cli {
        Cli::Claude => {
            for (k, v) in [
                ("CLAUDE_CONFIG_DIR", home_s.as_str()),
                ("DISABLE_AUTOUPDATER", "1"),
                ("DISABLE_TELEMETRY", "1"),
                ("DISABLE_ERROR_REPORTING", "1"),
                ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
                ("CLAUDE_CODE_ENTRYPOINT", "noevia"),
                ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
            ] {
                env.push((k.to_owned(), v.to_owned()));
            }
        }
        Cli::Agy => {
            for (k, v) in [
                ("GEMINI_HOME", home_s.as_str()),
                ("AGY_ACP_FORCE_FILE_STORAGE", "1"),
                ("AGY_CLI_DISABLE_AUTO_UPDATE", "true"),
                // agy keeps a separate sign-in per profile only when it believes it runs over SSH.
                ("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0"),
                ("PYTHONUNBUFFERED", "1"),
            ] {
                env.push((k.to_owned(), v.to_owned()));
            }
        }
        Cli::Freebuff => {}
        // Its config, its sign-in (a file store: see lib.rs CODEX_FLAGS) and its logs all live here.
        Cli::Codex => env.push(("CODEX_HOME".to_owned(), home_s.clone())),
    }
    env
}

/// The command that runs `cli` with `args` as `uid`, in `home`. `tty`: the child takes its stdin
/// as its controlling terminal.
pub fn command(
    cfg: &Config,
    cli: Cli,
    uid: u32,
    home: &Path,
    args: &[OsString],
    tty: bool,
) -> Command {
    let program = cfg.bin(cli);
    let mut limits = cfg.limits(cli);
    if !cfg.privileged {
        limits.nproc = 0;
    }
    let mut cmd = match &cfg.exec_helper {
        Some(helper) => {
            let mut c = Command::new(helper);
            c.arg(EXEC_ARG)
                .arg(limits.address_space.to_string())
                .arg(limits.nofile.to_string())
                .arg(limits.nproc.to_string())
                .arg(if tty { "1" } else { "0" })
                .arg("--")
                .arg(program)
                .args(args);
            c
        }
        None => {
            let mut c = Command::new(program);
            c.args(args).process_group(0);
            c
        }
    };
    cmd.env_clear()
        .envs(child_env(cfg, cli, home, tty))
        .current_dir(home);
    if cfg.privileged {
        cmd.uid(uid).gid(uid);
    }
    cmd
}

/// Descriptors above stderr that this process would hand to anything it executes: those without
/// close-on-exec, read from `/proc/self/fdinfo`. Rust opens everything close-on-exec, so any such
/// descriptor was inherited from whatever started the runner (a build-slot lock, a socket). Nothing
/// the runner starts may get one: it would reach every account's CLI and keep whatever it holds
/// alive for as long as that CLI runs. Closing a raw descriptor needs `unsafe` (forbidden here), so
/// the runner refuses to start with one, and the wrapper refuses to exec with one.
pub fn inheritable_fds() -> std::io::Result<Vec<u32>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc/self/fdinfo")? {
        let e = e?;
        let Some(fd) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if fd < 3 {
            continue;
        }
        // Gone meanwhile (the directory listing's own descriptor): nothing to inherit.
        let Ok(info) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        if survives_exec(&info) {
            out.push(fd);
        }
    }
    Ok(out)
}

/// Whether an fdinfo record describes a descriptor without close-on-exec (`O_CLOEXEC`, 0o2000000,
/// in the octal `flags:` line). Unreadable flags count as surviving: refuse rather than guess.
pub fn survives_exec(fdinfo: &str) -> bool {
    const O_CLOEXEC: u32 = 0o2_000_000;
    fdinfo
        .lines()
        .find_map(|l| l.strip_prefix("flags:"))
        .and_then(|v| u32::from_str_radix(v.trim(), 8).ok())
        .is_none_or(|f| f & O_CLOEXEC == 0)
}

/// The `__exec` wrapper, run as the account: session, controlling terminal, no new privileges,
/// rlimits, then the official binary in place of this process. Returns only on failure.
pub fn exec_child(args: &[OsString]) -> i32 {
    let text: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let (Some(as_bytes), Some(nofile), Some(nproc), Some(tty), Some(sep)) = (
        text.first().and_then(|s| s.parse::<u64>().ok()),
        text.get(1).and_then(|s| s.parse::<u64>().ok()),
        text.get(2).and_then(|s| s.parse::<u64>().ok()),
        text.get(3),
        text.get(4),
    ) else {
        eprintln!("cli-runner: bad exec arguments");
        return 2;
    };
    if sep != "--" {
        eprintln!("cli-runner: bad exec arguments");
        return 2;
    }
    let Some(program) = args.get(5) else {
        eprintln!("cli-runner: bad exec arguments");
        return 2;
    };
    let rest = args.get(6..).unwrap_or_default();
    if rustix::process::setsid().is_err() {
        eprintln!("cli-runner: setsid failed");
        return 126;
    }
    if tty == "1" && rustix::process::ioctl_tiocsctty(std::io::stdin()).is_err() {
        eprintln!("cli-runner: no controlling terminal");
        return 126;
    }
    if rustix::thread::set_no_new_privs(true).is_err() {
        eprintln!("cli-runner: no_new_privs failed");
        return 126;
    }
    use rustix::process::{setrlimit, Resource, Rlimit};
    // nproc 0: not set (the unprivileged test mode, where every account shares the test's uid and
    // a per-uid process cap would count the test's own processes).
    for (res, v) in [
        (Resource::As, as_bytes),
        (Resource::Nofile, nofile),
        (Resource::Nproc, nproc),
    ] {
        if v == 0 {
            continue;
        }
        if setrlimit(
            res,
            Rlimit {
                current: Some(v),
                maximum: Some(v),
            },
        )
        .is_err()
        {
            eprintln!("cli-runner: setrlimit failed");
            return 126;
        }
    }
    match inheritable_fds() {
        Ok(fds) if fds.is_empty() => {}
        _ => {
            eprintln!("cli-runner: an inherited descriptor would reach the CLI");
            return 126;
        }
    }
    let err = Command::new(program).args(rest).exec();
    eprintln!("cli-runner: the CLI could not start ({})", err.kind());
    127
}

/// A new PTY: (master, slave), the slave sized `cols`×`rows`.
pub fn open_pty(cols: u16, rows: u16) -> std::io::Result<(OwnedFd, OwnedFd)> {
    use rustix::fs::{Mode, OFlags};
    use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let slave = rustix::fs::open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    resize(&master, cols, rows)?;
    Ok((master, slave))
}

pub fn resize(master: &OwnedFd, cols: u16, rows: u16) -> std::io::Result<()> {
    rustix::termios::tcsetwinsize(
        master,
        rustix::termios::Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )?;
    Ok(())
}

/// The child's stdio on the PTY slave.
pub fn on_pty(cmd: &mut Command, slave: OwnedFd) -> std::io::Result<()> {
    let out = slave.try_clone()?;
    let err = slave.try_clone()?;
    cmd.stdin(Stdio::from(slave))
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    Ok(())
}

/// The CLIs of turns and short runs that run now, each the leader of its process group, so that none outlives the runner.
#[derive(Default)]
pub struct Running(Mutex<Groups>);

#[derive(Default)]
struct Groups {
    pids: HashSet<u32>,
    ended: bool,
}

/// One of [`Running`], until dropped.
pub struct Entry<'a>(&'a Running, Option<u32>);

impl Running {
    /// Starts `command`, unless the runner is ending. Under the lock, so [`Running::end`] misses none.
    pub fn spawn(&self, command: Command) -> std::io::Result<(tokio::process::Child, Entry<'_>)> {
        let mut groups = self.groups();
        if groups.ended {
            return Err(std::io::Error::other("the runner is ending"));
        }
        let child = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .spawn()?;
        groups.pids.extend(child.id());
        let entry = Entry(self, child.id());
        Ok((child, entry))
    }

    /// Kills them all; from here on none starts.
    pub fn end(&self) {
        let mut groups = self.groups();
        groups.ended = true;
        for pid in groups.pids.drain() {
            kill_group(pid);
        }
    }

    fn groups(&self) -> MutexGuard<'_, Groups> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Entry<'_> {
    /// Waits for the CLI to end. It is reaped and struck off under one lock, so [`Running::end`] never signals a number
    /// that may be another process's by then.
    pub async fn reap(&mut self, child: &mut tokio::process::Child) -> std::io::Result<ExitStatus> {
        let mut waiting = std::pin::pin!(child.wait());
        let ended = std::future::poll_fn(|cx| {
            let mut groups = self.0.groups();
            let ended = waiting.as_mut().poll(cx);
            if ended.is_ready() {
                if let Some(pid) = self.1.take() {
                    groups.pids.remove(&pid);
                }
            }
            ended
        });
        ended.await
    }
}

impl Drop for Entry<'_> {
    fn drop(&mut self) {
        if let Some(pid) = self.1 {
            self.0.groups().pids.remove(&pid);
        }
    }
}

/// SIGKILL to a running (not yet reaped) child's process group (it leads one: setsid in the
/// wrapper, or `process_group(0)`), and to the child itself in case it has not got that far.
pub fn kill_group(pid: u32) {
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return;
    };
    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
}

/// After the child was reaped: SIGKILL to what is left of its process group only (a group id is
/// not given to a new process while the group has members; the bare pid may be).
pub fn kill_leftovers(pid: u32) {
    if let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
}

/// A test child's state in the system's own list (`Z`: ended, not reaped); `None` once it is reaped.
#[cfg(test)]
pub(crate) fn state(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit(')').next()?.trim_start().chars().next()
}

/// While `pid`'s lock is held by the caller, it ends and is not reaped.
#[cfg(test)]
pub(crate) fn stays_unreaped(pid: u32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while state(pid).is_some_and(|s| s != 'Z') && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(state(pid), Some('Z'), "reaped without the lock");
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod running_tests {
    use super::*;

    /// Between its reaping and the end of its turn, a CLI's number is no longer among those the runner would kill.
    #[test]
    fn a_reaped_number_is_never_among_the_running() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in = rt.enter();
        let running = Running::default();
        // It runs until `running_on` is closed.
        let (input, running_on) = std::io::pipe().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "read x; exit 3"]).process_group(0);
        command.stdin(input);
        let (mut child, mut entry) = running.spawn(command).unwrap();
        let pid = child.id().unwrap();
        std::thread::scope(|s| {
            let reaping = s.spawn(|| rt.block_on(entry.reap(&mut child)));
            // Time for it to look once, find the CLI running, and wait: only then its next look is the one that reaps.
            std::thread::sleep(std::time::Duration::from_millis(200));
            // As if the runner were ending just now.
            let ending = running.groups();
            assert!(ending.pids.contains(&pid));
            drop(running_on);
            stays_unreaped(pid);
            drop(ending);
            assert_eq!(reaping.join().unwrap().unwrap().code(), Some(3));
        });
        // The turn still holds its entry here.
        assert_eq!(state(pid), None);
        assert!(running.groups().pids.is_empty(), "a reaped number is kept");
        drop(entry);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod fd_tests {
    use super::*;

    #[test]
    fn only_a_descriptor_without_close_on_exec_survives_exec() {
        assert!(!survives_exec("pos:\t0\nflags:\t02000002\nmnt_id:\t15\n"));
        assert!(!survives_exec("flags:\t02104002\n"));
        assert!(survives_exec("pos:\t0\nflags:\t0100002\nmnt_id:\t15\n"));
        assert!(survives_exec("flags:\t00\n"));
        assert!(survives_exec("pos:\t0\n"), "no flags line: refuse");
        assert!(survives_exec("flags:\tzz\n"), "unreadable flags: refuse");
    }

    #[test]
    fn this_test_process_lists_its_descriptors() {
        // cargo may hand the test binary a descriptor without close-on-exec; the listing must
        // work and never name stdin, stdout or stderr.
        assert!(inheritable_fds().unwrap().iter().all(|&fd| fd > 2));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod egress_env_tests {
    use super::*;
    use std::path::PathBuf;

    fn proxy_of(env: &[(String, String)]) -> Option<String> {
        let v: Vec<&String> = env
            .iter()
            .filter(|(k, _)| {
                matches!(
                    k.as_str(),
                    "HTTPS_PROXY" | "https_proxy" | "HTTP_PROXY" | "http_proxy"
                )
            })
            .map(|(_, v)| v)
            .collect();
        if v.is_empty() {
            return None;
        }
        assert_eq!(v.len(), 4);
        assert!(v.iter().all(|x| *x == v[0]));
        Some(v[0].clone())
    }

    #[test]
    fn each_cli_goes_out_with_its_own_grant_and_freebuff_not_at_all() {
        let mut cfg = Config::defaults(
            PathBuf::from("/h"),
            PathBuf::from("/r"),
            PathBuf::from("/b"),
        );
        cfg.egress_proxy = Some("http://cli-egress:8041".into());
        cfg.egress_tokens.insert(Cli::Claude, "c".repeat(64));
        cfg.egress_tokens.insert(Cli::Agy, "a".repeat(64));
        let home = Path::new("/h/20001/x");
        assert_eq!(
            proxy_of(&child_env(&cfg, Cli::Claude, home, true)).unwrap(),
            format!("http://cli:{}@cli-egress:8041", "c".repeat(64))
        );
        assert_eq!(
            proxy_of(&child_env(&cfg, Cli::Agy, home, true)).unwrap(),
            format!("http://cli:{}@cli-egress:8041", "a".repeat(64))
        );
        assert_eq!(proxy_of(&child_env(&cfg, Cli::Freebuff, home, true)), None);
        // codex has hosts but no token here: no proxy, never an unauthenticated one.
        assert_eq!(proxy_of(&child_env(&cfg, Cli::Codex, home, true)), None);
        cfg.egress_tokens.insert(Cli::Codex, "d".repeat(64));
        let env = child_env(&cfg, Cli::Codex, home, true);
        assert_eq!(
            proxy_of(&env).unwrap(),
            format!("http://cli:{}@cli-egress:8041", "d".repeat(64))
        );
        assert!(env
            .iter()
            .any(|(k, v)| k == "CODEX_HOME" && v == "/h/20001/x"));
        assert!(!env
            .iter()
            .any(|(k, _)| k == "OPENAI_API_KEY" || k == "CODEX_API_KEY"));
        // Without a token (grants not loaded) a CLI gets no proxy rather than an unauthenticated one.
        cfg.egress_tokens.clear();
        assert_eq!(proxy_of(&child_env(&cfg, Cli::Claude, home, true)), None);
    }

    #[test]
    fn the_single_proxy_still_works_without_egress() {
        let mut cfg = Config::defaults(
            PathBuf::from("/h"),
            PathBuf::from("/r"),
            PathBuf::from("/b"),
        );
        cfg.https_proxy = Some("http://p:1".into());
        assert_eq!(
            proxy_of(&child_env(&cfg, Cli::Freebuff, Path::new("/h/1"), false)).as_deref(),
            Some("http://p:1")
        );
    }
}
