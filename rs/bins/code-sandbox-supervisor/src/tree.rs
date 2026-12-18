//! Whole-process-tree containment and teardown for the native Code sandbox (#4195).
//!
//! Uses Linux `PR_SET_CHILD_SUBREAPER`, `PR_SET_DUMPABLE=0`, `pidfd_open`/`pidfd_send_signal`,
//! and the kernel `waitpid(-1, WNOHANG | __WALL) == ECHILD` barrier so `setsid` children and
//! double-forked daemons cannot survive task stop.
#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use nix::unistd::Pid;

#[cfg(target_os = "linux")]
pub fn enable_subreaper_and_shield() -> std::io::Result<()> {
    use rustix::process::{set_child_subreaper, set_dumpable_behavior, DumpableBehavior};
    set_child_subreaper(Some(rustix::process::getpid()))
        .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn enable_subreaper_and_shield() -> std::io::Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_ppid(pid: i32) -> Option<i32> {
    let raw = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let text = String::from_utf8_lossy(&raw);
    let (_, rest) = text.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse::<i32>().ok()
}

#[cfg(target_os = "linux")]
fn is_descendant_of(pid: i32, root_pid: i32, exclude_roots: &HashSet<i32>) -> bool {
    if pid <= 1 || pid == root_pid || exclude_roots.contains(&pid) {
        return false;
    }
    let mut cur = pid;
    let mut seen = HashSet::new();
    while cur > 1 && seen.insert(cur) {
        if exclude_roots.contains(&cur) {
            return false;
        }
        let Some(ppid) = read_ppid(cur) else {
            return false;
        };
        if ppid == root_pid {
            return true;
        }
        if exclude_roots.contains(&ppid) {
            return false;
        }
        cur = ppid;
    }
    false
}

/// Return every PID whose `/proc/<pid>/stat` parent chain reaches `root_pid` without
/// passing through any PID in `exclude_roots`.
#[cfg(target_os = "linux")]
pub fn descendants_of(root_pid: i32, exclude_roots: &HashSet<i32>) -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut parents = HashMap::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        if pid == root_pid {
            continue;
        }
        if let Some(ppid) = read_ppid(pid) {
            parents.insert(pid, ppid);
        }
    }
    let mut out = Vec::new();
    for &pid in parents.keys() {
        if exclude_roots.contains(&pid) {
            continue;
        }
        let mut cur = pid;
        let mut seen = HashSet::new();
        while let Some(&parent) = parents.get(&cur) {
            if !seen.insert(cur) || exclude_roots.contains(&cur) {
                break;
            }
            if parent == root_pid {
                out.push(pid);
                break;
            }
            if exclude_roots.contains(&parent) {
                break;
            }
            cur = parent;
        }
    }
    out
}

#[cfg(not(target_os = "linux"))]
pub fn descendants_of(_root_pid: i32, _exclude_roots: &HashSet<i32>) -> Vec<i32> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn signal_pid_safe(
    pid_raw: i32,
    root_pid: i32,
    exclude_roots: &HashSet<i32>,
    sig: rustix::process::Signal,
) {
    let Some(pid) = rustix::process::Pid::from_raw(pid_raw) else {
        return;
    };
    let Ok(fd) = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()) else {
        return;
    };
    // Re-verify ancestry AFTER pinning the process instance with pidfd to
    // eliminate PID-reuse TOCTOU across concurrent sandbox sessions.
    if !is_descendant_of(pid_raw, root_pid, exclude_roots) {
        return;
    }
    let _ = rustix::process::pidfd_send_signal(&fd, sig);
}

#[cfg(target_os = "linux")]
fn signal_descendants_safe(
    root_pid: i32,
    exclude_roots: &HashSet<i32>,
    sig: rustix::process::Signal,
) {
    for pid in descendants_of(root_pid, exclude_roots) {
        signal_pid_safe(pid, root_pid, exclude_roots, sig);
    }
}

