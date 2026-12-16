//! Self-tests run agent-written code, so they never run in the keeper. The keeper drops a copy of
//! the tool into a jobs folder; a runner in its own walled container (no network) runs it and
//! writes a verdict into a results folder. Neither side follows the other's links.
//!
//! A verdict is only a regression guard, not a security boundary: agent code can print `pass`.

use std::io::{Read, Seek, SeekFrom};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::git::fresh_dir;
use crate::tree;
use crate::{Outcome, Tester};

/// The self-test a tool may carry at its root.
pub const SELF_TESTS: [&str; 2] = ["selftest", "selftest.sh"];
const LOG_LIMIT: u64 = 4096;
const LOG_TAIL: u64 = 2048;

pub struct Jobs {
    /// Keeper writes, runner reads.
    pub jobs: PathBuf,
    /// Runner writes, keeper reads.
    pub results: PathBuf,
    pub timeout: Duration,
}

impl Tester for Jobs {
    fn run(&self, source: &Path, id: &str) -> Outcome {
        let job = self.jobs.join(id);
        let prepared = (|| -> std::io::Result<()> {
            fresh_dir(&job.join("src"))?;
            let from = tree::open_dir(source)?;
            tree::copy_in(from.as_fd(), &job.join("src"))
                .map_err(|_| std::io::Error::other("copy"))?;
            std::fs::write(job.join("ready"), b"")
        })();
        if prepared.is_err() {
            return Outcome::Unavailable;
        }
        let started = Instant::now();
        let mut outcome = Outcome::Unavailable;
        while started.elapsed() < self.timeout {
            if let Ok(dir) = tree::open_dir(&self.results) {
                if let Some(bytes) = tree::read_small(dir.as_fd(), id, LOG_LIMIT) {
                    let text = String::from_utf8_lossy(&bytes);
                    let (first, log) = text.split_once('\n').unwrap_or((&text, ""));
                    if first == "pass" {
                        outcome = Outcome::Pass;
                        break;
                    }
                    if first == "fail" {
                        outcome = Outcome::Fail(log.to_owned());
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = std::fs::remove_dir_all(&job);
        let _ = std::fs::remove_file(self.results.join(id));
        outcome
    }
}

/// One pass of the runner: run every ready job that has no result yet. Call this only inside the
/// walled runner container.
pub fn run_ready_jobs(jobs: &Path, results: &Path, scratch: &Path, timeout: Duration) {
    let Ok(ids) = tree::sub_directories(jobs) else {
        return;
    };
    for id in ids {
        let job = jobs.join(&id);
        let result = results.join(&id);
        if !job.join("ready").is_file() || result.exists() {
            continue;
        }
        let verdict = run_one(&job.join("src"), &scratch.join(&id), timeout);
        let partial = results.join(format!(".{id}.partial"));
        if std::fs::write(&partial, verdict).is_ok() {
            let _ = std::fs::rename(&partial, &result);
        }
        let _ = std::fs::remove_dir_all(scratch.join(&id));
    }
}

fn run_one(source: &Path, work: &Path, timeout: Duration) -> String {
    let copied = fresh_dir(work).is_ok()
        && tree::open_dir(source).is_ok_and(|from| tree::copy_in(from.as_fd(), work).is_ok());
    if !copied {
        return "fail\nthe tool could not be copied".to_owned();
    }
    let Some(test) = SELF_TESTS.iter().find(|t| work.join(t).is_file()) else {
        return "fail\nthe self-test is missing".to_owned();
    };
    // The log is read back through this handle, never by name: the test could swap the name for a
    // pipe or a link while it runs.
    let path = work.with_extension("log");
    let log = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path);
    let Ok(mut log) = log else {
        return "fail\nno log".to_owned();
    };
    let (Ok(sink), Ok(sink_err)) = (log.try_clone(), log.try_clone()) else {
        return "fail\nno log".to_owned();
    };
    // `sh <file>` for the `.sh` name, so a tool need not set the executable bit.
    let mut command = if test.ends_with(".sh") {
        let mut c = Command::new("sh");
        c.arg(format!("./{test}"));
        c
    } else {
        Command::new(work.join(test))
    };
    let child = command
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(sink)
        .stderr(sink_err)
        // Its own process group, so what it leaves running dies with it.
        .process_group(0)
        .spawn();
    let Ok(mut child) = child else {
        return "fail\nthe self-test would not start".to_owned();
    };
    let group = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw);
    let started = Instant::now();
    let passed = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => break false,
        }
    };
    if let Some(group) = group {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
    let mut tail = Vec::new();
    let end = log.seek(SeekFrom::End(0)).unwrap_or(0);
    if log
        .seek(SeekFrom::Start(end.saturating_sub(LOG_TAIL)))
        .is_ok()
    {
        let _ = log.take(LOG_TAIL).read_to_end(&mut tail);
    }
    let _ = std::fs::remove_file(&path);
    format!(
        "{}\n{}",
        if passed { "pass" } else { "fail" },
        String::from_utf8_lossy(&tail)
    )
}
