//! Entry point for `code-worktree-helper` (#4317).
#![forbid(unsafe_code)]

use code_worktree_helper::{bind_listener, serve, HelperConfig, WorktreeHelper};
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
    let listener = match bind_listener(helper.config()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("code-worktree-helper: socket error: {}", e.code);
            return ExitCode::FAILURE;
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    if let Err(e) = serve(helper, listener, stop) {
        eprintln!("code-worktree-helper: serve error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
