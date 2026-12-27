#!/usr/bin/env python3
"""proc-watchdog: SIGKILL a single runaway TEST process on the build host (run from cron every 2 minutes).

A process is a candidate only if it looks like a test process (node, cargo-nextest / nextest, cargo, a cargo test
binary under target/*/deps/, playwright/vitest/jest workers) AND is not on the never-kill list (llama / inference
servers, the GitHub runner agent itself, pcrun's own wrappers, cron, ssh, shells, systemd, this script and its
ancestors). A candidate whose RSS stays above THRESH_MB for WINDOW_S seconds is killed with SIGKILL, logged, and one
line is queued for the Overseer inbox.

Usage: proc-watchdog.py [--dry] [--once]
  --dry   report what would be killed (log + stdout), kill nothing, queue nothing
  --once  do not wait out the WINDOW_S confirmation (used by tests together with WINDOW_S=0)
Environment (defaults in brackets):
  THRESH_MB [16384]       single-process RSS limit in MiB
  GROUP_THRESH_MB [24576] total RSS limit in MiB for a pcrun-*.scope cgroup or multi-process cwd group
  WINDOW_S [60]           seconds the process/group must stay over the limit
  WATCHDOG_LOGDIR [$HOME/buildhost-logs]          watchdog.log, state, outbox live here
  WATCHDOG_CGROUP_ROOT [/sys/fs/cgroup]           cgroup v2 root to inspect pcrun-*.scope dirs
  WATCHDOG_LABEL ["Buildhost watchdog"]           text in the inbox line before "-> Overseer"
  WATCHDOG_MATCH_EXTRA []   extra regex (against comm + cmdline) that also marks a candidate (tests use it)
  WATCHDOG_CMD_FILTER []    optional regex; when set, only processes whose cmdline matches are candidates (test isolation)
  WATCHDOG_INBOX_CMD []     command that receives the inbox line on stdin (default: queue in the outbox file only)
Inbox: the build host cannot open connections to the agent host (egress filter), so the line is appended to
  $WATCHDOG_LOGDIR/inbox-outbox.txt and the agent host pulls it (tools/buildhost/pull-outbox.sh) into its inbox.md.
"""
import os, re, signal, subprocess, sys, time

THRESH_MB = int(os.environ.get("THRESH_MB", "16384"))
GROUP_THRESH_MB = int(os.environ.get("GROUP_THRESH_MB", "24576"))
WINDOW_S = int(os.environ.get("WINDOW_S", "60"))
LOGDIR = os.environ.get("WATCHDOG_LOGDIR", os.path.expanduser("~/buildhost-logs"))
CGROUP_ROOT = os.environ.get("WATCHDOG_CGROUP_ROOT", "/sys/fs/cgroup")
LABEL = os.environ.get("WATCHDOG_LABEL", "Buildhost watchdog")
EXTRA = os.environ.get("WATCHDOG_MATCH_EXTRA", "")
CMD_FILTER = os.environ.get("WATCHDOG_CMD_FILTER", "")
CMD_FILTER_RE = re.compile(CMD_FILTER) if CMD_FILTER else None
INBOX_CMD = os.environ.get("WATCHDOG_INBOX_CMD", "")
DRY = "--dry" in sys.argv

# what counts as a test or build process: executable base name, or exe path of a cargo test binary
COMM_OK = re.compile(
    r"^(node|nodejs|cargo-nextest|nextest|cargo|npm|npx|vitest|jest|playwright|"
    r"chrome-headless|chrome-headless-shell|chrome|chromium|rustc|cc1plus|mold|lld|ld\.lld)$"
)
EXE_OK = re.compile(r"/target/[^/]+(/[^/]+)?/deps/[^/]+$")
# never killed, whatever they look like: matched against comm, the exe base name and argv[0] (NOT the whole command
# line, so a test under a path that happens to contain one of these words is still covered)
NEVER = re.compile(r"llama|ollama|vllm|lemonade|whisper|Runner\.|runsvc|dotnet|pcrun|^cron|^crond|^sshd?$|"
                   r"^systemd|dockerd|containerd|vmmem|^init$|explorer|Xorg|Xwayland|gnome|plasma|"
                   r"proc-watchdog|autoprune|^flock$|^timeout$|^memcap", re.I)