/// Reap all exited children/adopted descendants of a dedicated per-session subreaper.
/// Returns `(all_reaped_echild, harness_status_if_reaped)`.
#[cfg(target_os = "linux")]
pub fn reap_all_children(harness_pid: Pid) -> (bool, Option<nix::sys::wait::WaitStatus>) {
    use nix::errno::Errno;
    use nix::sys::wait::{waitpid, WaitPidFlag, WaitStatus};
    let mut harness_status = None;
    loop {
        match waitpid(
            Pid::from_raw(-1),
            Some(WaitPidFlag::WNOHANG | WaitPidFlag::__WALL),
        ) {
            Ok(WaitStatus::StillAlive) => return (false, harness_status),
            Ok(status) => {
                if status.pid() == Some(harness_pid) {
                    harness_status = Some(status);
                }
            }
            Err(Errno::EINTR) => continue,
            Err(Errno::ECHILD) => return (true, harness_status),
            Err(_) => return (false, harness_status),
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn reap_all_children(_harness_pid: Pid) -> (bool, Option<nix::sys::wait::WaitStatus>) {
    (true, None)
}

/// Tear down every descendant of a per-session subreaper: `SIGTERM` for up to `grace`, then
/// `SIGSTOP` + `SIGKILL` in a loop until `waitpid(-1, WNOHANG | __WALL)` returns `ECHILD`.
#[cfg(target_os = "linux")]
pub fn kill_subtree_until_echild(
    root_pid: i32,
    harness_pid: Pid,
    harness_exited: &mut bool,
    harness_status: &mut Option<nix::sys::wait::WaitStatus>,
    grace: Duration,
) -> bool {
    use nix::sys::signal::{killpg, Signal as NixSignal};
    use rustix::process::Signal;

    let empty = HashSet::new();
    if !*harness_exited {
        let _ = killpg(harness_pid, NixSignal::SIGTERM);
    }
    signal_descendants_safe(root_pid, &empty, Signal::TERM);

    let deadline = Instant::now()
        .checked_add(grace)
        .unwrap_or_else(Instant::now);
    loop {
        let (done, st) = reap_all_children(harness_pid);
        if let Some(s) = st {
            *harness_exited = true;
            *harness_status = Some(s);
        }
        if done {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let step = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(10));
        std::thread::sleep(step);
    }

    for _ in 0..500 {
        let first = descendants_of(root_pid, &empty);
        for &pid in &first {
            signal_pid_safe(pid, root_pid, &empty, Signal::STOP);
        }
        let second = descendants_of(root_pid, &empty);
        let mut targets = HashSet::with_capacity(first.len() + second.len());
        targets.extend(first);
        targets.extend(second);
        for pid in targets {
            signal_pid_safe(pid, root_pid, &empty, Signal::KILL);
        }
        if !*harness_exited {
            let _ = killpg(harness_pid, NixSignal::SIGKILL);
        }
        let (done, st) = reap_all_children(harness_pid);
        if let Some(s) = st {
            *harness_exited = true;
            *harness_status = Some(s);
        }
        if done {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (done, st) = reap_all_children(harness_pid);
    if let Some(s) = st {
        *harness_exited = true;
        *harness_status = Some(s);
    }
    done
}

#[cfg(not(target_os = "linux"))]
pub fn kill_subtree_until_echild(
    _root_pid: i32,
    harness_pid: Pid,
    _harness_exited: &mut bool,
    _harness_status: &mut Option<nix::sys::wait::WaitStatus>,
    grace: Duration,
) -> bool {
    let _ = nix::sys::signal::killpg(harness_pid, nix::sys::signal::Signal::SIGTERM);
    std::thread::sleep(grace);
    let _ = nix::sys::signal::killpg(harness_pid, nix::sys::signal::Signal::SIGKILL);
    true
}

/// Supervisor-level fallback sweep: if a session subreaper died abnormally (e.g. `SIGKILL`ed by a
/// hostile child or dropped on server abort), kill every descendant reparented to `supervisor_pid`
/// that does NOT belong to `active_reapers`, and reap only those direct orphan PIDs (never
/// `waitpid(-1)` which would steal active connections' children).
#[cfg(target_os = "linux")]
pub fn sweep_orphaned_subtrees(supervisor_pid: i32, active_reapers: &HashSet<i32>) {
    use nix::sys::wait::{waitpid, WaitPidFlag};
    use rustix::process::Signal;

    for _ in 0..100 {
        let orphans = descendants_of(supervisor_pid, active_reapers);
        if orphans.is_empty() {
            return;
        }
        for &pid in &orphans {
            signal_pid_safe(pid, supervisor_pid, active_reapers, Signal::STOP);
        }
        let again = descendants_of(supervisor_pid, active_reapers);
        let mut targets = HashSet::with_capacity(orphans.len() + again.len());
        targets.extend(orphans);
        targets.extend(again);
        for &pid in &targets {
            signal_pid_safe(pid, supervisor_pid, active_reapers, Signal::KILL);
        }
        // Reap direct orphans whose PPID is supervisor_pid and that are not active reapers.
        for &pid in &targets {
            if !active_reapers.contains(&pid) && read_ppid(pid) == Some(supervisor_pid) {
                let _ = waitpid(
                    Pid::from_raw(pid),
                    Some(WaitPidFlag::WNOHANG | WaitPidFlag::__WALL),
                );
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(target_os = "linux"))]
pub fn sweep_orphaned_subtrees(_supervisor_pid: i32, _active_reapers: &HashSet<i32>) {}
