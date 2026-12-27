#!/usr/bin/env python3
"""Run every rs/ test target, one at a time under a time limit, on the build host (noevia#4015).

CI runs none of the rs/ cargo tests. Run this from a checkout under the pcrun work root:

    python3 tools/rs-test-sweep/sweep.py [--inbox <file>]

It builds every test target with --locked through pcrun, then runs each test binary on its own, writes a
pass / fail / timeout table and exits 1 on any failure that known-failures.txt does not list, or 2 when the
sweep could not finish. See README.md. Python 3 standard library only.
"""
import argparse
import datetime
import json
import os
import re
import secrets
import signal
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
# The workspace, and the vendored crate that builds alone with its own Cargo.lock.
WORKSPACES = (("rs", "rs/Cargo.toml"), ("ae-plan", "rs/vendor/ae-plan/Cargo.toml"))
MARK = "SWEEP "
DONE_FILE = ".rs-test-sweep-done"
GUARD_ENV = "NOEVIA_SWEEP_GUARD"
LIB_KINDS = ("lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro")
TAIL_LINES = 30
REFUSED = 75
TIMEOUT_EXIT = 124
METADATA_TIMEOUT = 300


# ---- on the build host -------------------------------------------------------------------------------------


def emit(**row):
    print(MARK + json.dumps(row), flush=True)


def kind_of(target):
    kind = target["kind"][0]
    return "lib" if kind in LIB_KINDS else kind


def _new_guard_token():
    return "sweep-%d-%s" % (os.getpid(), secrets.token_hex(6))


def _ancestors(pid):
    skip = {pid}
    cur = pid
    while cur > 1:
        try:
            with open("/proc/%d/stat" % cur, "rb") as f:
                st = f.read().decode("utf-8", "replace")
            rp = st.rfind(")")
            if rp < 0:
                break
            ppid = int(st[rp + 2 :].split()[1])
        except (OSError, IndexError, ValueError):
            break
        if ppid <= 1 or ppid in skip:
            break
        skip.add(ppid)
        cur = ppid
    return skip


def _find_guarded(token, skip):
    """Non-zombie PIDs carrying GUARD_ENV=token (catches escaped setsid grandchildren on Linux)."""
    if not token or not os.path.isdir("/proc"):
        return []
    needle = (GUARD_ENV + "=" + token).encode("utf-8")
    pids = []
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        pid = int(name)
        if pid in skip:
            continue
        try:
            with open("/proc/%d/environ" % pid, "rb") as f:
                entries = f.read().split(b"\x00")
            if needle not in entries:
                continue
            with open("/proc/%d/stat" % pid, "rb") as f:
                st = f.read().decode("utf-8", "replace")
            rp = st.rfind(")")
            if rp >= 0 and st[rp + 2 : rp + 3] == "Z":
                continue
            pids.append(pid)
        except OSError:
            continue
    return pids


def _kill_group(pgid, sig):
    try:
        os.killpg(pgid, sig)
    except (ProcessLookupError, PermissionError):
        pass


