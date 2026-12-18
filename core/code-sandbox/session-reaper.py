#!/usr/bin/python3 -IS
"""Per-task Linux subreaper and supervisor orphan guardian (#4195).

Always launched with `python3 -I -S` (isolated mode, no site/usercustomize/.pth,
no cwd or writable dirs on sys.path).

Modes:
  1. Per-task subreaper (default):
       session-reaper.py [--grace-ms <N>] -- <command> [args...]
     Sets PR_SET_CHILD_SUBREAPER=1, PR_SET_DUMPABLE=0, probes pidfd_open +
     pidfd_send_signal (fail closed), spawns the harness in a fresh session,
     and tears down the entire descendant tree (including setsid children,
     double-forked daemons, and fork relays) via SIGSTOP quiesce + pidfd-verified
     SIGKILL until waitpid(-1, WNOHANG | __WALL) returns ECHILD. On hitting the
     teardown cap or unexpected pidfd failure, raises SIGABRT so the supervisor
     unconditionally sweeps.

  2. Node supervisor guardian (--supervise-node):
       session-reaper.py --supervise-node <node> <supervisor.cjs> [args...]
     Sets PR_SET_CHILD_SUBREAPER=1, PR_SET_DUMPABLE=0, probes pidfd, spawns the
     Node supervisor as its single legitimate child, forwards SIGTERM/SIGINT,
     and on SIGUSR1 or adopted-orphan SIGCHLD kills and reaps every orphan
     outside the Node supervisor subtree (zero leaked zombies).

  3. One-shot pidfd orphan sweep (--sweep):
       session-reaper.py --sweep --root-pid <pid> [--exclude <p1,p2,...>]
     Runs a multi-pass pidfd + starttime-verified SIGSTOP/SIGKILL sweep for
     orphans under <root-pid> outside <exclude> and prints targeted PIDs as JSON.
"""

import os
import sys


# Belt-and-braces sys.path hardening on top of `python3 -I -S`: keep only
# existing absolute, non-writable system stdlib paths.
def _sanitize_sys_path() -> None:
    safe = []
    euid = os.geteuid()
    for entry in sys.path:
        if not entry or not os.path.isabs(entry):
            continue
        try:
            st = os.stat(entry)
        except OSError:
            continue
        if st.st_mode & 0o022:
            continue
        if euid == 0:
            # Under uid 0 (e.g. unshare --user --map-root-user), host root-owned stdlib
            # dirs appear as uid 0 or overflowuid 65534 (still non-writable per 0o022 check).
            if st.st_uid not in (0, 65534):
                continue
        elif os.access(entry, os.W_OK):
            continue
        safe.append(entry)
    sys.path[:] = safe


_sanitize_sys_path()

import ctypes
import errno
import resource
import select
import signal
import subprocess
import time

PR_SET_DUMPABLE = 4
PR_SET_CHILD_SUBREAPER = 36
__WALL = 0x40000000
PIDFD_BATCH_SIZE = 64
FD_RESERVE = 8

try:
    _PROC_DIR_FD = os.open("/proc", os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
except OSError:
    _PROC_DIR_FD = -1


def _fail(msg: str) -> None:
    sys.stderr.write(f"code-sandbox-reaper: {msg}\n")
    sys.stderr.flush()
    os._exit(2)


def _probe_pidfd() -> None:
    try:
        fd = os.pidfd_open(os.getpid(), 0)
    except OSError as exc:
        _fail(f"pidfd_open unavailable: {exc}")
    try:
        signal.pidfd_send_signal(fd, 0)
    except OSError as exc:
        _fail(f"pidfd_send_signal unavailable: {exc}")
    finally:
        try:
            os.close(fd)
        except OSError:
            pass


def _enable_subreaper_and_shield() -> None:
    libc = ctypes.CDLL(None, use_errno=True)
    libc.prctl.argtypes = [
        ctypes.c_int,
        ctypes.c_ulong,
        ctypes.c_ulong,
        ctypes.c_ulong,
        ctypes.c_ulong,
    ]
    libc.prctl.restype = ctypes.c_int
    if libc.prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
        err = ctypes.get_errno()
        _fail(f"PR_SET_CHILD_SUBREAPER failed (errno {err})")
    if libc.prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) != 0:
        err = ctypes.get_errno()
        _fail(f"PR_SET_DUMPABLE failed (errno {err})")
    _probe_pidfd()


