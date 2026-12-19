//! Entry point for `code-worktree-helper` (#4317).
#![forbid(unsafe_code)]

use code_worktree_helper::{bind_listener, serve_with_poll, HelperConfig, WorktreeHelper};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn main() -> ExitCode {
    let cfg = match HelperConfig::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("code-worktree-helper: config error: {}", e.code);
            return ExitCode::FAILURE;
        }
    };
    let helper = match WorktreeHelper::open(cfg) {
        Ok(h) => Arc::new(h),
        Err(e) => {
            eprintln!("code-worktree-helper: startup error: {}", e.code);
            return ExitCode::FAILURE;
        }
    };
    // Configure SignalFd BEFORE bind_listener so signal-setup failure cannot orphan a socket (M2).
    #[cfg(target_os = "linux")]
    let sfd = {
        use nix::sys::signal::{SigSet, Signal};
        use nix::sys::signalfd::{SfdFlags, SignalFd};
        let mut signals = SigSet::empty();
        signals.add(Signal::SIGTERM);
        signals.add(Signal::SIGINT);
        if signals.thread_block().is_err() {
            eprintln!("code-worktree-helper: signal mask setup failed");
            return ExitCode::FAILURE;
        }
        match SignalFd::with_flags(&signals, SfdFlags::SFD_CLOEXEC | SfdFlags::SFD_NONBLOCK) {
            Ok(fd) => fd,
            Err(_) => {
                eprintln!("code-worktree-helper: signalfd setup failed");
                return ExitCode::FAILURE;
            }
        }
    };
    let bound = match bind_listener(helper.config()) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("code-worktree-helper: socket error: {}", e.code);
            return ExitCode::FAILURE;
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(target_os = "linux")]
    let res = serve_with_poll(helper, bound, stop, move || {
        matches!(sfd.read_signal(), Ok(Some(_)))
    });
    #[cfg(not(target_os = "linux"))]
    let res = serve_with_poll(helper, bound, stop, || false);

    if let Err(e) = res {
        eprintln!("code-worktree-helper: serve error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