def _kill_guarded(token, grace=0.5):
    """Stop any surviving processes carrying GUARD_ENV=token (including setsid grandchildren). Returns leftover count."""
    if not token or not os.path.isdir("/proc"):
        return 0
    skip = _ancestors(os.getpid())
    pids = _find_guarded(token, skip)
    if not pids:
        return 0
    for pid in pids:
        try:
            os.kill(pid, signal.SIGTERM)
        except (ProcessLookupError, PermissionError):
            pass
    deadline = time.monotonic() + grace
    while time.monotonic() < deadline:
        if not _find_guarded(token, skip):
            return 0
        time.sleep(0.05)
    for pid in _find_guarded(token, skip):
        try:
            os.kill(pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
    time.sleep(0.05)
    return len(_find_guarded(token, skip))


def _pid_alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except PermissionError:
        return True
    except (ProcessLookupError, ValueError, OSError):
        return False


def format_done_header(run_id, pid=None, started=None):
    return "# run_id=%s pid=%d started=%d\n" % (
        run_id,
        os.getpid() if pid is None else pid,
        int(time.time()) if started is None else int(started),
    )


def parse_done_file(path):
    """Return (header_dict, set_of_target_ids) from DONE_FILE, ignoring # comment lines."""
    header, done = {}, set()
    with open(path) as f:
        for line in f:
            s = line.strip()
            if not s:
                continue
            if s.startswith("#"):
                if not header:
                    for part in s[1:].split():
                        if "=" in part:
                            k, v = part.split("=", 1)
                            header[k] = v
                continue
            done.add(s)
    return header, done


def write_done_file(path, run_id, rows):
    """Atomically write DONE_FILE with a run_id/pid header so SIGKILL leftovers can be detected."""
    parent = os.path.dirname(os.path.abspath(path)) or "."
    fd, tmp = tempfile.mkstemp(prefix=".rs-test-sweep-done-", dir=parent)
    try:
        with os.fdopen(fd, "w") as f:
            f.write(format_done_header(run_id))
            f.write("".join(tid + "\n" for tid in rows))
        os.replace(tmp, path)
    except Exception:
        if os.path.exists(tmp):
            os.remove(tmp)
        raise


def cleanup_stale_done_file(path):
    """Startup hygiene: remove a stale DONE_FILE left behind by a SIGKILLed or legacy run.
    Files whose recorded PID is still alive are left alone here; collect() generates a fresh
    run_id for each sweep and --inner validates run_id so PID reuse cannot poison a run."""
    if not os.path.exists(path):
        return False
    try:
        header, _ = parse_done_file(path)
    except OSError:
        return False
    pid_raw = header.get("pid")
    if pid_raw and pid_raw.isdigit() and _pid_alive(int(pid_raw)):
        return False
    reason = "missing header" if not header else ("dead pid %s" % pid_raw if pid_raw else "missing pid")
    try:
        os.remove(path)
        print("sweep: removed stale %s (%s)" % (path, reason), file=sys.stderr, flush=True)
        return True
    except OSError:
        return False


def cargo(args, root, timeout=None):
    """One cargo call: (exit code, stdout). Diagnostics go straight to stderr.
    Runs in its own session with GUARD_ENV so timeouts and escaped children are killed cleanly."""
    token = _new_guard_token()
    env = dict(os.environ)
    env[GUARD_ENV] = token
    proc = subprocess.Popen(
        [os.environ.get("CARGO", "cargo")] + args,
        cwd=root,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        text=True,
        start_new_session=True,
    )
    try:
        out, _ = proc.communicate(timeout=timeout)
        _kill_group(proc.pid, signal.SIGKILL)
        proc.wait()
        _kill_guarded(token)
        return proc.returncode, out
    except subprocess.TimeoutExpired:
        _kill_group(proc.pid, signal.SIGTERM)
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            pass
        _kill_group(proc.pid, signal.SIGKILL)
        leftover = _kill_guarded(token)
        try:
            out, _ = proc.communicate(timeout=2)
        except subprocess.TimeoutExpired:
            proc.stdout.close()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                pass
            out = ""
        msg = "sweep: cargo timed out after %.0fs" % timeout
        if leftover:
            msg += " (guard: left over %d)" % leftover
        print(msg, file=sys.stderr, flush=True)
        return TIMEOUT_EXIT, out or ""


def messages(text):
    for line in text.splitlines():
        if line.startswith("{"):
            try:
                yield json.loads(line)
            except ValueError:
                pass


class Workspace:
    """The test targets one manifest declares, and what building them produced."""

    def __init__(self, label, manifest, root, metadata_timeout=METADATA_TIMEOUT):
        self.label, self.manifest, self.root = label, manifest, root
        code, out = cargo(
            ["metadata", "--no-deps", "--locked", "--format-version", "1", "--manifest-path", manifest],
            root,
            timeout=metadata_timeout,
        )
        if code == TIMEOUT_EXIT:
            raise RuntimeError("cargo metadata timed out for " + manifest)
        if code != 0:
            raise RuntimeError("cargo metadata failed for " + manifest)
        meta = json.loads(out)
        self.target_dir = meta["target_directory"]
        self.packages = {p["id"]: p for p in meta["packages"]}
        self.targets = {}  # id -> (package, target)
        self.doctests = False
        for p in meta["packages"]:
            for t in p["targets"]:
                if t.get("doctest"):
                    self.doctests = True
                if t.get("test"):
                    self.targets["%s:%s:%s" % (p["name"], kind_of(t), t["name"])] = (p, t)
        self.exes, self.bins, self.out_dirs = {}, {}, {}

    def ids(self):
        return sorted(self.targets) + (["%s:doc:all" % self.label] if self.doctests else [])

    def take(self, out):
        for m in messages(out):
            if m.get("reason") == "build-script-executed":
                self.out_dirs[m["package_id"]] = m.get("out_dir")
            if m.get("reason") != "compiler-artifact" or not m.get("executable"):
                continue
            package = self.packages.get(m["package_id"])
            if package is None:
                continue
            kind = kind_of(m["target"])
            if m["profile"]["test"]:
                self.exes["%s:%s:%s" % (package["name"], kind, m["target"]["name"])] = m["executable"]
            elif kind == "bin":
                self.bins.setdefault(m["package_id"], {})[m["target"]["name"]] = m["executable"]

    def build(self, wanted, timeout=None, deadline=None):
        """Build workspace test targets and feature-gated extras within timeout/deadline.
        Returns 'ok', 'timeout', or 'budget'."""
        timeout_at = time.monotonic() + timeout if timeout is not None else None
        limits = [x for x in (timeout_at, deadline) if x is not None]
        build_deadline = min(limits) if limits else None
        limit_kind = "budget" if (deadline is not None and build_deadline == deadline) else "timeout"

        def remaining():
            return None if build_deadline is None else max(0.0, build_deadline - time.monotonic())

        common = ["--locked", "--manifest-path", self.manifest, "--message-format=json-render-diagnostics"]
        rem = remaining()
        if rem is not None and rem <= 0:
            return limit_kind
        code, out = cargo(["build", "--tests", "--workspace", "--keep-going"] + common, self.root, timeout=rem)
        self.take(out)
        if code == TIMEOUT_EXIT:
            return limit_kind
        # A target behind a feature the workspace build leaves off is built on its own, with it on.
        for tid in wanted:
            if tid in self.exes or tid not in self.targets:
                continue
            package, target = self.targets[tid]
            features = target.get("required-features")
            if not features:
                continue
            rem = remaining()
            if rem is not None and rem <= 0:
                return limit_kind
            kind = kind_of(target)
            pick = ["--lib"] if kind == "lib" else ["--" + kind, target["name"]]
            args = ["test", "--no-run", "-p", package["name"], "--features", ",".join(features)]
            code, out = cargo(args + pick + common, self.root, timeout=rem)
            self.take(out)
            if code == TIMEOUT_EXIT:
                return limit_kind
        return "ok"

    def env(self, package):
        env = dict(os.environ)
        env["CARGO_MANIFEST_DIR"] = os.path.dirname(package["manifest_path"])
        env["CARGO_MANIFEST_PATH"] = package["manifest_path"]
        env["CARGO_PKG_NAME"] = package["name"]
        env["CARGO_PKG_VERSION"] = package["version"]
        if self.out_dirs.get(package["id"]):
            env["OUT_DIR"] = self.out_dirs[package["id"]]
        for name, path in self.bins.get(package["id"], {}).items():
            env["CARGO_BIN_EXE_" + name] = path
        debug = os.path.join(self.target_dir, "debug")
        libs = [os.path.join(debug, "deps"), debug, sysroot_libs(), env.get("LD_LIBRARY_PATH")]
        env["LD_LIBRARY_PATH"] = os.pathsep.join(p for p in libs if p)
        return env


_SYSROOT = []


def sysroot_libs():
    if not _SYSROOT:
        try:
            out = subprocess.run(
                ["rustc", "--print", "target-libdir"], stdout=subprocess.PIPE, text=True
            ).stdout.strip()
        except OSError:
            out = ""
        _SYSROOT.append(out)
    return _SYSROOT[0]


def failed_tests(log):
    """The names libtest lists under its last `failures:` heading."""
    names, lines = [], log.splitlines()
    for i in range(len(lines) - 1, -1, -1):
        if lines[i] == "failures:":
            for line in lines[i + 1 :]:
                if not line.startswith("    "):
                    break
                names.append(line.strip())
            if names:
                break
    return names


def run_one(argv, cwd, env, limit):
    """One test binary under `limit` seconds. Its whole process group and any GUARD_ENV-tagged
    grandchildren (including setsid daemons) are killed afterwards."""
    start = time.monotonic()
    token = _new_guard_token()
    child_env = dict(env)
    child_env[GUARD_ENV] = token
    with tempfile.TemporaryFile() as log:
        proc = subprocess.Popen(
            argv,
            cwd=cwd,
            env=child_env,
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        try:
            status = "pass" if proc.wait(timeout=limit) == 0 else "fail"
        except subprocess.TimeoutExpired:
            status = "timeout"
        _kill_group(proc.pid, signal.SIGKILL)
        proc.wait()
        leftover = _kill_guarded(token)
        log.seek(0)
        text = log.read().decode("utf-8", "replace")
    row = {"status": status, "secs": round(time.monotonic() - start, 1)}
    if leftover:
        row["guard_leftover"] = leftover
        print("sweep: guard: left over %d" % leftover, file=sys.stderr, flush=True)
    if status != "pass":
        row["tests"] = failed_tests(text)
        row["tail"] = [line[:300] for line in text.splitlines()[-TAIL_LINES:]]
    return row


def inner(args):
    root, start = os.getcwd(), time.monotonic()
    deadline = start + args.budget
    done = set()
    if os.path.exists(DONE_FILE):
        header, parsed_done = parse_done_file(DONE_FILE)
        if args.run_id and header.get("run_id") != args.run_id:
            print(
                "sweep: ignoring stale %s (file run_id=%r, expected %r)"
                % (DONE_FILE, header.get("run_id"), args.run_id),
                file=sys.stderr,
                flush=True,
            )
        else:
            done = parsed_done
    workspaces = [Workspace(label, m, root) for label, m in WORKSPACES if os.path.exists(m)]
    emit(plan=[tid for w in workspaces for tid in w.ids()])
    for w in workspaces:
        left = [tid for tid in w.ids() if tid not in done]
        if not left:
            continue
        build_status = w.build(left, timeout=args.build_timeout, deadline=deadline)
        if build_status == "budget":
            return 0
        if build_status == "timeout":
            print(
                "sweep: build timed out after %ds for %s" % (args.build_timeout, w.label),
                flush=True,
            )
            return TIMEOUT_EXIT
        for tid in left:
            # Stop early enough for the last target to finish inside this run; the next run resumes here.
            if time.monotonic() + args.target_timeout > deadline:
                return 0
            if tid == "%s:doc:all" % w.label:
                argv = [os.environ.get("CARGO", "cargo"), "test", "--locked", "--manifest-path", w.manifest]
                row = run_one(
                    argv + ["--workspace", "--doc", "--no-fail-fast"], root, dict(os.environ), args.target_timeout
                )
            elif tid not in w.exes:
                row = {"status": "build-fail", "secs": 0}
            else:
                package = w.targets[tid][0]
                cwd = os.path.dirname(package["manifest_path"])
                row = run_one([w.exes[tid]], cwd, w.env(package), args.target_timeout)
            emit(id=tid, **row)
    emit(done=True)
    return 0


# ---- on the agent host -------------------------------------------------------------------------------------


def read_known(path):
    """`<target id> [<test name>]` per line. A bare id covers the whole target."""
    known = {}
    with open(path) as f:
        for line in f:
            parts = line.split("#", 1)[0].split()
            if not parts:
                continue
            if len(parts) == 1:
                known[parts[0]] = None
            elif known.get(parts[0], set()) is not None:
                known.setdefault(parts[0], set()).add(parts[1])
    return known


def judge(rows, known):
    """(regressions, known entries whose target now passes)."""
    regressions, fixed = [], []
    for tid, row in sorted(rows.items()):
        if row["status"] == "pass":
            if tid in known:
                fixed.append(tid)
            continue
        allowed = known.get(tid, set())
        tests = row.get("tests") or []
        if allowed is None or (row["status"] == "fail" and tests and set(tests) <= allowed):
            continue
        regressions.append(tid)
    return regressions, fixed


def call_pcrun(args, script):
    """The remote run through pcrun, waiting out refusals. (exit code, output) or (75, output)."""
    deadline = time.monotonic() + args.wait
    while True:
        done = subprocess.run(
            [args.pcrun, "--timeout", str(args.run_timeout), "--", script],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
        )
        if done.returncode != REFUSED or time.monotonic() >= deadline:
            return done.returncode, done.stdout
        time.sleep(args.retry)


def collect(args):
    """Runs until every planned target has a result: (plan, rows, problem)."""
    plan, rows = [], {}
    run_id = "%s-%d" % (secrets.token_hex(6), os.getpid())
    script = (
        "python3 tools/rs-test-sweep/sweep.py --inner --run-id %s --build-timeout %d "
        "--target-timeout %d --budget %d"
        % (
            run_id,
            args.build_timeout,
            args.target_timeout,
            max(args.run_timeout - 200, args.target_timeout),
        )
    )
    try:
        while True:
            write_done_file(DONE_FILE, run_id, rows)
            before = len(rows)
            code, out = call_pcrun(args, script)
            finished = False
            for line in out.splitlines():
                if not line.startswith(MARK):
                    continue
                row = json.loads(line[len(MARK) :])
                if "plan" in row:
                    plan = row["plan"]
                elif "done" in row:
                    finished = True
                else:
                    rows[row.pop("id")] = row
            if finished:
                return plan, rows, None
            if code == REFUSED:
                return plan, rows, "pcrun kept refusing the run"
            if len(rows) == before:
                last = " | ".join(out.strip().splitlines()[-5:])[:600]
                return plan, rows, "a run made no progress (exit %d): %s" % (code, last)
    finally:
        if os.path.exists(DONE_FILE):
            os.remove(DONE_FILE)


def report(plan, rows, regressions, fixed, problem, commit):
    count = lambda status: sum(1 for r in rows.values() if r["status"] == status)
    missing = [tid for tid in plan if tid not in rows]
    summary = "main %s: %d targets, %d pass, %d fail, %d timeout, %d build-fail" % (
        commit,
        len(plan),
        count("pass"),
        count("fail"),
        count("timeout"),
        count("build-fail"),
    )
    if missing:
        summary += ", %d not run" % len(missing)
    if problem:
        summary += "; INCOMPLETE: " + problem
    if regressions:
        summary += "; regressions: " + ", ".join(regressions[:8])
        if len(regressions) > 8:
            summary += " and %d more" % (len(regressions) - 8)
    elif not problem:
        summary += "; no regressions"
    if fixed:
        summary += "; now passing, remove from known-failures: " + ", ".join(fixed[:8])

    lines = [summary, "", "%-10s %8s  %s" % ("result", "seconds", "target")]
    order = {"build-fail": 0, "timeout": 1, "fail": 2, "pass": 3}
    for tid, row in sorted(rows.items(), key=lambda kv: (order.get(kv[1]["status"], 0), kv[0])):
        lines.append("%-10s %8.1f  %s" % (row["status"], row["secs"], tid))
    lines += ["%-10s %8s  %s" % ("not-run", "-", tid) for tid in missing]
    for tid, row in sorted(rows.items()):
        if row["status"] != "pass":
            lines += ["", "---- %s (%s)" % (tid, row["status"])]
            lines += ["  failed: " + name for name in row.get("tests", [])]
            lines += ["  | " + line for line in row.get("tail", [])]
    return summary, "\n".join(lines) + "\n"


def outer(args):
    root = subprocess.run(
        ["git", "rev-parse", "--show-toplevel"], stdout=subprocess.PIPE, text=True, check=True
    ).stdout.strip()
    os.chdir(root)
    commit = subprocess.run(
        ["git", "rev-parse", "--short=9", "HEAD"], stdout=subprocess.PIPE, text=True, check=True
    ).stdout.strip()
    cleanup_stale_done_file(DONE_FILE)
    known = read_known(args.known)
    plan, rows, problem = collect(args)
    if not problem and not plan:
        problem = "no test targets found"
    regressions, fixed = judge(rows, known)
    summary, text = report(plan, rows, regressions, fixed, problem, commit)
    now = datetime.datetime.now(datetime.timezone.utc)
    path = args.report or os.path.expanduser(
        "~/noevia-work/logs/rs-test-sweep/%s.txt" % now.strftime("%Y-%m-%dT%H%MZ")
    )
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "w") as f:
        f.write(text)
    print(text)
    if args.inbox:
        with open(args.inbox, "a") as f:
            f.write("%s rs-sweep -> %s; report %s\n" % (now.strftime("%Y-%m-%dT%H:%MZ"), summary, path))
    if problem or any(tid not in rows for tid in plan):
        return 2
    return 1 if regressions else 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--inner", action="store_true", help="(used on the build host)")
    parser.add_argument("--run-id", default=None, help="(used on the build host to validate DONE_FILE)")
    parser.add_argument("--budget", type=int, default=7000, help="(used on the build host)")
    parser.add_argument("--build-timeout", type=int, default=3600, help="seconds one workspace build step may take")
    parser.add_argument("--target-timeout", type=int, default=600, help="seconds one test target may run")
    parser.add_argument("--run-timeout", type=int, default=7200, help="seconds one pcrun run may take")
    parser.add_argument("--wait", type=int, default=7200, help="seconds to wait while pcrun refuses")
    parser.add_argument("--retry", type=int, default=120, help="seconds between refused tries")
    parser.add_argument("--pcrun", default=os.path.expanduser("~/bin/pcrun"))
    parser.add_argument("--known", default=os.path.join(HERE, "known-failures.txt"))
    parser.add_argument("--report", help="where to write the table (default: under ~/noevia-work/logs)")
    parser.add_argument("--inbox", help="append a one-line `rs-sweep ->` summary to this file")
    args = parser.parse_args(argv)
    return inner(args) if args.inner else outer(args)


if __name__ == "__main__":
    sys.exit(main())