def _read_proc_info_checked(pid: int):
    """Return ((ppid, starttime, state) | None, emfile_hit) from /proc/<pid>/stat."""
    fd = -1
    try:
        if _PROC_DIR_FD >= 0:
            fd = os.open(f"{pid}/stat", os.O_RDONLY | os.O_CLOEXEC, dir_fd=_PROC_DIR_FD)
        else:
            fd = os.open(f"/proc/{pid}/stat", os.O_RDONLY | os.O_CLOEXEC)
        chunks = []
        while True:
            buf = os.read(fd, 4096)
            if not buf:
                break
            chunks.append(buf)
        data = b"".join(chunks)
    except OSError as exc:
        if exc.errno in (errno.EMFILE, errno.ENFILE):
            return (None, True)
        return (None, False)
    finally:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass
    rparen = data.rfind(b")")
    if rparen < 0:
        return (None, False)
    fields = data[rparen + 1 :].split()
    if len(fields) < 20:
        return (None, False)
    try:
        state = fields[0].decode("ascii", "replace")
        ppid = int(fields[1])
        starttime = int(fields[19])
        return ((ppid, starttime, state), False)
    except ValueError:
        return (None, False)


def _read_proc_info(pid: int):
    """Return (ppid, starttime, state) from /proc/<pid>/stat, or None."""
    info, _emfile = _read_proc_info_checked(pid)
    return info


def _direct_children_fast(pid: int):
    """Read direct children via /proc/<pid>/task/*/children (O(subtree) instead of O(host))."""
    task_dir = f"/proc/{pid}/task"
    try:
        tids = os.listdir(task_dir)
    except OSError:
        return None
    children = []
    saw_children_file = False
    for tid in tids:
        try:
            with open(f"{task_dir}/{tid}/children", "rb") as f:
                raw = f.read()
            saw_children_file = True
        except OSError:
            continue
        for tok in raw.split():
            try:
                children.append(int(tok))
            except ValueError:
                pass
    return children if saw_children_file else None


def _snapshot_subtree_fast(root_pid: int, root_starttime: int, exclude_roots: set):
    """O(subtree) BFS snapshot using /proc/<pid>/task/*/children; returns None if unsupported."""
    snap = {}
    first = _direct_children_fast(root_pid)
    if first is None:
        return None
    queue = []
    for cpid in first:
        if cpid > 1 and cpid != root_pid and cpid not in exclude_roots:
            queue.append((cpid, root_pid, root_starttime))
    while queue:
        pid, expected_parent, parent_start = queue.pop()
        if pid in snap or pid in exclude_roots:
            continue
        info = _read_proc_info(pid)
        if info is None:
            continue
        ppid, starttime, _state = info
        if starttime < parent_start:
            continue
        # Only trust edge if /proc/<pid>/stat confirms ancestry or parent already exited to root.
        if ppid != expected_parent and ppid != root_pid:
            continue
        snap[pid] = info
        kids = _direct_children_fast(pid)
        if kids:
            for kpid in kids:
                if kpid > 1 and kpid != root_pid and kpid not in exclude_roots and kpid not in snap:
                    queue.append((kpid, pid, starttime))
    return snap


def _snapshot_proc():
    snap = {}
    try:
        entries = os.listdir("/proc")
    except OSError:
        return snap
    for name in entries:
        if not name.isdigit():
            continue
        pid = int(name)
        info = _read_proc_info(pid)
        if info is not None:
            snap[pid] = info
    return snap


def _snapshot_for_root(root_pid: int, root_starttime: int, exclude_roots: set):
    fast = _snapshot_subtree_fast(root_pid, root_starttime, exclude_roots)
    if fast is not None:
        return fast
    return _snapshot_proc()


