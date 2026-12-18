//! Per-session Linux subreaper for the isolated Code sandbox (#4195).
//!
//! Installed beside `code-sandbox-supervisor`, never selected by a client.
//! Sets `PR_SET_CHILD_SUBREAPER` + `PR_SET_DUMPABLE=0`, enters a fresh session,
//! completes the readiness handshake, spawns the harness in its own child
//! session (`--exec-leader`), and on stop (`SIGTERM`/`SIGINT`/`SIGHUP`) or
//! harness exit tears down the entire descendant tree — including `setsid` and
//! double-forked daemons — until `waitpid(-1, WNOHANG | __WALL)` returns ECHILD.
#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use code_sandbox_supervisor::tree;
use nix::sys::wait::WaitStatus;
use nix::unistd::Pid;

const SESSION_READY: &[u8] = b"NOEVIA-SESSION-READY\n";
const SESSION_ACK: u8 = b'R';
const EXEC_LEADER_FLAG: &str = "--exec-leader";
const GRACE_MS_FLAG: &str = "--grace-ms";
const DEFAULT_GRACE_MS: u64 = 5000;

fn run_exec_leader(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    let Some(harness) = args.next() else {
        eprintln!("code-sandbox-session-exec: harness path is required");
        return ExitCode::FAILURE;
    };
    if let Err(error) = nix::unistd::setsid() {
        eprintln!("code-sandbox-session-exec: leader setsid failed: {error}");
        return ExitCode::FAILURE;
    }
    let error = Command::new(harness).args(args).exec();
    eprintln!("code-sandbox-session-exec: harness exec failed: {error}");
    ExitCode::FAILURE
}

fn exit_code_from_status(status: Option<WaitStatus>) -> ExitCode {
    match status {
        Some(WaitStatus::Exited(_, code)) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Some(WaitStatus::Signaled(_, sig, _)) => {
            ExitCode::from(128_u8.saturating_add(u8::try_from(sig as i32).unwrap_or(15)))
        }
        _ => ExitCode::from(143),
    }
}

