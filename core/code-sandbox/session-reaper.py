#!/usr/bin/env python3
"""Per-task Linux subreaper for core/code-sandbox/supervisor.cjs (#4195).

Marks itself PR_SET_CHILD_SUBREAPER and PR_SET_DUMPABLE=0 before spawning the
coding harness in a fresh session. Any descendant — including `setsid` children
and double-forked daemons — stays rooted under this process; if an intermediate
parent exits, the kernel reparents the orphan here rather than to PID 1.

On SIGTERM/SIGINT/SIGHUP or when the harness leader exits, this reaper tears
down the entire descendant subtree using pidfd-verified signalling (SIGTERM
for grace_ms, then SIGSTOP + SIGKILL) until waitpid(-1, WNOHANG | __WALL)
returns ECHILD, proving no descendant survives.
"""

import ctypes
import errno
import os
import select
import signal
import subprocess
import sys
import time

PR_SET_DUMPABLE = 4
PR_SET_CHILD_SUBREAPER = 36
__WALL = 0x40000000


def _fail(msg: str) -> None:
    sys.stderr.write(f"code-sandbox-reaper: {msg}\n")
    sys.stderr.flush()
    os._exit(2)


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


def _read_ppid(pid: int):
    try:
        with open(f"/proc/{pid}/stat", "rb") as f:
            data = f.read()
    except OSError:
        return None
    rparen = data.rfind(b")")
    if rparen < 0:
        return None
    fields = data[rparen + 1 :].split()
    if len(fields) < 2:
        return None
    try:
        return int(fields[1])
    except ValueError:
        return None


def _is_descendant(pid: int, root_pid: int) -> bool:
    cur = pid
    seen = set()
    while cur > 1 and cur not in seen:
        seen.add(cur)
        ppid = _read_ppid(cur)
        if ppid is None:
            return False
        if ppid == root_pid:
            return True
        cur = ppid
    return False


def _descendants(root_pid: int):
    parents = {}
    try:
        entries = os.listdir("/proc")
    except OSError:
        return []
    for name in entries:
        if not name.isdigit():
            continue
        pid = int(name)
        if pid == root_pid:
            continue
        ppid = _read_ppid(pid)
        if ppid is not None:
            parents[pid] = ppid

    out = []
    for pid in parents:
        cur = pid
        seen = set()
        while cur in parents and cur not in seen:
            seen.add(cur)
            parent = parents[cur]
            if parent == root_pid:
                out.append(pid)
                break
            cur = parent
    return out


def _signal_pid_safe(pid: int, root_pid: int, sig: int) -> None:
    try:
        fd = os.pidfd_open(pid, 0)
    except OSError:
        return
    try:
        # Re-verify ancestry AFTER pinning the process instance with pidfd to
        # eliminate PID-reuse TOCTOU across concurrent sandbox sessions.
        if not _is_descendant(pid, root_pid):
            return
        try:
            signal.pidfd_send_signal(fd, sig)
        except OSError:
            pass
    finally:
        try:
            os.close(fd)
        except OSError:
            pass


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


def _teardown_subtree(my_pid: int, harness_pid: int, grace_ms: int, wake_r: int, state: dict) -> None:
    # Phase 1: graceful SIGTERM to harness group and all verified descendants.
    if not state["harness_exited"]:
        try:
            os.killpg(harness_pid, signal.SIGTERM)
        except OSError:
            pass
    for pid in _descendants(my_pid):
        _signal_pid_safe(pid, my_pid, signal.SIGTERM)

    deadline = time.monotonic() + (grace_ms / 1000.0)
    while True:
        if _reap_all(harness_pid, state):
            return
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        try:
            select.select([wake_r], [], [], min(0.01, remaining))
            _drain_pipe(wake_r)
        except OSError:
            time.sleep(min(0.01, remaining))

    # Phase 2: SIGSTOP (freeze fork loops) + SIGKILL until waitpid returns ECHILD.
    for _ in range(500):
        first = _descendants(my_pid)
        for pid in first:
            _signal_pid_safe(pid, my_pid, signal.SIGSTOP)
        second = _descendants(my_pid)
        targets = set(first) | set(second)
        for pid in targets:
            _signal_pid_safe(pid, my_pid, signal.SIGKILL)
        if not state["harness_exited"]:
            try:
                os.killpg(harness_pid, signal.SIGKILL)
            except OSError:
                pass
        if _reap_all(harness_pid, state):
            return
        time.sleep(0.01)


def _exit_code_from_status(status) -> int:
    if status is None:
        return 143
    if os.WIFEXITED(status):
        return os.WEXITSTATUS(status)
    if os.WIFSIGNALED(status):
        return 128 + os.WTERMSIG(status)
    return 1


def main() -> None:
    args = sys.argv[1:]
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

    my_pid = os.getpid()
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

    _teardown_subtree(my_pid, harness_pid, grace_ms, wake_r, state)
    # Reap via os._exit to avoid Python Popen.__del__ double-wait warnings.
    os._exit(_exit_code_from_status(state["harness_status"]))


if __name__ == "__main__":
    main()
