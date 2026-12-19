//! Whole-process-tree containment and teardown for the native Code sandbox (#4195).
//!
//! Uses Linux `PR_SET_CHILD_SUBREAPER`, `PR_SET_DUMPABLE=0`, startup `pidfd` probing,
//! `O(N)` memoized `starttime`-monotonic `/proc` lineage verification, tight `SIGSTOP`
//! quiescing (defeating fork relays), `pidfd_open`/`pidfd_send_signal`, and the kernel
//! `waitpid(-1, WNOHANG | __WALL) == ECHILD` barrier.
#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use nix::unistd::Pid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub ppid: i32,
    pub starttime: u64,
    pub state: u8,
}

#[cfg(target_os = "linux")]
pub fn enable_subreaper_and_shield() -> std::io::Result<()> {
    use rustix::process::{
        getpid, pidfd_open, pidfd_send_signal, set_child_subreaper, set_dumpable_behavior,
        DumpableBehavior, PidfdFlags, Signal,
    };
    set_child_subreaper(Some(getpid()))
        .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
    // Probe pidfd_open + pidfd_send_signal at startup so restricted runtimes
    // fail closed immediately instead of silently skipping teardown signals.
    let self_fd = pidfd_open(getpid(), PidfdFlags::empty())
        .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
    pidfd_send_signal(&self_fd, Signal::CONT)
        .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn enable_subreaper_and_shield() -> std::io::Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
static PROC_DIR_FD: std::sync::OnceLock<Option<rustix::fd::OwnedFd>> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
fn proc_dir_fd() -> Option<&'static rustix::fd::OwnedFd> {
    PROC_DIR_FD
        .get_or_init(|| {
            use rustix::fs::{open, Mode, OFlags};
            open(
                "/proc",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()
        })
        .as_ref()
}

#[cfg(target_os = "linux")]
fn read_proc_info_checked(pid: i32) -> (Option<ProcInfo>, bool) {
    use rustix::fs::{openat, Mode, OFlags};
    use rustix::io::Errno;
    use std::io::Read;

    let raw = if let Some(dir_fd) = proc_dir_fd() {
        match openat(
            dir_fd,
            format!("{pid}/stat"),
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => {
                let mut file = std::fs::File::from(fd);
                let mut buf = Vec::with_capacity(256);
                if file.read_to_end(&mut buf).is_err() {
                    return (None, false);
                }
                buf
            }
            Err(Errno::MFILE | Errno::NFILE) => return (None, true),
            Err(_) => return (None, false),
        }
    } else {
        match std::fs::read(format!("/proc/{pid}/stat")) {
            Ok(buf) => buf,
            Err(err) => {
                let raw_err = err.raw_os_error();
                let is_emfile = raw_err == Some(Errno::MFILE.raw_os_error())
                    || raw_err == Some(Errno::NFILE.raw_os_error());
                return (None, is_emfile);
            }
        }
    };

    let text = String::from_utf8_lossy(&raw);
    let Some((_, rest)) = text.rsplit_once(')') else {
        return (None, false);
    };
    let mut fields = rest.split_whitespace();
    let Some(state) = fields.next().and_then(|s| s.as_bytes().first().copied()) else {
        return (None, false);
    };
    let Some(ppid) = fields.next().and_then(|s| s.parse::<i32>().ok()) else {
        return (None, false);
    };
    // Field 22 of /proc/<pid>/stat is starttime; index 19 after ')'.
    // We already consumed index 0 (state) and index 1 (ppid), so skip 17 more.
    let Some(starttime) = fields.nth(17).and_then(|s| s.parse::<u64>().ok()) else {
        return (None, false);
    };
    (
        Some(ProcInfo {
            ppid,
            starttime,
            state,
        }),
        false,
    )
}

#[cfg(target_os = "linux")]
pub fn read_proc_info(pid: i32) -> Option<ProcInfo> {
    read_proc_info_checked(pid).0
}

#[cfg(not(target_os = "linux"))]
pub fn read_proc_info(_pid: i32) -> Option<ProcInfo> {
    None
}

/// `O(N)` memoized lineage walk enforcing `child.starttime >= parent.starttime` at every hop.
pub fn compute_descendants(
    snap: &HashMap<i32, ProcInfo>,
    root_pid: i32,
    root_starttime: u64,
    exclude_roots: &HashSet<i32>,
) -> Vec<i32> {
    let mut memo: HashMap<i32, bool> = HashMap::with_capacity(snap.len());
    let mut path: Vec<i32> = Vec::new();
    let mut in_path: HashSet<i32> = HashSet::new();

    for &start_pid in snap.keys() {
        if memo.contains_key(&start_pid) {
            continue;
        }
        path.clear();
        in_path.clear();
        let mut cur = start_pid;
        let result = loop {
            if let Some(&known) = memo.get(&cur) {
                break known;
            }
            if cur <= 1 || cur == root_pid || exclude_roots.contains(&cur) || !in_path.insert(cur) {
                break false;
            }
            let Some(&info) = snap.get(&cur) else {
                break false;
            };
            path.push(cur);
            if exclude_roots.contains(&info.ppid) {
                break false;
            }
            if info.ppid == root_pid {
                break info.starttime >= root_starttime;
            }
            let Some(&parent_info) = snap.get(&info.ppid) else {
                break false;
            };
            if info.starttime < parent_info.starttime {
                break false;
            }
            cur = info.ppid;
        };
        for pid in &path {
            memo.insert(*pid, result);
        }
    }

    snap.keys()
        .copied()
        .filter(|pid| memo.get(pid).copied().unwrap_or(false))
        .collect()
}

#[cfg(target_os = "linux")]
fn direct_children_fast(pid: i32) -> Option<Vec<i32>> {
    let entries = std::fs::read_dir(format!("/proc/{pid}/task")).ok()?;
    let mut out = Vec::new();
    let mut saw_children_file = false;
    for entry in entries.flatten() {
        let path = entry.path().join("children");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        saw_children_file = true;
        for tok in raw.split_whitespace() {
            if let Ok(cpid) = tok.parse::<i32>() {
                out.push(cpid);
            }
        }
    }
    saw_children_file.then_some(out)
}

#[cfg(target_os = "linux")]
fn snapshot_subtree_fast(
    root_pid: i32,
    root_starttime: u64,
    exclude_roots: &HashSet<i32>,
) -> Option<HashMap<i32, ProcInfo>> {
    let first = direct_children_fast(root_pid)?;
    let mut snap = HashMap::new();
    let mut stack: Vec<(i32, i32, u64)> = Vec::new();
    for cpid in first {
        if cpid > 1 && cpid != root_pid && !exclude_roots.contains(&cpid) {
            stack.push((cpid, root_pid, root_starttime));
        }
    }
    while let Some((pid, expected_parent, parent_start)) = stack.pop() {
        if snap.contains_key(&pid) || exclude_roots.contains(&pid) {
            continue;
        }
        let Some(info) = read_proc_info(pid) else {
            continue;
        };
        if info.starttime < parent_start {
            continue;
        }
        if info.ppid != expected_parent && info.ppid != root_pid {
            continue;
        }
        snap.insert(pid, info);
        if let Some(kids) = direct_children_fast(pid) {
            for kpid in kids {
                if kpid > 1
                    && kpid != root_pid
                    && !exclude_roots.contains(&kpid)
                    && !snap.contains_key(&kpid)
                {
                    stack.push((kpid, pid, info.starttime));
                }
            }
        }
    }
    Some(snap)
}

#[cfg(target_os = "linux")]
fn snapshot_proc() -> HashMap<i32, ProcInfo> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return HashMap::new();
    };
    let mut snap = HashMap::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        if let Some(info) = read_proc_info(pid) {
            snap.insert(pid, info);
        }
    }
    snap
}

