//! `sandbox-keeper serve` runs beside the sandbox: it commits the tools folder and answers the
//! Missions API. `sandbox-keeper test-runner` runs inside its own walled container and runs the
//! self-tests (agent code never runs in the keeper).
//!
//! serve:       `SK_LISTEN` (`ip:port`, never a wildcard), `SK_TOKEN_FILE`, `SK_TOOLS`, `SK_VAULT`,
//!              `SK_JOBS`, `SK_RESULTS`, `SK_AGENT` (default `Hermes`).
//! test-runner: `SK_JOBS`, `SK_RESULTS`, `SK_SCRATCH` (a tmpfs).
#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use sandbox_keeper::{serve, Keeper};
use sandbox_vault::test_job::{run_ready_jobs, shield, Jobs};
use sandbox_vault::Vault;

const PASS_EVERY: Duration = Duration::from_secs(2);
const TEST_TIMEOUT: Duration = Duration::from_secs(60);

fn var(name: &str) -> Result<String, String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("{name} is required"))
}

fn dir(name: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(var(name)?);
    if !path.is_absolute() {
        return Err(format!("{name} must be an absolute path"));
    }
    Ok(path)
}

fn test_runner() -> Result<(), String> {
    shield().map_err(|e| format!("the test runner cannot shield itself: {e}"))?;
    let (jobs, results, scratch) = (dir("SK_JOBS")?, dir("SK_RESULTS")?, dir("SK_SCRATCH")?);
    loop {
        // A runner that cannot contain what it ran must not run anything else.
        run_ready_jobs(&jobs, &results, &scratch, TEST_TIMEOUT)
            .map_err(|e| format!("the test runner must stop: {e}"))?;
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Undo uses `git merge-tree --merge-base`, new in git 2.40.
fn git_is_new_enough(version: &str) -> bool {
    let mut parts = version
        .trim()
        .strip_prefix("git version ")
        .unwrap_or_default()
        .split('.')
        .map(str::parse::<u32>);
    matches!(
        (parts.next(), parts.next()),
        (Some(Ok(major)), Some(Ok(minor))) if (major, minor) >= (2, 40)
    )
}

async fn run_keeper() -> Result<(), String> {
    let version = std::process::Command::new("git")
        .arg("--version")
        .output()
        .map_err(|_| "git is missing".to_owned())?;
    if !git_is_new_enough(&String::from_utf8_lossy(&version.stdout)) {
        return Err("git 2.40 or newer is required".to_owned());
    }
    let (tools, root) = (dir("SK_TOOLS")?, dir("SK_VAULT")?);
    // The history must be out of the agent's reach.
    if root.starts_with(&tools) || tools.starts_with(&root) {
        return Err("SK_VAULT and SK_TOOLS must be separate folders".to_owned());
    }
    let address: SocketAddr = var("SK_LISTEN")?
        .parse()
        .map_err(|_| "SK_LISTEN must be ip:port".to_owned())?;
    if address.ip().is_unspecified() {
        return Err("SK_LISTEN: a wildcard address is refused".to_owned());
    }
    let token = std::fs::read_to_string(var("SK_TOKEN_FILE")?)
        .map_err(|_| "SK_TOKEN_FILE cannot be read".to_owned())?
        .trim()
        .to_owned();
    if token.len() < 32 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("SK_TOKEN_FILE: at least 32 printable characters".to_owned());
    }
    let agent = var("SK_AGENT").unwrap_or_else(|_| "Hermes".to_owned());
    let jobs = dir("SK_JOBS")?;
    let results = dir("SK_RESULTS")?;
    let open = || {
        let tester = Jobs {
            jobs: jobs.clone(),
            results: results.clone(),
            timeout: TEST_TIMEOUT + Duration::from_secs(10),
        };
        Vault::open(tools.clone(), root.clone(), &agent, Box::new(tester))
            .map_err(|_| "the vault cannot be opened".to_owned())
    };
    let writer = open()?;
    // Once, before anything is replaced; the reader must never do this.
    writer.recover();
    let keeper = Arc::new(Keeper::new(writer, open()?, token));
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|_| "cannot listen".to_owned())?;
    let passes = Arc::clone(&keeper);
    std::thread::spawn(move || loop {
        passes.pass();
        std::thread::sleep(PASS_EVERY);
    });
    serve(listener, keeper).await;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let result = match std::env::args().nth(1).as_deref() {
        Some("serve") => run_keeper().await,
        Some("test-runner") => test_runner(),
        _ => Err("usage: sandbox-keeper serve|test-runner".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("sandbox-keeper: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::git_is_new_enough;

    #[test]
    fn old_git_is_refused() {
        assert!(git_is_new_enough("git version 2.40.0\n"));
        assert!(git_is_new_enough("git version 3.0.1"));
        assert!(!git_is_new_enough("git version 2.39.5"));
        assert!(!git_is_new_enough("nonsense"));
    }
}