def _compute_descendants(snap: dict, root_pid: int, root_starttime: int, exclude_roots: set):
    """O(N) memoized ancestry walk enforcing child.starttime >= parent.starttime."""
    memo = {}
    visiting = set()

    def in_subtree(pid: int) -> bool:
        if pid in memo:
            return memo[pid]
        if pid <= 1 or pid == root_pid or pid in exclude_roots or pid in visiting:
            return False
        info = snap.get(pid)
        if info is None:
            return False
        ppid, starttime, _state = info
        if ppid in exclude_roots:
            memo[pid] = False
            return False
        if ppid == root_pid:
            ok = starttime >= root_starttime
            memo[pid] = ok
            return ok
        parent_info = snap.get(ppid)
        if parent_info is None:
            memo[pid] = False
            return False
        _p_ppid, p_starttime, _p_state = parent_info
        if starttime < p_starttime:
            memo[pid] = False
            return False
        visiting.add(pid)
        ok = in_subtree(ppid)
        visiting.discard(pid)
        memo[pid] = ok
        return ok

    out = []
    for pid in snap:
        if in_subtree(pid):
            out.append(pid)
    return out


def _read_lineage_subset(pids, snap_out: dict, root_pid: int, exclude_roots: set) -> bool:
    """Read /proc/<pid>/stat for pids and their ancestor chains into snap_out in O(N).

    Returns True if EMFILE/ENFILE prevented verifying lineage so callers retry at a smaller batch
    or fail closed instead of silently skipping targets.
    """
    stack = list(pids)
    while stack:
        pid = stack.pop()
        if pid <= 1 or pid == root_pid or pid in exclude_roots or pid in snap_out:
            continue
        info, emfile = _read_proc_info_checked(pid)
        if emfile:
            return True
        if info is None:
            continue
        snap_out[pid] = info
        ppid = info[0]
        if ppid > 1 and ppid != root_pid and ppid not in exclude_roots and ppid not in snap_out:
            stack.append(ppid)
    return False


def _compute_batch_limit() -> int:
    """Cap pidfd batch size to (free_fds - FD_RESERVE), clamped to [1, PIDFD_BATCH_SIZE]."""
    try:
        soft_limit, _hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    except (OSError, ValueError):
        return PIDFD_BATCH_SIZE
    if soft_limit <= 0:
        return PIDFD_BATCH_SIZE
    try:
        open_fds = len(os.listdir("/proc/self/fd"))
    except OSError as exc:
        if exc.errno in (errno.EMFILE, errno.ENFILE):
            return 1
        return min(PIDFD_BATCH_SIZE, max(1, soft_limit - FD_RESERVE))
    free_fds = max(0, soft_limit - open_fds)
    return max(1, min(PIDFD_BATCH_SIZE, free_fds - FD_RESERVE))


def _close_opened(opened) -> None:
    for _pid, fd in opened:
        try:
            os.close(fd)
        except OSError:
            pass
    opened.clear()


def _flush_opened_wave(opened, root_pid: int, root_starttime: int, exclude_roots: set, sig: int):
    """Verify lineage and signal opened pidfds; always closes all opened FDs.

    Returns (signaled_pids, pidfd_error, verify_emfile).
    """
    signaled = []
    pidfd_error = False
    try:
        if not opened:
            return (signaled, pidfd_error, False)
        verify_snap = {}
        emfile = _read_lineage_subset([p for p, _ in opened], verify_snap, root_pid, exclude_roots)
        if emfile:
            return ([], False, True)
        verified = set(_compute_descendants(verify_snap, root_pid, root_starttime, exclude_roots))
        for pid, fd in opened:
            if pid not in verified:
                continue
            try:
                signal.pidfd_send_signal(fd, sig)
                signaled.append(pid)
            except ProcessLookupError:
                continue
            except OSError as exc:
                if exc.errno == errno.ESRCH:
                    continue
                sys.stderr.write(f"code-sandbox-reaper: pidfd_send_signal({pid}, {sig}) failed: {exc}\n")
                sys.stderr.flush()
                pidfd_error = True
        return (signaled, pidfd_error, False)
    finally:
        _close_opened(opened)