#[cfg(target_os = "linux")]
fn snapshot_for_root(
    root_pid: i32,
    root_starttime: u64,
    exclude_roots: &HashSet<i32>,
) -> HashMap<i32, ProcInfo> {
    snapshot_subtree_fast(root_pid, root_starttime, exclude_roots).unwrap_or_else(snapshot_proc)
}

/// Read `/proc/<pid>/stat` for `pids` and their ancestor chains into `snap_out` in `O(N)`.
/// Returns `true` if `EMFILE`/`ENFILE` prevented verifying lineage so callers shrink the batch
/// and retry instead of silently skipping targets.
#[cfg(target_os = "linux")]
fn read_lineage_subset(
    pids: &[i32],
    snap_out: &mut HashMap<i32, ProcInfo>,
    root_pid: i32,
    exclude_roots: &HashSet<i32>,
) -> bool {
    let mut stack: Vec<i32> = pids.to_vec();
    while let Some(pid) = stack.pop() {
        if pid <= 1
            || pid == root_pid
            || exclude_roots.contains(&pid)
            || snap_out.contains_key(&pid)
        {
            continue;
        }
        let (maybe_info, emfile) = read_proc_info_checked(pid);
        if emfile {
            return true;
        }
        let Some(info) = maybe_info else {
            continue;
        };
        let ppid = info.ppid;
        snap_out.insert(pid, info);
        if ppid > 1
            && ppid != root_pid
            && !exclude_roots.contains(&ppid)
            && !snap_out.contains_key(&ppid)
        {
            stack.push(ppid);
        }
    }
    false
}