# Processes whose presence inside a pcrun-*.scope protects the entire scope from group kill.
# Intentionally omits wrapper utilities (timeout, flock, memcap) that always sit at the top of a pcrun scope.
NEVER_SCOPE = re.compile(r"llama|ollama|vllm|lemonade|whisper|Runner\.|runsvc|dotnet|^cron|^crond|^sshd?$|"
                         r"^systemd|dockerd|containerd|vmmem|Xorg|Xwayland|gnome|plasma|"
                         r"proc-watchdog|autoprune", re.I)
SHELLS = {"bash", "sh", "dash", "zsh"}
EXCLUDED_CWDS = {
    "",
    "?",
    "/",
    "/tmp",
    "/var/tmp",
    "/cache",
    os.path.normpath(os.path.expanduser("~")),
    os.path.realpath(os.path.expanduser("~")),
}


def read(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except OSError:
        return b""


def proc_info(pid):
    st = read(f"/proc/{pid}/stat").decode("utf-8", "replace")
    if not st:
        return None
    rp = st.rfind(")")
    comm = st[st.find("(") + 1:rp]
    fields = st[rp + 2:].split()
    try:
        ppid = int(fields[1]); start = int(fields[19])
    except (IndexError, ValueError):
        return None
    rss_kb = 0
    rss_anon_kb = None
    for line in read(f"/proc/{pid}/status").decode("utf-8", "replace").splitlines():
        if line.startswith("VmRSS:"):
            rss_kb = int(line.split()[1])
        elif line.startswith("RssAnon:"):
            rss_anon_kb = int(line.split()[1])
    cmd = read(f"/proc/{pid}/cmdline").replace(b"\0", b" ").decode("utf-8", "replace").strip()
    try:
        exe = os.readlink(f"/proc/{pid}/exe")
    except OSError:
        exe = ""
    try:
        cwd = os.readlink(f"/proc/{pid}/cwd")
    except OSError:
        cwd = "?"
    rss_mb = rss_kb // 1024
    anon_mb = (rss_anon_kb // 1024) if rss_anon_kb is not None else rss_mb
    return dict(pid=pid, comm=comm, ppid=ppid, start=start, rss_mb=rss_mb, anon_mb=anon_mb, cmd=cmd, exe=exe, cwd=cwd)


def ancestors(pid):
    out = set()
    while pid > 1:
        out.add(pid)
        info = proc_info(pid)
        if not info:
            break
        pid = info["ppid"]
    return out


def is_never(p, pattern=NEVER):
    argv0 = os.path.basename(p["cmd"].split(" ", 1)[0]) if p["cmd"] else ""
    return any(pattern.search(x) for x in (p["comm"], os.path.basename(p["exe"]), argv0))


def is_candidate(p):
    if CMD_FILTER_RE and not CMD_FILTER_RE.search(p["cmd"]):
        return False
    hay = p["comm"] + " " + p["cmd"][:300] + " " + p["exe"]
    if is_never(p):
        return False
    if p["comm"] in SHELLS:
        return False
    if COMM_OK.match(p["comm"]) or EXE_OK.search(p["exe"]):
        return True
    return bool(EXTRA and re.search(EXTRA, hay))


def scan_all(skip):
    procs = {}
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        pid = int(name)
        if pid in skip:
            continue
        p = proc_info(pid)
        if p:
            procs[pid] = p
    return procs


def scan(procs):
    return {(p["pid"], p["start"]): p for p in procs.values() if p["rss_mb"] > THRESH_MB and is_candidate(p)}


def read_cgroup_anon_mb(scope_dir):
    stat = read(os.path.join(scope_dir, "memory.stat")).decode("utf-8", "replace")
    for line in stat.splitlines():
        parts = line.split()
        if len(parts) == 2 and parts[0] == "anon":
            try:
                return int(parts[1]) // (1024 * 1024)
            except ValueError:
                return None
    return None


def scan_groups(procs, skip=()):
    """Find pcrun-*.scope cgroups or multi-process unscoped cwd groups exceeding GROUP_THRESH_MB."""
    groups = {}
    if GROUP_THRESH_MB <= 0:
        return groups

    # 1. Per-pcrun-*.scope cgroup check (uses memory.stat anon when available, never page cache).
    # Track ALL PIDs seen in any pcrun-*.scope so pass 2 (by_cwd) never bypasses scope protections.
    scoped_pids = set()
    if CGROUP_ROOT and os.path.isdir(CGROUP_ROOT):
        for root, dirs, _ in os.walk(CGROUP_ROOT):
            for d in list(dirs):
                if not (d.startswith("pcrun-") and d.endswith(".scope")):
                    continue
                scope_dir = os.path.join(root, d)
                raw_pids = read(os.path.join(scope_dir, "cgroup.procs")).decode("utf-8", "replace").split()
                members = []
                blocked = False
                for s in raw_pids:
                    if not s.isdigit():
                        continue
                    spid = int(s)
                    scoped_pids.add(spid)
                    if spid in skip:
                        continue
                    p = procs.get(spid)
                    if not p:
                        # Handle a process that started inside the scope after scan_all().
                        p = proc_info(spid)
                        if not p:
                            continue
                    if is_never(p, NEVER_SCOPE):
                        blocked = True
                        continue
                    if not blocked and is_candidate(p):
                        members.append(p)
                if blocked or not members:
                    continue
                anon_mb = read_cgroup_anon_mb(scope_dir)
                total_mb = anon_mb if anon_mb is not None else sum(p["anon_mb"] for p in members)
                if total_mb > GROUP_THRESH_MB:
                    key = ("scope", d)
                    groups[key] = dict(
                        kind="scope",
                        label=f"scope={d}",
                        short=d,
                        total_mb=total_mb,
                        members={(p["pid"], p["start"]): p for p in members},
                    )

    # 2. Multi-process unscoped candidate trees grouped by cwd (catches escaped Chrome/node worker pools).
    # Uses RssAnon (not VmRSS) to avoid double-counting shared read-only mappings or page cache.
    protected_cwds = set()
    for p in procs.values():
        if p["pid"] in scoped_pids:
            continue
        if is_never(p, NEVER_SCOPE):
            cwd = os.path.normpath(p["cwd"]) if p["cwd"] and p["cwd"] != "?" else p["cwd"]
            if cwd not in EXCLUDED_CWDS:
                protected_cwds.add(cwd)

    by_cwd = {}
    for p in procs.values():
        if p["pid"] in scoped_pids or not is_candidate(p):
            continue
        cwd = os.path.normpath(p["cwd"]) if p["cwd"] and p["cwd"] != "?" else p["cwd"]
        if cwd in EXCLUDED_CWDS or cwd in protected_cwds:
            continue
        by_cwd.setdefault(cwd, []).append(p)
    for cwd, members in by_cwd.items():
        if len(members) < 2:
            continue
        total_mb = sum(p["anon_mb"] for p in members)
        if total_mb > GROUP_THRESH_MB:
            key = ("cwd", cwd)
            groups[key] = dict(
                kind="cwd",
                label=f"cwd={cwd}",
                short=f"cwd {cwd}",
                total_mb=total_mb,
                members={(p["pid"], p["start"]): p for p in members},
            )
    return groups


def log(line):
    os.makedirs(LOGDIR, exist_ok=True)
    with open(os.path.join(LOGDIR, "watchdog.log"), "a") as f:
        f.write(line + "\n")
    if DRY:
        print(line)


def utc():
    return time.strftime("%Y-%m-%dT%H:%MZ", time.gmtime())


def main():
    os.makedirs(LOGDIR, exist_ok=True)
    import fcntl
    lock = open(os.path.join(LOGDIR, ".watchdog.lock"), "w")
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        return 0  # a previous run is still confirming a candidate
    skip = ancestors(os.getpid())
    skip.add(os.getpid())
    procs1 = scan_all(skip)
    first = scan(procs1)
    first_groups = scan_groups(procs1, skip)
    if not first and not first_groups:
        return 0
    if WINDOW_S > 0 and "--once" not in sys.argv:
        time.sleep(WINDOW_S)
    procs2 = scan_all(skip)
    second = scan(procs2)
    second_groups = scan_groups(procs2, skip)
    killed_keys = set()

    def queue_inbox(line):
        with open(os.path.join(LOGDIR, "inbox-outbox.txt"), "a") as f:
            f.write(line + "\n")
        if INBOX_CMD:
            subprocess.run(INBOX_CMD, shell=True, input=line + "\n", text=True, timeout=30, check=False)

    for key, p in second.items():
        if key not in first:
            continue  # was not over the limit at the first look: not sustained
        rss_gb = p["rss_mb"] / 1024
        desc = f"pid={p['pid']} rss={rss_gb:.1f}GB cwd={p['cwd']} cmd={p['cmd'][:200]!r}"
        if DRY:
            log(f"{utc()} DRY would kill {desc}")
            killed_keys.add(key)
            continue
        try:
            os.kill(p["pid"], signal.SIGKILL)
        except OSError as e:
            log(f"{utc()} FAILED to kill {desc}: {e}")
            continue
        killed_keys.add(key)
        log(f"{utc()} KILLED {desc} (over {THRESH_MB} MiB for >= {WINDOW_S}s)")
        short = (p["comm"] if p["comm"] else "proc")
        queue_inbox(f"{utc()} {LABEL} -> Overseer: killed {short} {rss_gb:.0f} GB cwd {p['cwd']}")

    for gkey, grp in second_groups.items():
        if gkey not in first_groups:
            continue  # group was not over the limit at the first look: not sustained
        first_members = first_groups[gkey]["members"]
        if grp["kind"] == "cwd":
            targets = [
                (mk, mp) for mk, mp in sorted(grp["members"].items())
                if mk not in killed_keys and mk in first_members
            ]
            if len(targets) < 2:
                continue
            rem_mb = sum(mp["anon_mb"] for _, mp in targets)
        else:
            targets = [(mk, mp) for mk, mp in sorted(grp["members"].items()) if mk not in killed_keys]
            if not targets:
                continue
            killed_mb = sum(mp["anon_mb"] for mk, mp in grp["members"].items() if mk in killed_keys)
            rem_mb = grp["total_mb"] - killed_mb
        if rem_mb <= GROUP_THRESH_MB:
            continue
        total_gb = rem_mb / 1024
        pid_list = ",".join(str(mp["pid"]) for _, mp in targets)
        desc = f"{grp['label']} total={total_gb:.1f}GB pids=[{pid_list}]"
        if DRY:
            log(f"{utc()} DRY would kill group {desc}")
            for mk, _ in targets:
                killed_keys.add(mk)
            continue
        killed_count = 0
        for mk, mp in targets:
            try:
                os.kill(mp["pid"], signal.SIGKILL)
                killed_keys.add(mk)
                killed_count += 1
            except OSError as e:
                log(f"{utc()} FAILED to kill group member pid={mp['pid']} ({grp['label']}): {e}")
        if killed_count:
            log(f"{utc()} GROUP KILLED {desc} ({killed_count} procs; over {GROUP_THRESH_MB} MiB for >= {WINDOW_S}s)")
            queue_inbox(f"{utc()} {LABEL} -> Overseer: killed group {grp['short']} {total_gb:.0f} GB ({killed_count} procs)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