def _signal_wave_safe(
    target_pids,
    root_pid: int,
    root_starttime: int,
    exclude_roots: set,
    sig: int,
):
    """Open pidfds with FD headroom (free_fds - FD_RESERVE), verify lineage, signal, close.

    On EMFILE/ENFILE during either pidfd_open or /proc lineage verification: immediately closes
    all opened pidfds, halves batch_limit (down to 1), and retries the unsignaled chunk from `i`
    without ever skipping a PID. If EMFILE still occurs at batch_limit == 1, fails closed with
    pidfd_error=True.
    """
    if not target_pids:
        return ([], False)
    ordered = sorted(set(target_pids))
    all_signaled = []
    pidfd_error = False
    batch_limit = _compute_batch_limit()

    i = 0
    while i < len(ordered):
        chunk = ordered[i : i + batch_limit]
        opened = []
        open_emfile = False
        try:
            for pid in chunk:
                try:
                    fd = os.pidfd_open(pid, 0)
                    opened.append((pid, fd))
                except ProcessLookupError:
                    continue
                except OSError as exc:
                    if exc.errno == errno.ESRCH:
                        continue
                    if exc.errno in (errno.EMFILE, errno.ENFILE):
                        open_emfile = True
                        break
                    sys.stderr.write(f"code-sandbox-reaper: pidfd_open({pid}) failed: {exc}\n")
                    sys.stderr.flush()
                    pidfd_error = True

            if open_emfile:
                _close_opened(opened)
                if batch_limit > 1:
                    batch_limit = max(1, batch_limit // 2)
                    continue
                sys.stderr.write(
                    f"code-sandbox-reaper: pidfd_open({chunk[0]}) failed: EMFILE/ENFILE at batch_limit=1\n"
                )
                sys.stderr.flush()
                pidfd_error = True
                i += 1
                continue

            sig_pids, flush_err, verify_emfile = _flush_opened_wave(
                opened, root_pid, root_starttime, exclude_roots, sig
            )
            if verify_emfile:
                if batch_limit > 1:
                    batch_limit = max(1, batch_limit // 2)
                    continue
                sys.stderr.write(
                    f"code-sandbox-reaper: lineage verification hit EMFILE/ENFILE at batch_limit=1\n"
                )
                sys.stderr.flush()
                pidfd_error = True
                i += 1
                continue

            all_signaled.extend(sig_pids)
            if flush_err:
                pidfd_error = True
            i += len(chunk)
        finally:
            _close_opened(opened)

    return (all_signaled, pidfd_error)


def _reap_all(harness_pid: int, state: dict) -> bool:
    """Reap all exited children/adopted descendants. Returns True on ECHILD."""
    while True:
        try:
            pid, status = os.waitpid(-1, os.WNOHANG | __WALL)
        except ChildProcessError as exc:
            if exc.errno == errno.ECHILD:
                state["harness_exited"] = True
                return True
            return False
        except OSError as exc:
            if exc.errno == errno.EINTR:
                continue
            if exc.errno == errno.ECHILD:
                state["harness_exited"] = True
                return True
            return False
        if pid == 0:
            return False
        if pid == harness_pid:
            state["harness_exited"] = True
            state["harness_status"] = status


def _drain_pipe(fd: int) -> None:
    while True:
        try:
            chunk = os.read(fd, 256)
            if not chunk:
                break
        except BlockingIOError:
            break
        except OSError:
            break


def _quiesce_subtree(root_pid: int, root_starttime: int, exclude_roots: set):
    """Tightly SIGSTOP live descendants (no sleep while unstopped PIDs exist) to defeat fork relays.

    Returns (all_descendants_seen, pidfd_error).
    """
    seen = set()
    pidfd_error = False
    for _ in range(200):
        snap = _snapshot_for_root(root_pid, root_starttime, exclude_roots)
        desc = _compute_descendants(snap, root_pid, root_starttime, exclude_roots)
        if not desc:
            break
        seen.update(desc)
        unstopped = [
            pid for pid in desc if snap[pid][2] not in ("T", "t", "Z", "X")
        ]
        if not unstopped:
            break
        _sig, err = _signal_wave_safe(
            unstopped, root_pid, root_starttime, exclude_roots, signal.SIGSTOP
        )
        if err:
            pidfd_error = True
            break
    return (seen, pidfd_error)


def _teardown_subtree(
    my_pid: int,
    my_starttime: int,
    harness_pid: int,
    grace_ms: int,
    wake_r: int,
    state: dict,
) -> bool:
    """Kill and reap the entire subtree. Returns True iff ECHILD was reached cleanly."""
    empty = set()
    pidfd_error = False

    # Phase 1: graceful SIGTERM to harness group and all verified descendants.
    if not state["harness_exited"]:
        try:
            os.killpg(harness_pid, signal.SIGTERM)
        except OSError:
            pass
    snap = _snapshot_for_root(my_pid, my_starttime, empty)
    desc = _compute_descendants(snap, my_pid, my_starttime, empty)
    _sig, err = _signal_wave_safe(desc, my_pid, my_starttime, empty, signal.SIGTERM)
    if err:
        pidfd_error = True

    deadline = time.monotonic() + (grace_ms / 1000.0)
    while True:
        if _reap_all(harness_pid, state):
            return not pidfd_error
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        try:
            select.select([wake_r], [], [], min(0.01, remaining))
            _drain_pipe(wake_r)
        except OSError:
            time.sleep(min(0.01, remaining))

    # Phase 2: tight SIGSTOP quiesce + pidfd-verified SIGKILL until kernel ECHILD.
    for _ in range(500):
        seen, q_err = _quiesce_subtree(my_pid, my_starttime, empty)
        if q_err:
            pidfd_error = True
        snap = _snapshot_for_root(my_pid, my_starttime, empty)
        desc = _compute_descendants(snap, my_pid, my_starttime, empty)
        targets = seen | set(desc)
        _sig, k_err = _signal_wave_safe(targets, my_pid, my_starttime, empty, signal.SIGKILL)
        if k_err:
            pidfd_error = True
        if not state["harness_exited"]:
            try:
                os.killpg(harness_pid, signal.SIGKILL)
            except OSError:
                pass
        if _reap_all(harness_pid, state):
            return not pidfd_error
        time.sleep(0.005)

    if not state["harness_exited"]:
        try:
            os.killpg(harness_pid, signal.SIGKILL)
        except OSError:
            pass
    return _reap_all(harness_pid, state) and not pidfd_error


def _has_non_excluded_direct_children(root_pid: int, exclude_roots: set) -> bool:
    children = _direct_children_fast(root_pid)
    if children is None:
        return False
    for child in children:
        if child > 1 and child != root_pid and child not in exclude_roots:
            return True
    return False


def _sweep_orphans(
    root_pid: int,
    root_starttime: int,
    exclude_roots: set,
    reap_direct: bool,
    stop_check=None,
):
    """Multi-pass pidfd + starttime-verified orphan sweep, optionally reaping direct zombies.

    Returns (sorted_targeted_pids, pidfd_error). Logs and propagates any unexpected
    non-ESRCH pidfd failure so callers fail closed.
    """
    targeted = set()
    pidfd_error = False
    for _ in range(200):
        if stop_check is not None and stop_check():
            break
        seen, q_err = _quiesce_subtree(root_pid, root_starttime, exclude_roots)
        if q_err:
            pidfd_error = True
        snap = _snapshot_for_root(root_pid, root_starttime, exclude_roots)
        desc = _compute_descendants(snap, root_pid, root_starttime, exclude_roots)
        if not desc and not seen:
            break
        targets = seen | set(desc)
        sig_pids, k_err = _signal_wave_safe(
            targets, root_pid, root_starttime, exclude_roots, signal.SIGKILL
        )
        if k_err:
            pidfd_error = True
        targeted.update(sig_pids)
        if reap_direct:
            for pid in list(targets):
                if pid in exclude_roots:
                    continue
                info = _read_proc_info(pid)
                if info is not None and info[0] == root_pid and info[1] >= root_starttime:
                    try:
                        os.waitpid(pid, os.WNOHANG | __WALL)
                    except OSError:
                        pass
        after_snap = _snapshot_for_root(root_pid, root_starttime, exclude_roots)
        remaining = _compute_descendants(after_snap, root_pid, root_starttime, exclude_roots)
        if not remaining:
            break
        if not reap_direct:
            live_remaining = [p for p in remaining if after_snap[p][2] not in ("Z", "X")]
            if not live_remaining:
                break
        if stop_check is not None and stop_check():
            break
        time.sleep(0.005)
    if pidfd_error:
        sys.stderr.write("code-sandbox-reaper: supervisor orphan sweep encountered pidfd error\n")
        sys.stderr.flush()
    return (sorted(targeted), pidfd_error)


def _abort_loud(msg: str) -> None:
    sys.stderr.write(f"code-sandbox-reaper: {msg}\n")
    sys.stderr.flush()
    try:
        signal.signal(signal.SIGABRT, signal.SIG_DFL)
    except OSError:
        pass
    os.kill(os.getpid(), signal.SIGABRT)
    os._exit(134)


def _exit_code_from_status(status) -> int:
    if status is None:
        return 143
    if os.WIFEXITED(status):
        return os.WEXITSTATUS(status)
    if os.WIFSIGNALED(status):
        return 128 + os.WTERMSIG(status)
    return 1


def _run_supervise_node(args) -> None:
    if not args:
        _fail("--supervise-node requires a command")
    _enable_subreaper_and_shield()
    my_pid = os.getpid()
    my_info = _read_proc_info(my_pid)
    if my_info is None:
        _fail("cannot read /proc/self/stat")
    my_starttime = my_info[1]

    wake_r, wake_w = os.pipe()
    os.set_blocking(wake_r, False)
    os.set_blocking(wake_w, False)
    os.set_inheritable(wake_r, False)
    os.set_inheritable(wake_w, False)

    flags = {"sweep": False, "forward_sig": None}

    def _on_chld(_signum, _frame):
        try:
            os.write(wake_w, b"c")
        except OSError:
            pass

    def _on_usr1(_signum, _frame):
        flags["sweep"] = True
        try:
            os.write(wake_w, b"u")
        except OSError:
            pass

    def _on_term(signum, _frame):
        flags["forward_sig"] = signum
        try:
            os.write(wake_w, b"t")
        except OSError:
            pass

    signal.signal(signal.SIGPIPE, signal.SIG_IGN)
    signal.signal(signal.SIGCHLD, _on_chld)
    signal.signal(signal.SIGUSR1, _on_usr1)
    signal.signal(signal.SIGTERM, _on_term)
    signal.signal(signal.SIGINT, _on_term)

    scrub_exact = {"GCONV_PATH", "LOCPATH", "NLSPATH", "HOSTALIASES", "RES_OPTIONS", "GETCONF_DIR"}
    scrub_prefixes = ("LD_", "NODE_", "PYTHON", "OPENSSL_", "SSL_")
    env = {
        k: v
        for k, v in os.environ.items()
        if k not in scrub_exact and not k.startswith(scrub_prefixes)
    }
    env["NOEVIA_SUPERVISOR_GUARDIAN"] = "1"
    env["NOEVIA_SUPERVISOR_GUARDIAN_PID"] = str(my_pid)
    try:
        proc = subprocess.Popen(args, env=env, close_fds=True)
    except OSError as exc:
        _fail(f"failed to exec node supervisor: {exc}")

    node_pid = proc.pid
    exclude = {node_pid}
    node_status = None
    node_exited = False
    last_usr1_sweep = 0.0
    usr1_cooldown = 0.05

    while not node_exited:
        saw_orphan = False
        while True:
            try:
                pid, status = os.waitpid(-1, os.WNOHANG | __WALL)
            except ChildProcessError:
                node_exited = True
                break
            except OSError as exc:
                if exc.errno == errno.EINTR:
                    continue
                break
            if pid == 0:
                break
            if pid == node_pid:
                node_exited = True
                node_status = status
            else:
                saw_orphan = True

        if node_exited:
            break

        if flags["forward_sig"] is not None:
            sig = flags["forward_sig"]
            flags["forward_sig"] = None
            try:
                os.kill(node_pid, sig)
            except OSError:
                pass

        # Defense-in-depth: even if SIGUSR1 was never sent or was delayed, any direct
        # child adopted by this subreaper other than node_pid triggers an immediate sweep.
        has_adopted = saw_orphan or _has_non_excluded_direct_children(my_pid, exclude)
        now = time.monotonic()
        should_sweep = has_adopted
        select_timeout = 0.25
        if has_adopted:
            flags["sweep"] = False
            last_usr1_sweep = now
        elif flags["sweep"]:
            elapsed = now - last_usr1_sweep
            if elapsed >= usr1_cooldown:
                should_sweep = True
                flags["sweep"] = False
                last_usr1_sweep = now
            else:
                # Defer instead of discarding pending SIGUSR1 (critical when CONFIG_PROC_CHILDREN is absent).
                select_timeout = min(0.25, max(0.005, usr1_cooldown - elapsed))

        if should_sweep:
            _targeted, sweep_err = _sweep_orphans(
                my_pid,
                my_starttime,
                exclude,
                reap_direct=True,
                stop_check=lambda: flags["forward_sig"] is not None,
            )
            if sweep_err:
                # Re-arm for retry on the next tick instead of silently dropping errors.
                flags["sweep"] = True

        try:
            select.select([wake_r], [], [], select_timeout)
            _drain_pipe(wake_r)
        except OSError:
            pass

    state = {"harness_exited": True, "harness_status": node_status}
    _teardown_subtree(my_pid, my_starttime, node_pid, 1000, wake_r, state)
    os._exit(_exit_code_from_status(node_status))


def _run_sweep(args) -> None:
    _probe_pidfd()
    root_pid = None
    exclude_roots = {os.getpid()}
    i = 0
    while i < len(args):
        if args[i] == "--root-pid" and i + 1 < len(args):
            try:
                root_pid = int(args[i + 1])
            except ValueError:
                _fail("invalid --root-pid")
            i += 2
        elif args[i] == "--exclude" and i + 1 < len(args):
            for tok in args[i + 1].split(","):
                tok = tok.strip()
                if tok:
                    try:
                        exclude_roots.add(int(tok))
                    except ValueError:
                        _fail("invalid --exclude")
            i += 2
        else:
            _fail(f"unknown --sweep arg: {args[i]}")
    if root_pid is None or root_pid < 1:
        _fail("--root-pid is required")
    root_info = _read_proc_info(root_pid)
    if root_info is None:
        sys.stdout.write("[]\n")
        sys.stdout.flush()
        os._exit(0)
    targeted, pidfd_error = _sweep_orphans(
        root_pid, root_info[1], exclude_roots, reap_direct=False
    )
    sys.stdout.write("[" + ",".join(str(p) for p in targeted) + "]\n")
    sys.stdout.flush()
    os._exit(2 if pidfd_error else 0)


def main() -> None:
    args = sys.argv[1:]
    if args and args[0] == "--supervise-node":
        _run_supervise_node(args[1:])
        return
    if args and args[0] == "--sweep":
        _run_sweep(args[1:])
        return

    grace_ms = 5000
    if len(args) >= 2 and args[0] == "--grace-ms":
        try:
            grace_ms = max(0, int(args[1]))
        except ValueError:
            _fail("invalid --grace-ms")
        args = args[2:]
    if args and args[0] == "--":
        args = args[1:]
    if not args:
        _fail("harness command is required")

    _enable_subreaper_and_shield()
    my_pid = os.getpid()
    my_info = _read_proc_info(my_pid)
    if my_info is None:
        _fail("cannot read /proc/self/stat")
    my_starttime = my_info[1]

    wake_r, wake_w = os.pipe()
    os.set_blocking(wake_r, False)
    os.set_blocking(wake_w, False)
    os.set_inheritable(wake_r, False)
    os.set_inheritable(wake_w, False)

    stop_requested = [False]

    def _wake(_signum, _frame):
        try:
            os.write(wake_w, b"x")
        except OSError:
            pass

    def _on_stop(_signum, _frame):
        stop_requested[0] = True
        try:
            os.write(wake_w, b"s")
        except OSError:
            pass

    signal.signal(signal.SIGPIPE, signal.SIG_IGN)
    signal.signal(signal.SIGCHLD, _wake)
    signal.signal(signal.SIGTERM, _on_stop)
    signal.signal(signal.SIGINT, _on_stop)
    signal.signal(signal.SIGHUP, _on_stop)

    try:
        proc = subprocess.Popen(args, start_new_session=True, close_fds=True)
    except OSError as exc:
        _fail(f"failed to exec harness: {exc}")

    harness_pid = proc.pid
    # Release our references to stdin/stdout so this reaper never holds the
    # harness pipes open after the harness and its descendants exit.
    try:
        devnull = os.open(os.devnull, os.O_RDWR)
        os.dup2(devnull, 0)
        os.dup2(devnull, 1)
        if devnull > 2:
            os.close(devnull)
    except OSError:
        pass

    state = {"harness_exited": False, "harness_status": None}

    while not stop_requested[0] and not state["harness_exited"]:
        if _reap_all(harness_pid, state):
            break
        if state["harness_exited"] or stop_requested[0]:
            break
        try:
            select.select([wake_r], [], [], 0.1)
            _drain_pipe(wake_r)
        except OSError:
            pass

    clean = _teardown_subtree(my_pid, my_starttime, harness_pid, grace_ms, wake_r, state)
    if not clean:
        _abort_loud("subtree teardown did not reach clean ECHILD; escalating to supervisor sweep")
    os._exit(_exit_code_from_status(state["harness_status"]))


if __name__ == "__main__":
    main()
