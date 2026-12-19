//! The self-test runner as a process of its own: `vault-test-runner JOBS RESULTS SCRATCH SECONDS`.
//! It adopts and kills whatever a self-test starts, so it must have no other children.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use sandbox_vault::test_job::run_ready_jobs;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(jobs), Some(results), Some(scratch), Some(seconds)) =
        (args.next(), args.next(), args.next(), args.next())
    else {
        eprintln!("vault-test-runner: JOBS RESULTS SCRATCH SECONDS");
        return ExitCode::FAILURE;
    };
    let timeout = Duration::from_secs(seconds.to_str().and_then(|s| s.parse().ok()).unwrap_or(120));
    loop {
        if let Err(error) = run_ready_jobs(&jobs, &results, &scratch, timeout) {
            eprintln!("vault-test-runner: {error}");
            return ExitCode::FAILURE;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