/// Pin each target with `pidfd_open`, re-verify `O(N)` `starttime`-monotonic lineage, then signal.
/// Reserves `FD_RESERVE` FDs so `/proc/<pid>/stat` verification never hits a 0-free-FD fixed point.
/// Returns `true` if any unexpected non-`ESRCH` pidfd error (or unrecoverable `EMFILE`) occurred.
#[cfg(target_os = "linux")]
const PIDFD_BATCH_SIZE: usize = 64;
#[cfg(target_os = "linux")]
const FD_RESERVE: usize = 8;

#[cfg(target_os = "linux")]
fn compute_batch_limit() -> usize {
    use rustix::io::Errno;
    use rustix::process::{getrlimit, Resource};

    let Some(soft_u64) = getrlimit(Resource::Nofile).current else {
        return PIDFD_BATCH_SIZE;
    };
    let soft = usize::try_from(soft_u64).unwrap_or(usize::MAX);
    let open_fds = match std::fs::read_dir("/proc/self/fd") {
        Ok(entries) => entries.count(),
        Err(err) => {
            let raw_err = err.raw_os_error();
            if raw_err == Some(Errno::MFILE.raw_os_error())
                || raw_err == Some(Errno::NFILE.raw_os_error())
            {
                return 1;
            }
            return soft.saturating_sub(FD_RESERVE).clamp(1, PIDFD_BATCH_SIZE);
        }
    };
    let free_fds = soft.saturating_sub(open_fds);
    free_fds
        .saturating_sub(FD_RESERVE)
        .clamp(1, PIDFD_BATCH_SIZE)
}

/// Verify lineage and signal opened pidfds; always closes all opened FDs before returning.
/// Returns `(pidfd_error, verify_emfile)`.
#[cfg(target_os = "linux")]
fn flush_opened_wave(
    opened: &mut Vec<(i32, rustix::fd::OwnedFd)>,
    root_pid: i32,
    root_starttime: u64,
    exclude_roots: &HashSet<i32>,
    sig: rustix::process::Signal,
) -> (bool, bool) {
    use rustix::io::Errno;
    use rustix::process::pidfd_send_signal;

    if opened.is_empty() {
        return (false, false);
    }
    let opened_pids: Vec<i32> = opened.iter().map(|(pid, _)| *pid).collect();
    let mut verify_snap = HashMap::with_capacity(opened_pids.len());
    if read_lineage_subset(&opened_pids, &mut verify_snap, root_pid, exclude_roots) {
        // Close all batch pidfds immediately so caller can shrink batch_limit and retry from idx.
        opened.clear();
        return (false, true);
    }
    let verified: HashSet<i32> =
        compute_descendants(&verify_snap, root_pid, root_starttime, exclude_roots)
            .into_iter()
            .collect();
    let mut pidfd_error = false;
    for (pid_raw, fd) in opened.iter() {
        if !verified.contains(pid_raw) {
            continue;
        }
        match pidfd_send_signal(fd, sig) {
            Ok(()) | Err(Errno::SRCH) => {}
            Err(error) => {
                eprintln!("code-sandbox: pidfd_send_signal({pid_raw}) failed: {error}");
                pidfd_error = true;
            }
        }
    }
    // Close all batch pidfds immediately before opening the next batch.
    opened.clear();
    (pidfd_error, false)
}