fn redirect_stdio_to_devnull() {
    if let Ok(devnull) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")
    {
        let _ = rustix::stdio::dup2_stdin(&devnull);
        let _ = rustix::stdio::dup2_stdout(&devnull);
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().peekable();
    let _self_path = args.next();

    if args.peek().and_then(|a| a.to_str()) == Some(EXEC_LEADER_FLAG) {
        let _ = args.next();
        return run_exec_leader(args);
    }

    let mut grace_ms = DEFAULT_GRACE_MS;
    if args.peek().and_then(|a| a.to_str()) == Some(GRACE_MS_FLAG) {
        let _ = args.next();
        let Some(raw) = args.next().and_then(|v| v.into_string().ok()) else {
            eprintln!("code-sandbox-session-exec: invalid --grace-ms");
            return ExitCode::FAILURE;
        };
        let Ok(parsed) = raw.parse::<u64>() else {
            eprintln!("code-sandbox-session-exec: invalid --grace-ms");
            return ExitCode::FAILURE;
        };
        grace_ms = parsed;
    }
    if args.peek().and_then(|a| a.to_str()) == Some("--") {
        let _ = args.next();
    }

    let Some(harness) = args.next() else {
        eprintln!("code-sandbox-session-exec: harness path is required");
        return ExitCode::FAILURE;
    };
    let harness_args: Vec<OsString> = args.collect();

    if let Err(error) = tree::enable_subreaper_and_shield() {
        eprintln!("code-sandbox-session-exec: subreaper setup failed: {error}");
        return ExitCode::FAILURE;
    }
    if let Err(error) = nix::unistd::setsid() {
        eprintln!("code-sandbox-session-exec: setsid failed: {error}");
        return ExitCode::FAILURE;
    }

    let Ok(self_exe) = std::env::current_exe() else {
        eprintln!("code-sandbox-session-exec: cannot locate self executable");
        return ExitCode::FAILURE;
    };

    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        eprintln!("code-sandbox-session-exec: runtime init failed");
        return ExitCode::FAILURE;
    };

    rt.block_on(async move {
        use tokio::signal::unix::{signal, SignalKind};
        // Install signal handlers BEFORE sending SESSION_READY so a fast disconnect
        // immediately after readiness never terminates this subreaper via SIG_DFL.
        let Ok(mut sigterm) = signal(SignalKind::terminate()) else {
            return ExitCode::FAILURE;
        };
        let Ok(mut sigint) = signal(SignalKind::interrupt()) else {
            return ExitCode::FAILURE;
        };
        let Ok(mut sighup) = signal(SignalKind::hangup()) else {
            return ExitCode::FAILURE;
        };
        let Ok(mut sigchld) = signal(SignalKind::child()) else {
            return ExitCode::FAILURE;
        };

        if std::io::stdout().write_all(SESSION_READY).is_err() || std::io::stdout().flush().is_err()
        {
            eprintln!("code-sandbox-session-exec: readiness write failed");
            return ExitCode::FAILURE;
        }
        // nix::read operates on fd 0 directly, so it cannot prefetch ACP bytes.
        let mut ack = [0_u8; 1];
        loop {
            match nix::unistd::read(std::io::stdin().as_fd(), &mut ack) {
                Ok(1) if ack[0] == SESSION_ACK => break,
                Err(nix::errno::Errno::EINTR) => continue,
                result => {
                    eprintln!("code-sandbox-session-exec: invalid readiness ack: {result:?}");
                    return ExitCode::FAILURE;
                }
            }
        }

        // If a stop signal arrived during the readiness handshake, exit cleanly without
        // spawning the harness.
        let stopped_early = tokio::select! {
            biased;
            _ = sigterm.recv() => true,
            _ = sigint.recv() => true,
            _ = sighup.recv() => true,
            _ = std::future::ready(()) => false,
        };
        if stopped_early {
            return ExitCode::from(143);
        }

        let mut child_cmd = Command::new(&self_exe);
        child_cmd
            .arg(EXEC_LEADER_FLAG)
            .arg(&harness)
            .args(&harness_args)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let child = match child_cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                eprintln!("code-sandbox-session-exec: harness spawn failed: {error}");
                return ExitCode::FAILURE;
            }
        };
        let Ok(harness_pid_raw) = i32::try_from(child.id()) else {
            return ExitCode::FAILURE;
        };
        let harness_pid = Pid::from_raw(harness_pid_raw);
        // Drop the std::process::Child handle without waiting so waitpid(-1)
        // is the single exclusive reaper of the harness and all adopted orphans.
        drop(child);

        // Release our own references to stdin/stdout pipes so EOF reflects the
        // harness and its descendants, never this subreaper.
        redirect_stdio_to_devnull();

        let my_pid = i32::try_from(std::process::id()).unwrap_or(0);
        let my_starttime = tree::read_proc_info(my_pid)
            .map(|info| info.starttime)
            .unwrap_or(0);
        let mut harness_exited = false;
        let mut harness_status: Option<WaitStatus> = None;

        loop {
            let (all_reaped, st) = tree::reap_all_children(harness_pid);
            if let Some(s) = st {
                harness_exited = true;
                harness_status = Some(s);
            }
            if all_reaped || harness_exited {
                break;
            }
            tokio::select! {
                _ = sigterm.recv() => break,
                _ = sigint.recv() => break,
                _ = sighup.recv() => break,
                _ = sigchld.recv() => {},
                _ = tokio::time::sleep(Duration::from_millis(100)) => {},
            }
        }

        let grace = Duration::from_millis(grace_ms);
        let clean = tree::kill_subtree_until_echild(
            my_pid,
            my_starttime,
            harness_pid,
            &mut harness_exited,
            &mut harness_status,
            grace,
        );
        if !clean {
            eprintln!(
                "code-sandbox-session-exec: subtree teardown did not reach clean ECHILD; aborting for supervisor sweep"
            );
            let _ = nix::sys::signal::raise(nix::sys::signal::Signal::SIGABRT);
            return ExitCode::from(134);
        }
        exit_code_from_status(harness_status)
    })
}
