//! Self-tests run agent-written code, so they never run in the keeper. The keeper drops a copy of
//! the tool into a jobs folder; a runner in its own walled container (no network) runs it and
//! writes a verdict into a results folder. Neither side follows the other's links.
//!
//! The runner is a process of its own that adopts and kills everything a test starts, also what
//! left the process group or the session, hands the test none of its environment, and is not
//! dumpable, so a test of the same user can neither trace it nor read or write its memory.
//!
//! A verdict is only a regression guard, not a security boundary: agent code can print `pass`.

use std::io::{self, Read, Seek, SeekFrom};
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
        let prepared = (|| -> io::Result<()> {
            fresh_dir(&job.join("src"))?;
            let from = tree::open_dir(source)?;
            tree::copy_in(from.as_fd(), &job.join("src")).map_err(|_| io::Error::other("copy"))?;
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

/// One pass of the runner: run every ready job that has no result yet.
///
/// Call this only from a dedicated process with no other children, inside the walled runner
/// container: the process becomes the reaper of everything a test starts, and SIGKILLs all of its
/// descendants, also ones it did not start through this call. It also stays non-dumpable.
/// Run as the container's first process, a test cannot stop or kill it either.
///
/// # Errors
/// When the process cannot shield itself or adopt orphans, or something a test started would not
/// die. The runner must stop then.
pub fn run_ready_jobs(
    jobs: &Path,
    results: &Path,
    scratch: &Path,
    timeout: Duration,
) -> io::Result<()> {
    shield()?;
    adopt_orphans()?;
    let Ok(ids) = tree::sub_directories(jobs) else {
        return Ok(());
    };
    // Only this folder is emptied after a job: `scratch` itself may be a shared temp directory.
    let root = scratch.join("self-tests");
    for id in ids {
        let job = jobs.join(&id);
        let result = results.join(&id);
        if !job.join("ready").is_file() || result.exists() {
            continue;
        }
        let verdict = run_one(&job.join("src"), &root.join(&id), timeout);
        // Before the verdict is published, so nothing of the test can overwrite it.
        let cleared = sweep();
        let _ = std::fs::remove_dir_all(&root);
        cleared?;
        let partial = results.join(format!(".{id}.partial"));
        if std::fs::write(&partial, verdict).is_ok() {
            let _ = std::fs::rename(&partial, &result);
        }
    }
    Ok(())
}

/// A test runs as the runner's user. Non-dumpable, the runner's memory, environment and open
/// files are closed to it, so it cannot plant code that would outlive its own job. The runner
/// calls this before it reads anything, and [`run_ready_jobs`] again before it runs anything.
///
/// # Errors
/// When the process cannot be made non-dumpable; always outside Linux.
#[cfg(target_os = "linux")]
pub fn shield() -> io::Result<()> {
    use rustix::process::{set_dumpable_behavior, DumpableBehavior};
    Ok(set_dumpable_behavior(DumpableBehavior::NotDumpable)?)
}

#[cfg(target_os = "linux")]
fn adopt_orphans() -> io::Result<()> {
    Ok(rustix::process::set_child_subreaper(Some(
        rustix::process::getpid(),
    ))?)
}

/// Kill every descendant of this process, whatever group or session it moved to.
#[cfg(target_os = "linux")]
fn sweep() -> io::Result<()> {
    use rustix::process::{kill_process, wait, Pid, Signal, WaitOptions};
    for _ in 0..500 {
        while matches!(wait(WaitOptions::NOHANG), Ok(Some(_))) {}
        let left: Vec<Pid> = descendants()?
            .into_iter()
            .filter_map(Pid::from_raw)
            .collect();
        if left.is_empty() {
            return Ok(());
        }
        // Stop them all first, so none can start another while the rest die.
        for signal in [Signal::STOP, Signal::KILL] {
            for pid in &left {
                let _ = kill_process(*pid, signal);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(io::Error::other(
        "a self-test left a process that would not die",
    ))
}

#[cfg(target_os = "linux")]
fn descendants() -> io::Result<Vec<i32>> {
    let mut parents = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        // `pid (name) state ppid ...`; the name may itself hold spaces and brackets.
        let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let stat = String::from_utf8_lossy(&stat);
        let parent = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .and_then(|p| p.parse::<i32>().ok());
        if let Some(parent) = parent {
            parents.push((pid, parent));
        }
    }
    let own = rustix::process::getpid().as_raw_nonzero().get();
    let mut found = vec![own];
    loop {
        let more: Vec<i32> = parents
            .iter()
            .filter(|(pid, parent)| found.contains(parent) && !found.contains(pid))
            .map(|(pid, _)| *pid)
            .collect();
        if more.is_empty() {
            break;
        }
        found.extend(more);
    }
    found.retain(|pid| *pid != own);
    Ok(found)
}

/// Without a way to adopt orphans no agent code is run at all.
#[cfg(not(target_os = "linux"))]
fn adopt_orphans() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "self-tests run on Linux only",
    ))
}

/// Without a way to shield the runner no agent code is run at all.
///
/// # Errors
/// Always.
#[cfg(not(target_os = "linux"))]
pub fn shield() -> io::Result<()> {
    adopt_orphans()
}

#[cfg(not(target_os = "linux"))]
fn sweep() -> io::Result<()> {
    adopt_orphans()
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
        // Nothing of the runner's environment reaches agent code.
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", work)
        .env("TMPDIR", work)
        .env("LANG", "C")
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