#[cfg(target_os = "linux")]
fn signal_wave_safe(
    target_pids: &[i32],
    root_pid: i32,
    root_starttime: u64,
    exclude_roots: &HashSet<i32>,
    sig: rustix::process::Signal,
) -> bool {
    use rustix::io::Errno;
    use rustix::process::{pidfd_open, Pid as RustixPid, PidfdFlags};

    if target_pids.is_empty() {
        return false;
    }
    let mut ordered: Vec<i32> = target_pids.to_vec();
    ordered.sort_unstable();
    ordered.dedup();

    let mut pidfd_error = false;
    let mut batch_limit = compute_batch_limit();
    let mut idx = 0_usize;

    while idx < ordered.len() {
        let end = idx.saturating_add(batch_limit).min(ordered.len());
        let Some(chunk) = ordered.get(idx..end) else {
            break;
        };
        let mut opened = Vec::with_capacity(chunk.len());
        let mut open_emfile = false;

        for &pid_raw in chunk {
            let Some(pid) = RustixPid::from_raw(pid_raw) else {
                continue;
            };
            match pidfd_open(pid, PidfdFlags::empty()) {
                Ok(fd) => opened.push((pid_raw, fd)),
                Err(Errno::SRCH) => {}
                Err(Errno::MFILE | Errno::NFILE) => {
                    open_emfile = true;
                    break;
                }
                Err(error) => {
                    eprintln!("code-sandbox: pidfd_open({pid_raw}) failed: {error}");
                    pidfd_error = true;
                }
            }
        }

        if open_emfile {
            // Release all opened pidfds before retrying at half batch_limit from `idx` (zero skips).
            opened.clear();
            if batch_limit > 1 {
                batch_limit = (batch_limit / 2).max(1);
                continue;
            }
            if let Some(&pid_raw) = chunk.first() {
                eprintln!(
                    "code-sandbox: pidfd_open({pid_raw}) failed: EMFILE/ENFILE at batch_limit=1"
                );
            }
            pidfd_error = true;
            idx = idx.saturating_add(1);
            continue;
        }

        let (flush_err, verify_emfile) =
            flush_opened_wave(&mut opened, root_pid, root_starttime, exclude_roots, sig);
        if verify_emfile {
            if batch_limit > 1 {
                batch_limit = (batch_limit / 2).max(1);
                continue;
            }
            eprintln!("code-sandbox: lineage verification hit EMFILE/ENFILE at batch_limit=1");
            pidfd_error = true;
            idx = idx.saturating_add(1);
            continue;
        }
        if flush_err {
            pidfd_error = true;
        }
        idx = end;
    }
    pidfd_error
}

/// Tightly `SIGSTOP` every live non-stopped descendant (no sleep while unstopped PIDs exist)
/// so fork relays cannot outrun teardown.
#[cfg(target_os = "linux")]
fn quiesce_subtree(
    root_pid: i32,
    root_starttime: u64,
    exclude_roots: &HashSet<i32>,
) -> (HashSet<i32>, bool) {
    let mut seen = HashSet::new();
    let mut pidfd_error = false;
    for _ in 0..200 {
        let snap = snapshot_for_root(root_pid, root_starttime, exclude_roots);
        let desc = compute_descendants(&snap, root_pid, root_starttime, exclude_roots);
        if desc.is_empty() {
            break;
        }
        seen.extend(desc.iter().copied());
        let unstopped: Vec<i32> = desc
            .into_iter()
            .filter(|pid| {
                snap.get(pid)
                    .is_some_and(|info| !matches!(info.state, b'T' | b't' | b'Z' | b'X'))
            })
            .collect();
        if unstopped.is_empty() {
            break;
        }
        if signal_wave_safe(
            &unstopped,
            root_pid,
            root_starttime,
            exclude_roots,
            rustix::process::Signal::STOP,
        ) {
            pidfd_error = true;
            break;
        }
    }
    (seen, pidfd_error)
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
/// tight `SIGSTOP` quiesce + `SIGKILL` in a loop until `waitpid(-1, WNOHANG | __WALL)` returns
/// `ECHILD`. Returns `true` ONLY when `ECHILD` was reached without unexpected pidfd errors.
#[cfg(target_os = "linux")]
pub fn kill_subtree_until_echild(
    root_pid: i32,
    root_starttime: u64,
    harness_pid: Pid,
    harness_exited: &mut bool,
    harness_status: &mut Option<nix::sys::wait::WaitStatus>,
    grace: Duration,
) -> bool {
    use nix::sys::signal::{killpg, Signal as NixSignal};
    use rustix::process::Signal;

    let empty = HashSet::new();
    let mut pidfd_error = false;
    if !*harness_exited {
        let _ = killpg(harness_pid, NixSignal::SIGTERM);
    }
    let snap = snapshot_for_root(root_pid, root_starttime, &empty);
    let desc = compute_descendants(&snap, root_pid, root_starttime, &empty);
    if signal_wave_safe(&desc, root_pid, root_starttime, &empty, Signal::TERM) {
        pidfd_error = true;
    }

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
            return !pidfd_error;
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
        let (seen, q_err) = quiesce_subtree(root_pid, root_starttime, &empty);
        if q_err {
            pidfd_error = true;
        }
        let snap = snapshot_for_root(root_pid, root_starttime, &empty);
        let desc = compute_descendants(&snap, root_pid, root_starttime, &empty);
        let mut targets: Vec<i32> = seen.into_iter().collect();
        for pid in desc {
            if !targets.contains(&pid) {
                targets.push(pid);
            }
        }
        if signal_wave_safe(&targets, root_pid, root_starttime, &empty, Signal::KILL) {
            pidfd_error = true;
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
            return !pidfd_error;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if !*harness_exited {
        let _ = killpg(harness_pid, NixSignal::SIGKILL);
    }
    let (done, st) = reap_all_children(harness_pid);
    if let Some(s) = st {
        *harness_exited = true;
        *harness_status = Some(s);
    }
    done && !pidfd_error
}

#[cfg(not(target_os = "linux"))]
pub fn kill_subtree_until_echild(
    _root_pid: i32,
    _root_starttime: u64,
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

/// Outcome of a single non-sleeping supervisor orphan-sweep pass.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SweepPassOutcome {
    pub has_more: bool,
    pub pidfd_error: bool,
}

/// Run ONE non-sleeping pass of the supervisor-level orphan sweep: quiesce + `SIGKILL` every
/// descendant of `supervisor_pid` outside `active_reapers`, and reap direct non-active zombies.
/// Propagates `pidfd_error` fail-closed instead of silently discarding unexpected errors.
#[cfg(target_os = "linux")]
pub fn sweep_orphaned_pass(
    supervisor_pid: i32,
    supervisor_starttime: u64,
    active_reapers: &HashSet<i32>,
) -> SweepPassOutcome {
    use nix::sys::wait::{waitpid, WaitPidFlag};
    use rustix::process::Signal;

    let (seen, q_err) = quiesce_subtree(supervisor_pid, supervisor_starttime, active_reapers);
    let snap = snapshot_for_root(supervisor_pid, supervisor_starttime, active_reapers);
    let desc = compute_descendants(&snap, supervisor_pid, supervisor_starttime, active_reapers);
    if desc.is_empty() && seen.is_empty() {
        if q_err {
            eprintln!(
                "code-sandbox: supervisor orphan sweep encountered pidfd error during quiesce"
            );
        }
        return SweepPassOutcome {
            has_more: q_err,
            pidfd_error: q_err,
        };
    }
    let mut targets: Vec<i32> = seen.into_iter().collect();
    for pid in desc {
        if !targets.contains(&pid) {
            targets.push(pid);
        }
    }
    let k_err = signal_wave_safe(
        &targets,
        supervisor_pid,
        supervisor_starttime,
        active_reapers,
        Signal::KILL,
    );
    let pidfd_error = q_err || k_err;
    if pidfd_error {
        eprintln!("code-sandbox: supervisor orphan sweep encountered pidfd error");
    }
    // Reap ONLY direct orphans whose PPID is supervisor_pid, starttime >= supervisor_starttime,
    // and PID is NOT in active_reapers (never waitpid(-1) which would steal active Tokio children).
    for &pid in &targets {
        if !active_reapers.contains(&pid)
            && read_proc_info(pid)
                .is_some_and(|i| i.ppid == supervisor_pid && i.starttime >= supervisor_starttime)
        {
            let _ = waitpid(
                Pid::from_raw(pid),
                Some(WaitPidFlag::WNOHANG | WaitPidFlag::__WALL),
            );
        }
    }
    let after = snapshot_for_root(supervisor_pid, supervisor_starttime, active_reapers);
    let remaining =
        !compute_descendants(&after, supervisor_pid, supervisor_starttime, active_reapers)
            .is_empty();
    SweepPassOutcome {
        has_more: remaining || pidfd_error,
        pidfd_error,
    }
}

#[cfg(not(target_os = "linux"))]
pub fn sweep_orphaned_pass(
    _supervisor_pid: i32,
    _supervisor_starttime: u64,
    _active_reapers: &HashSet<i32>,
) -> SweepPassOutcome {
    SweepPassOutcome::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starttime_monotonicity_rejects_recycled_intermediate_ancestor() {
        // Root (pid 100, start 10) -> recycled M (pid 200, start 500) -> sibling B (pid 300, start 200).
        // Because B started BEFORE recycled M (200 < 500), B cannot be a true descendant of M.
        let mut snap = HashMap::new();
        snap.insert(
            200,
            ProcInfo {
                ppid: 100,
                starttime: 500,
                state: b'S',
            },
        );
        snap.insert(
            300,
            ProcInfo {
                ppid: 200,
                starttime: 200,
                state: b'S',
            },
        );
        // True child C (pid 301, start 600) started AFTER M (600 >= 500).
        snap.insert(
            301,
            ProcInfo {
                ppid: 200,
                starttime: 600,
                state: b'S',
            },
        );
        let empty = HashSet::new();
        let mut desc = compute_descendants(&snap, 100, 10, &empty);
        desc.sort_unstable();
        assert_eq!(desc, vec![200, 301]);
    }

    #[test]
    fn exclude_roots_isolates_sibling_subtrees_and_handles_deep_chains() {
        let mut snap = HashMap::new();
        // Sibling reaper (pid 50) + its child (pid 51) must be excluded.
        snap.insert(
            50,
            ProcInfo {
                ppid: 10,
                starttime: 20,
                state: b'S',
            },
        );
        snap.insert(
            51,
            ProcInfo {
                ppid: 50,
                starttime: 25,
                state: b'S',
            },
        );
        // Deep 450-node orphan chain under root 10.
        for i in 0..450_i32 {
            let pid = 1000 + i;
            let ppid = if i == 0 { 10 } else { pid - 1 };
            snap.insert(
                pid,
                ProcInfo {
                    ppid,
                    starttime: 30 + u64::try_from(i).unwrap_or(0),
                    state: b'S',
                },
            );
        }
        let exclude = HashSet::from([50]);
        let desc = compute_descendants(&snap, 10, 15, &exclude);
        assert_eq!(desc.len(), 450);
        assert!(!desc.contains(&50));
        assert!(!desc.contains(&51));
    }
}
