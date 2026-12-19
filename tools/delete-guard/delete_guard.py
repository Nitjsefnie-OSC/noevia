#!/usr/bin/env python3
"""delete-guard: refuse destructive deletes of guarded data unless the owner approved that exact path and size.

Written after the 2026-12-11 incident: an agent ran `rm -rf <share>/*` behind a guard that looked at `docker ps
{{.Mounts}}` (which shows no bind sources), and wiped the only copy of a model archive that a running container had
mounted. Nothing here is clever; it is a set of boring checks every agent delete tool shares:

  1. Resolve what the path REALLY is: realpath of the RAW argument (so `..` goes through symlinks), device:inode, and
     every alias of an Unraid user-share path (/mnt/user/<x>, /mnt/user0/<x>, /mnt/<pool>/<x>, /mnt/diskN/<x>).
  2. Refuse anything that is, contains or sits inside a bind source of ANY container (running or stopped, plus named
     volumes bound to a host directory), read with `docker inspect`, never from `docker ps` text.
  3. Refuse anything that is, contains or sits under a directory holding a README.PROTECTED marker.
  4. Refuse anything under a guarded root (default: ai-models, noevia-backups, backups, archive, and everything under
     /mnt and /srv) that is not listed in an owner approval list with its size, sole_copy=no, a host, an expiry, and a
     current size no bigger than the owner was shown. The list must be signed (ssh-keygen -Y) or root-owned.
  5. Expand globs and check every match. ONE refusal refuses the whole command. Static mode (no machine to look at)
     refuses every glob and every guarded path.
  6. A command is only judged on the machine it runs on: `ssh other rm ...` is checked statically unless the guard
     was told that machine (--host / --host-alias).

Python 3 standard library only. Same code runs locally or against another host over ssh (--host): the probes are the
only part that touches the machine, and they are read-only. A probe that cannot look (ssh failure, du failure, docker
present but unreadable) is ALWAYS a refusal, and in hook mode every failure exits 2.
"""
from __future__ import annotations

import argparse
import bisect
import filecmp
import json
import os
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import urllib.parse
from dataclasses import dataclass, field
from datetime import datetime, timezone

MARKER = 'README.PROTECTED'
DELETE_VERBS = {'rm', 'unlink', 'rmdir', 'shred', 'rimraf'}
SHELL_WORDS = {'sh', 'bash', 'zsh', 'dash', 'ash', 'ksh'}
# Words whose presence earlier in a simple command means a later `rm`/`mv` is an ARGUMENT, not a file delete
# (git rm, docker rm, echo rm ...): relative targets are then ignored. Absolute targets are always checked.
NON_DELETE_CONTEXT = {'git', 'docker', 'podman', 'npm', 'pnpm', 'yarn', 'pip', 'pip3', 'cargo', 'brew', 'apt', 'apt-get',
                      'kubectl', 'helm', 'echo', 'printf', 'grep', 'egrep', 'rg', 'ls', 'cat', 'man', 'which', 'type',
                      'sed', 'awk', 'head', 'tail', 'less', 'diff', 'test', '[', 'vim', 'nano', 'code', 'gh'}
USERSHARE_SKIP = {'user', 'user0', 'disks', 'remotes', 'addons', 'rootshare'}
GLOB_CHARS = set('*?[')
SAFE_PATH = re.compile(r'^[A-Za-z0-9_@%+=:,.~/*?\[\]\- ]+$')
BRACE = re.compile(r'\{[^{}]*(,|\.\.)[^{}]*\}')
TOP_LEVEL = [re.compile(p) for p in (r'^/$', r'^/mnt$', r'^/mnt/[^/]+$', r'^/mnt/(remotes|disks)/[^/]+$', r'^/srv$',
                                     r'^/home$', r'^/boot$', r'^/var$', r'^/etc$', r'^/usr$', r'^/root$')]
DEFAULT_GUARDED = ['ai-models', 'noevia-backups', 'backups', 'archive', '/mnt', '/srv']
SSH_VALUE_FLAGS = set('bcDEeFIiJLlmOopQRSWw')


# The hook's own time budget. Claude Code lets a command run when a hook times out, so the README sets `"timeout": 300` and the
# guard gives up (and blocks) itself well before that. A probe that hangs (a dead ssh, a wedged docker socket) must end in exit 2.
DEFAULT_DEADLINE = 240


class DeadlineExceeded(BaseException):  # BaseException: no `except Exception` in a probe may swallow it
    pass


def _deadline_seconds(env=None) -> int:
    raw = (os.environ if env is None else env).get('DELETE_GUARD_DEADLINE', '')
    try:
        v = int(float(raw))
    except (TypeError, ValueError, OverflowError):  # 'inf', '1e400', 'nan', '': fall back, never crash
        return DEFAULT_DEADLINE
    return v if 1 <= v < 300 else DEFAULT_DEADLINE


class ProbeError(RuntimeError):
    """A probe could not look at the machine. Always a refusal, never a pass."""


def norm_host(h: str | None) -> str | None:
    return h.split('@', 1)[-1] if h else h


# ---------------------------------------------------------------------------------------------------------------------
# Probes: the only code that looks at a machine. All read-only.
# ---------------------------------------------------------------------------------------------------------------------
class Probe:
    """Reads facts about paths on THIS machine. `root` prefixes every filesystem path (tests; a mounted copy of a host).
    `host_label` is the name other machines call this one when the probe stands in for a remote host (tests)."""

    def __init__(self, root: str = '', docker: list[str] | None = None, host_label: str | None = None):
        self.root = os.path.realpath(root) if root else ''
        self.docker = docker if docker is not None else ['docker']
        self.host_label = host_label
        self.aliases: set[str] = set()

    def _p(self, path: str) -> str:
        return self.root + path

    def _unp(self, path: str) -> str:
        if self.root and path.startswith(self.root):
            return path[len(self.root):] or '/'
        return path

    def exists(self, path: str) -> bool:
        return os.path.lexists(self._p(path))

    def realpath(self, path: str) -> str:
        return self._unp(os.path.realpath(self._p(path)))

    def devino(self, path: str):
        try:
            st = os.stat(self._p(path))
        except OSError:
            return None
        return (st.st_dev, st.st_ino)

    def du(self, path: str) -> tuple[int, int]:
        """(bytes, file count). ANY unreadable entry raises ProbeError: a size that could not be measured is a refusal."""
        base = self._p(path)

        def onerror(exc):
            raise ProbeError('du failed under %s: %s' % (path, exc))
        try:
            if os.path.islink(base) or os.path.isfile(base):
                return os.lstat(base).st_size, 1
            total = files = 0
            for dirpath, dirnames, filenames in os.walk(base, onerror=onerror):
                for name in filenames:
                    total += os.lstat(os.path.join(dirpath, name)).st_size
                    files += 1
                for name in dirnames:
                    if os.path.islink(os.path.join(dirpath, name)):
                        total += os.lstat(os.path.join(dirpath, name)).st_size
                        files += 1
            return total, files
        except OSError as exc:
            raise ProbeError('du failed for %s: %s' % (path, exc))

    def glob(self, pattern: str) -> list[str]:
        import glob as _glob
        return sorted(self._unp(m) for m in _glob.glob(self._p(pattern)))

    def listdir(self, path: str) -> list[str]:
        try:
            return sorted(os.listdir(self._p(path)))
        except OSError:
            return []

    def markers_below(self, path: str, depth: int = 8) -> list[str]:
        """Directories at or below `path` (up to `depth` levels) that hold a README.PROTECTED."""
        found = []
        base = self._p(path)
        if not os.path.isdir(base):
            return found
        base_depth = base.rstrip('/').count('/')
        for dirpath, dirnames, filenames in os.walk(base):
            if dirpath.count('/') - base_depth >= depth:
                dirnames[:] = []
            if MARKER in filenames:
                found.append(self._unp(dirpath))
        return found

    def marker_at(self, directory: str) -> bool:
        return os.path.exists(os.path.join(self._p(directory), MARKER))

    def bind_sources(self) -> list[str] | None:
        """Host directories mounted into any container (bind mounts of running AND stopped containers, and named volumes
        bound to a host directory), from `docker inspect`. [] = no Docker on this machine. None = Docker present but
        unreadable (always a refusal)."""
        exe = self.docker[0]
        if shutil.which(exe) is None and not os.path.exists(exe):
            # No docker binary. Only "no Docker here" if there is no daemon socket either: a socket with no usable binary
            # (hook PATH, a typo in DELETE_GUARD_DOCKER) must not read as "nothing is mounted".
            return None if os.path.exists(self._p('/var/run/docker.sock')) else []
        try:
            ids = subprocess.run(self.docker + ['ps', '-aq', '--no-trunc'], capture_output=True, text=True, timeout=60)
            if ids.returncode != 0:
                return None
            sources: set[str] = set()
            id_list = ids.stdout.split()
            if id_list:
                fmt = '{{range .Mounts}}{{if eq .Type "bind"}}{{.Source}}{{"\\n"}}{{end}}{{end}}'
                out = subprocess.run(self.docker + ['inspect', '-f', fmt] + id_list, capture_output=True, text=True, timeout=120)
                if out.returncode != 0:
                    return None
                sources |= {line for line in out.stdout.splitlines() if line}
            vols = subprocess.run(self.docker + ['volume', 'ls', '-q'], capture_output=True, text=True, timeout=60)
            if vols.returncode != 0:
                return None
            names = vols.stdout.split()
            if names:
                vfmt = '{{with .Options}}{{index . "device"}}{{end}}'
                vo = subprocess.run(self.docker + ['volume', 'inspect', '-f', vfmt] + names, capture_output=True, text=True, timeout=120)
                if vo.returncode != 0:
                    return None
                sources |= {line for line in vo.stdout.splitlines() if line.startswith('/')}
            return sorted(sources)
        except (OSError, subprocess.TimeoutExpired):
            return None


class SshProbe(Probe):
    """The same probes run on another host over ssh with fixed, quoted read-only commands (no python needed there)."""

    def __init__(self, host: str, ssh_opts: list[str] | None = None, aliases: list[str] | None = None):
        super().__init__('', ['docker'], host)
        self.host = host
        self.aliases = set(aliases or [])
        self.ssh = ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=20'] + (ssh_opts or []) + [host]

    def _run(self, script: str, *args: str) -> subprocess.CompletedProcess:
        remote = 'sh -c ' + shlex.quote(script) + ' guard ' + ' '.join(shlex.quote(a) for a in args)
        try:
            r = subprocess.run(self.ssh + [remote], capture_output=True, text=True, timeout=120)
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise ProbeError('cannot run ssh to %s: %s' % (self.host, exc))
        if r.returncode == 255:  # ssh itself failed: a probe that cannot look must never read as "nothing there"
            raise ProbeError('ssh to %s failed: %s' % (self.host, r.stderr.strip()[:200]))
        return r

    def exists(self, path):
        return self._run('test -e "$1" || test -L "$1"', path).returncode == 0

    def realpath(self, path):
        r = self._run('readlink -f -- "$1"', path)
        return r.stdout.strip() or path

    def devino(self, path):
        r = self._run('stat -L -c "%d %i" -- "$1"', path)
        parts = r.stdout.split()
        return (int(parts[0]), int(parts[1])) if r.returncode == 0 and len(parts) == 2 else None

    def du(self, path):
        r = self._run('s=$(du -sb -- "$1") || exit 1; echo "${s%%[[:space:]]*}"; e=$(find "$1" -printf "" 2>&1 >/dev/null); '
                      '[ -z "$e" ] || exit 1; find "$1" -printf x | wc -c', path)
        parts = r.stdout.split()
        if r.returncode != 0 or len(parts) != 2 or not parts[0].isdigit() or not parts[1].isdigit():
            raise ProbeError('du failed for %s on %s: %s' % (path, self.host, r.stderr.strip()[:200]))
        return int(parts[0]), int(parts[1])

    def glob(self, pattern):
        if not SAFE_PATH.match(pattern):
            raise ProbeError('refusing to send an unusual glob to the host: %r' % pattern)
        r = self._run('for f in $1; do [ -e "$f" ] || [ -L "$f" ] && printf "%s\\n" "$f"; done', pattern)
        return sorted(line for line in r.stdout.splitlines() if line)

    def listdir(self, path):
        return sorted(self._run('ls -A -- "$1"', path).stdout.splitlines())

    def markers_below(self, path, depth=8):
        r = self._run('find "$1" -maxdepth "$2" -name README.PROTECTED -type f 2>/dev/null', path, str(depth + 1))
        return sorted(os.path.dirname(line) for line in r.stdout.splitlines() if line)

    def marker_at(self, directory):
        return self._run('test -e "$1/README.PROTECTED"', directory).returncode == 0

    def bind_sources(self):
        script = ('command -v docker >/dev/null 2>&1 || { [ -S /var/run/docker.sock ] && exit 3; exit 4; }; ids=$(docker ps -aq --no-trunc) || exit 3; '
                  '[ -z "$ids" ] || docker inspect -f \'{{range .Mounts}}{{if eq .Type "bind"}}{{.Source}}{{"\\n"}}{{end}}{{end}}\' $ids || exit 3; '
                  'vols=$(docker volume ls -q) || exit 3; '
                  '[ -z "$vols" ] || docker volume inspect -f \'{{with .Options}}{{index . "device"}}{{end}}\' $vols || exit 3')
        r = self._run(script)
        if r.returncode == 4:
            return []
        if r.returncode != 0:
            return None
        return sorted({line for line in r.stdout.splitlines() if line.startswith('/')})


# ---------------------------------------------------------------------------------------------------------------------
# Path identity
# ---------------------------------------------------------------------------------------------------------------------
def norm(path: str) -> str:
    """normpath, but `//mnt` is `/mnt` (POSIX keeps a leading `//` and normpath leaves it, which hid /mnt from static mode)."""
    if not path:
        return path
    p = os.path.normpath(path)
    return '/' + p.lstrip('/') if p.startswith('//') else p


def static_key(path: str) -> str:
    """Pool-independent key of a path: /mnt/<anything>/<rest> and /mnt/user*/<rest> all become <rest>."""
    p = norm(path)
    m = re.match(r'^/mnt/(?:user0?|disk\d+|cache|[^/]+)/(.+)$', p)
    return m.group(1) if m else p.lstrip('/')


def aliases(raw: str, probe: Probe | None) -> list[str]:
    """The path, the realpath of the RAW argument (so `..` resolves through symlinks) and, for an Unraid user-share
    path, every real location that holds it."""
    out = [norm(raw)]
    if probe is not None:
        rp = probe.realpath(raw)
        if rp not in out:
            out.append(rp)
    for base in list(out):
        m = re.match(r'^/mnt/(user0?)/(.+)$', base)
        if m and probe is not None:
            rest = m.group(2)
            for entry in probe.listdir('/mnt'):
                if entry in USERSHARE_SKIP:
                    continue
                cand = '/mnt/%s/%s' % (entry, rest)
                if probe.exists(cand):
                    for c in (cand, probe.realpath(cand)):
                        if c not in out:
                            out.append(c)
    return list(dict.fromkeys(out))


def within(child: str, parent: str) -> bool:
    child, parent = norm(child).rstrip('/'), norm(parent).rstrip('/')
    return child == parent or child.startswith(parent + '/')


def is_top_level(path: str) -> bool:
    return any(p.match(norm(path)) for p in TOP_LEVEL)


def under_guarded_root(path: str, guarded: list[str]) -> str | None:
    """The guarded root a path is at, under or above (rm -rf of a parent of a guarded root counts). Entries that start
    with / are absolute prefixes, the others pool-independent keys such as `ai-models`."""
    p = norm(path)
    key = static_key(p)
    for root in guarded:
        if root.startswith('/'):
            if within(p, root) or within(root, p):
                return root
        elif key == root or key.startswith(root + '/') or root.startswith(key + '/') or ('/' + root + '/') in ('/' + key + '/'):
            return root
    return None


# ---------------------------------------------------------------------------------------------------------------------
# Policy files
# ---------------------------------------------------------------------------------------------------------------------
@dataclass
class Approval:
    path: str
    bytes: int
    sole_copy: str
    note: str = ''
    mount_ack: bool = False
    files: int | None = None


@dataclass
class Approved:
    approver: str = ''
    host: str = ''
    expires: datetime | None = None
    items: dict[str, Approval] = field(default_factory=dict)
    error: str = ''


def _parse_time(text: str) -> datetime | None:
    for fmt in ('%Y-%m-%dT%H:%M:%SZ', '%Y-%m-%dT%H:%MZ', '%Y-%m-%d'):
        try:
            return datetime.strptime(text.strip(), fmt).replace(tzinfo=timezone.utc)
        except ValueError:
            pass
    return None


def verify_list_trust(path: str, allowed_signers: str | None, signer: str = 'owner', data: bytes | None = None) -> str:
    """'' when the list can be trusted, else the reason. Trusted = signed by an allowed owner key (ssh-keygen -Y) or
    owned by root and not writable by group/other. An agent can write any file; it cannot forge either of these."""
    if allowed_signers:
        sig = path + '.sig'
        if not os.path.exists(sig):
            return 'approved_list_not_signed: %s is missing' % sig
        try:
            if data is None:
                with open(path, 'rb') as fh:
                    data = fh.read()
            r = subprocess.run(['ssh-keygen', '-Y', 'verify', '-f', allowed_signers, '-I', signer, '-n', 'delete-guard', '-s', sig],
                               input=data, capture_output=True, timeout=30)
            r.stderr = r.stderr.decode('utf-8', 'replace')
        except (OSError, subprocess.TimeoutExpired) as exc:
            return 'approved_list_signature_unverifiable: %s' % exc
        return '' if r.returncode == 0 else 'approved_list_bad_signature: %s' % r.stderr.strip()[:120]
    st = os.stat(path)
    parent = os.stat(os.path.dirname(os.path.abspath(path)))
    if st.st_uid == 0 and not st.st_mode & 0o022 and parent.st_uid == 0 and not parent.st_mode & 0o022:
        return ''
    return 'approved_list_untrusted: sign it (--allowed-signers) or make it, and its directory, root-owned and not group/world-writable'


def load_approved(path: str | None, *, trust: str = 'strict', allowed_signers: str | None = None, signer: str = 'owner',
                  now: datetime | None = None) -> Approved:
    """TSV: header `# approved-by:`, `# expires:` (UTC), `# host:`; then
    `path<TAB>bytes<TAB>sole_copy<TAB>note[<TAB>mount_ack[<TAB>files]]`. trust='any' is for tests and tools only."""
    result = Approved()
    if not path:
        result.error = 'no_approved_list'
        return result
    try:
        with open(path, 'rb') as fh:  # read ONCE: the bytes that are verified are the bytes that are parsed (no swap between)
            data = fh.read()
        if trust != 'any':
            why = verify_list_trust(path, allowed_signers, signer, data)
            if why:
                result.error = why
                return result
        lines = data.decode('utf-8').splitlines()
    except (OSError, UnicodeDecodeError) as exc:
        result.error = 'approved_list_unreadable: %s' % exc
        return result
    for line in lines:
        for key, attr in (('# approved-by:', 'approver'), ('# host:', 'host')):
            if line.startswith(key):
                setattr(result, attr, line.split(':', 1)[1].strip())
        if line.startswith('# expires:'):
            result.expires = _parse_time(line.split(':', 1)[1])
        if not line.strip() or line.startswith('#'):
            continue
        cols = line.split('\t')
        if len(cols) < 3 or not cols[1].strip().isdigit():
            result.error = 'approved_list_bad_line: %r' % line[:80]
            return result
        p = norm(cols[0].strip())
        files = int(cols[5]) if len(cols) > 5 and cols[5].strip().isdigit() else None
        result.items[p] = Approval(p, int(cols[1]), cols[2].strip().lower(), cols[3].strip() if len(cols) > 3 else '',
                                   len(cols) > 4 and cols[4].strip().lower() in ('yes', 'true', '1', 'mount_ack'), files)
    if not result.approver:
        result.error = 'approved_list_has_no_approved-by_header'
    elif not result.host:
        result.error = 'approved_list_has_no_host_header (name the machine the owner approved this for)'
    elif result.expires is None:
        result.error = 'approved_list_has_no_valid_expires_header (UTC, e.g. 2026-12-16T00:00Z)'
    elif result.expires < (now or datetime.now(timezone.utc)):
        result.error = 'approved_list_expired at %s' % result.expires.strftime('%Y-%m-%dT%H:%MZ')
    return result


def load_protected(path: str | None) -> list[str]:
    """Guarded roots, one per line (# comments). A key such as `ai-models` matches that name under any pool or share;
    an absolute path guards everything at, under or above it."""
    if not path:
        return list(DEFAULT_GUARDED)
    with open(path, encoding='utf-8') as fh:
        text = fh.read()
    keys = []
    for line in text.splitlines():
        line = re.sub(r'\s*#.*$', '', line).strip()
        if line:
            keys.append(norm(line) if line.startswith('/') else line.strip('/'))
    return keys


# ---------------------------------------------------------------------------------------------------------------------
# The decision
# ---------------------------------------------------------------------------------------------------------------------
@dataclass
class Verdict:
    path: str
    reasons: list[str] = field(default_factory=list)

    @property
    def ok(self) -> bool:
        return not self.reasons


def _bad_syntax(t: str) -> str | None:
    if '$' in t or '`' in t or '\n' in t or '\0' in t:
        return 'shell_variable_or_substitution_in_target: cannot be checked, write the real path'
    if BRACE.search(t):
        return 'brace_expansion_in_target: list each path'
    if t.startswith('~') or '/~' in t:
        return 'tilde_in_target: write the real path'
    return None


def check_targets(targets: list[str], approved: Approved, probe: Probe | None, guarded: list[str],
                  bind_sources: list[str] | None = None) -> list[Verdict]:
    """Verdict per target. `probe=None` is static mode (no machine to look at: every glob and every guarded path is
    refused, `..` is refused)."""
    verdicts: list[Verdict] = []
    expanded: list[tuple[str, str]] = []  # (pattern, concrete raw path)
    for target in targets:
        why = _bad_syntax(target)
        if why:
            verdicts.append(Verdict(target, [why]))
            continue
        if not target.startswith('/'):
            verdicts.append(Verdict(target, ['relative_path: give an absolute path']))
            continue
        if probe is None and '..' in target.split('/'):
            verdicts.append(Verdict(target, ['dotdot_in_static_mode: cannot resolve symlinks without looking at the machine']))
            continue
        if is_top_level(target):
            verdicts.append(Verdict(target, ['top_level_path']))
            continue
        if any(c in GLOB_CHARS for c in target):
            if probe is None:
                verdicts.append(Verdict(target, ['glob_in_static_mode: a glob cannot be checked without looking at the machine; list each path']))
                continue
            matches = probe.glob(target)
            if not matches:
                verdicts.append(Verdict(target, ['glob_matches_nothing']))
                continue
            expanded.extend((target, m) for m in matches)
        else:
            expanded.append((target, target))

    if bind_sources is None and probe is not None:
        bind_sources = probe.bind_sources()
    binds_known = bind_sources is not None
    bind_alias = [(s, aliases(s, probe)) for s in (bind_sources or [])] if binds_known else []

    for _pattern, path in expanded:
        v = Verdict(path)
        ids = aliases(path, probe)
        if any(is_top_level(a) for a in ids):
            v.reasons.append('top_level_path (via symlink or alias)')
        guard_root = None
        for candidate in ids:
            guard_root = guard_root or under_guarded_root(candidate, guarded)

        if probe is not None:
            if not binds_known:
                v.reasons.append('docker_unavailable: Docker is installed but its bind sources cannot be read')
            for source, src_ids in bind_alias:
                for a in ids:
                    for s in src_ids:
                        if within(s, a):
                            v.reasons.append('contains_bind_source: %s is mounted into a container (%s)' % (s, a))
                        elif within(a, s):
                            ack = next((approved.items[i] for i in ids if i in approved.items), None)
                            if not (ack and ack.mount_ack):
                                v.reasons.append('inside_bind_source: %s is inside the container mount %s (list it with mount_ack to allow)' % (a, s))
            mine = {probe.devino(a) for a in ids} - {None}
            for source, src_ids in bind_alias:
                if mine & ({probe.devino(s) for s in src_ids} - {None}):
                    v.reasons.append('same_inode_as_bind_source: %s' % source)
            for a in ids:
                cur = a
                while True:
                    if probe.marker_at(cur):
                        v.reasons.append('protected_marker: %s/%s' % (cur.rstrip('/'), MARKER))
                    parent = os.path.dirname(cur)
                    if cur in ('/', '') or parent == cur:
                        break
                    cur = parent
                for below in probe.markers_below(a):
                    if below != a:
                        v.reasons.append('contains_protected: %s/%s' % (below, MARKER))

        if guard_root:
            if approved.error:
                v.reasons.append('guarded_path_needs_approval(%s): %s' % (guard_root, approved.error))
            else:
                item = next((approved.items[i] for i in ids if i in approved.items), None)
                if item is None:
                    v.reasons.append('not_in_approved_list: %s is under guarded root "%s" and the owner did not approve this path' % (path, guard_root))
                elif probe is None:
                    v.reasons.append('size_unchecked: static mode cannot compare the size the owner saw')
                else:
                    label = norm_host(probe.host_label)
                    mine_hosts = {label} | {norm_host(x) for x in probe.aliases} if label else {'local', socket.gethostname()}
                    if norm_host(approved.host) not in mine_hosts:
                        v.reasons.append('approved_for_another_host: list says %s, this is %s' % (approved.host, label or 'local'))
                    if item.sole_copy != 'no':
                        v.reasons.append('sole_copy_is_%s: only sole_copy=no may be deleted' % (item.sole_copy or 'unset'))
                    try:
                        size, count = probe.du(probe.realpath(path))
                    except ProbeError as exc:
                        v.reasons.append('size_unmeasurable: %s' % exc)
                    else:
                        if size > item.bytes:
                            v.reasons.append('bigger_than_approved: %d bytes now, owner saw %d' % (size, item.bytes))
                        if item.files is not None and count > item.files:
                            v.reasons.append('more_files_than_approved: %d now, owner saw %d' % (count, item.files))
        v.reasons = list(dict.fromkeys(v.reasons))
        verdicts.append(v)
    return verdicts


# ---------------------------------------------------------------------------------------------------------------------
# Command scanning (a tripwire for agent tools, not a shell parser)
# ---------------------------------------------------------------------------------------------------------------------
@dataclass
class Deletion:
    verb: str
    targets: list[str]
    host: str | None = None      # innermost ssh target the command runs on; None = this machine
    strict: bool = True          # command position: a relative target is a refusal, not ignorable
    unmappable: str = ''         # why the targets cannot be mapped to host paths (container, volume, pipe, python)


@dataclass
class _State:
    """What the scanner knows while it walks one script: the working directory (the hook payload's cwd, then every
    literal `cd`) and the simple shell variables (`x=/abs`, `for d in a b`). cwd None = unknown."""
    cwd: str | None = None
    vars: dict = field(default_factory=dict)
    alt: list = field(default_factory=list)  # every other directory a relative path may mean: each place a `cd` anywhere in the script may have gone (None = unknown)

    def copy(self) -> '_State':
        return _State(self.cwd, {k: list(v) for k, v in self.vars.items()}, list(self.alt))


INTERPRETER = re.compile(r'^(?:python[\d.]*|pypy[\d.]*|perl[\d.]*|node(?:js)?|deno|bun|ruby|php[\d.]*|lua[\d.]*|Rscript)$')
# API names that remove, truncate or move a path in python / perl / node / ruby / php.
DELETE_CODE = re.compile(r'rmtree|remove_tree|rmSync|rmdirSync|unlinkSync|\bfs\.(?:rm|rmdir|unlink)\b|promises\.(?:rm|rmdir|unlink)'
                         r'|\.unlink\(|\.rmdir\(|\bos\.(?:remove|unlink|rmdir|removedirs|rename|replace)\b|shutil\.move'
                         r'|FileUtils\.|File\.delete|rm_rf|File::Path|\bunlink\b|\brmdir\b|Deno\.remove')
SHELL_OUT = re.compile(r'subprocess|os\.system|os\.popen|child_process|execSync|spawnSync|\bsystem\b|popen')
PIPE_RUNS = re.compile(r'\|&?\s*(?:\w+=\S+\s+)*(?:(?:sudo|doas|env|nohup|exec|command)\s+(?:-\S+\s+)*)*(?:/\S*/)?(?:(?P<sh>sh|bash|zsh|dash|ash|ksh|source)|(?P<ssh>ssh)|(?P<py>python[\d.]*|perl[\d.]*|node(?:js)?|ruby|php[\d.]*|Rscript))(?=$|[\s;&|)`])')
RUNS_SHELL_LINE = re.compile(r'(?:^|[\s;&|(`/])(?:sh|bash|zsh|dash|ash|ksh|eval|su|xargs|source)(?=$|[\s;&|)`])|(?:^|[;&|(]\s*)\.\s+\S')
RUNS_SSH_LINE = re.compile(r'(?:^|[\s;&|(/])ssh(?=$|\s)')
RUNS_INTERP_LINE = re.compile(r'(?:^|[\s;&|(/])(?:python[\d.]*|pypy[\d.]*|perl[\d.]*|node(?:js)?|deno|bun|ruby|php[\d.]*|lua[\d.]*|Rscript)(?=$|[\s;&|)])')
# Commands whose quoted arguments are themselves shell text. Everything else (git, echo, gh, cat, sed...) takes prose.
RESCAN_HEADS = {'eval', 'trap', 'su', 'runuser', 'watch', 'script', 'parallel', 'xargs', 'nsenter', 'at', 'chroot', 'unshare', 'screen', 'tmux'}
ARGS_ONLY_HEADS = {'rsync', 'tar', 'mv', 'cp', 'dd', 'truncate', 'ln', 'install', 'scp', 'chmod', 'chown', 'make'}
KEYWORDS = {'if', 'then', 'else', 'elif', 'fi', 'do', 'done', 'while', 'until', '!', '{', '}', 'time', 'coproc', 'function'}
_ASSIGN = re.compile(r'^([A-Za-z_]\w*)=(.*)$', re.S)
_HDMARK = re.compile(r'@@HD(\d+)@@')
_STDIN_MARK = re.compile(r'@@IN:(.*)@@')
_HEREDOC = re.compile(r'<<(-?)\s*(?:"([^"\n]+)"|\'([^\'\n]+)\'|\\?([A-Za-z0-9_.-]+))')
_VARREF = re.compile(r'\$(?:\{(\w+)(?::-([^}]*))?\}|(\w+))')
# wrapper -> (short flags with a value, long flags with a value, positional words that belong to the wrapper)
WRAPPERS = {
    'sudo': (set('-u -g -h -p -C -D -r -t -T -U -R'.split()), {'--user', '--group', '--host', '--prompt', '--close-from', '--chdir',
                                                              '--role', '--type', '--command-timeout', '--other-user', '--chroot'}, 0),
    'doas': ({'-u', '-C'}, set(), 0), 'env': ({'-u', '-C', '-S'}, {'--unset', '--chdir', '--split-string'}, 0),
    'timeout': ({'-s', '-k'}, {'--signal', '--kill-after'}, 1), 'nice': ({'-n'}, {'--adjustment'}, 0),
    'ionice': (set('-c -n -p -P -u -t'.split()), set(), 0), 'exec': ({'-a'}, set(), 0), 'stdbuf': ({'-i', '-o', '-e'}, set(), 0),
    'flock': ({'-w', '-E'}, {'--timeout', '--conflict-exit-code'}, 1),
}
for _w in ('nohup', 'command', 'builtin', 'setsid', 'busybox', 'unbuffer', 'chronic'):
    WRAPPERS[_w] = (set(), set(), 0)
DOCKER_VALUE_FLAGS = {'--context', '-c', '-H', '--host', '--config', '-l', '--log-level', '--tlscacert', '--tlscert', '--tlskey'}
COMPOSE_VALUE_FLAGS = {'-f', '--file', '-p', '--project-name', '--project-directory', '--env-file', '--profile', '--parallel', '--ansi', '--progress'}
RSYNC_VALUE_FLAGS = {'-e', '--rsh', '--exclude', '--include', '--exclude-from', '--include-from', '--filter', '-f', '--files-from',
                     '--rsync-path', '--timeout', '--bwlimit', '--port', '--backup-dir', '--suffix', '--partial-dir', '--temp-dir', '-T',
                     '--compare-dest', '--link-dest', '--copy-dest', '--max-size', '--min-size', '--chmod', '--chown', '--usermap',
                     '--groupmap', '--log-file', '--out-format', '-M', '--remote-option'}


def _multiword(w: str) -> bool:
    return any(c in w for c in ' ;\n|&')


def _heredoc_delim(script: str, i: int) -> tuple[bool, str, int]:
    """The delimiter after `<<` the way bash reads it: a whole word, with its quotes and backslashes removed
    (`<<E"O"F` and `<<E\\OF` both end at a line `EOF`). Returns (dash, delimiter or '', index after the word)."""
    n = len(script)
    dash = i < n and script[i] == '-'
    if dash:
        i += 1
    while i < n and script[i] in ' \t':
        i += 1
    chars: list[str] = []
    while i < n:
        c = script[i]
        if c in ' \t\n;|&()<>':
            break
        if c == '\\' and i + 1 < n:
            chars.append(script[i + 1])
            i += 2
        elif c == '$' and i + 1 < n and script[i + 1] in '"\'':  # <<$'EOF' / <<$"EOF": ANSI-C / locale quoting, the delimiter is EOF
            i += 1
        elif c in '"\'':
            k = script.find(c, i + 1)
            if k < 0:
                return dash, '', i
            chars.append(script[i + 1:k])
            i = k + 1
        else:
            chars.append(c)
            i += 1
    return dash, ''.join(chars), i


def _split_heredocs(script: str, bodies: list[dict] | None = None) -> tuple[str, list[dict]]:
    """Cut heredoc bodies out of a script. Each `<<WORD` becomes a marker word `@@HDn@@` and its body is kept aside with the
    text of the line that opened it, so a body is scanned only when something on that line runs it (a shell, ssh or an
    interpreter) and prose in `cat <<EOF`, `git commit -F - <<EOF` or `gh --body-file - <<EOF` is left alone.
    A heredoc inside `$( ... )` (even inside double quotes: Claude Code's own `git commit -m "$(cat <<'EOF' ... EOF)"`) is cut
    out the same way, so quotes inside its body never confuse the scan. `bodies` lets a rescan of a `$(...)` word share the
    marker numbering of the script it came from."""
    bodies = [] if bodies is None else bodies
    n = len(script)

    def scan(i: int, nested: bool) -> tuple[str, int]:
        out: list[str] = []
        pending: list[int] = []
        q = None
        depth = 0
        while i < n:
            c = script[i]
            if q:
                if c == '\\' and q == '"' and i + 1 < n:
                    out.append(script[i:i + 2])
                    i += 2
                    continue
                if c == '$' and q == '"' and script.startswith('$(', i):
                    out.append('$(')
                    sub, i = scan(i + 2, True)
                    out.append(sub)
                    out.append(')')
                    continue
                out.append(c)
                if c == q:
                    q = None
                i += 1
                continue
            if c == '\\' and i + 1 < n:
                out.append(script[i:i + 2])
                i += 2
                continue
            if c in '"\'':
                q = c
                out.append(c)
                i += 1
                continue
            if (c == '$' and script.startswith('$((', i)) or script.startswith('((', i):  # arithmetic: `1 << 3` is not a heredoc
                k = i + (1 if c == '$' else 0)
                d = 0
                while k < n:
                    if script[k] == '(':
                        d += 1
                    elif script[k] == ')':
                        d -= 1
                        if d == 0:
                            break
                    k += 1
                out.append(script[i:k + 1])
                i = k + 1
                continue
            if (c == '$' and script.startswith('${', i)) or (c == '$' and script.startswith('$[', i)):  # `<<` is literal in ${x:-<<EOF} and $[1<<3]
                close, op = ('}', '{') if script[i + 1] == '{' else (']', '[')
                k, d = i + 2, 1
                while k < n and d:
                    d += script[k] == op
                    d -= script[k] == close
                    k += 1
                out.append(script[i:k])
                i = k
                continue
            if c == '#' and (not out or out[-1][-1:] in ' \t\n;|&()'):  # a comment: a `<<EOF` in it opens nothing
                k = script.find('\n', i)
                k = n if k < 0 else k
                out.append(script[i:k])
                i = k
                continue
            if c == '$' and script.startswith('$(', i):
                out.append('$(')
                sub, i = scan(i + 2, True)
                out.append(sub)
                out.append(')')
                continue
            if nested:
                if c == '(':
                    depth += 1
                elif c == ')':
                    if depth == 0:
                        return ''.join(out), i + 1
                    depth -= 1
            if c == '<' and script.startswith('<<<', i):  # here-string: not a heredoc
                out.append('<<<')
                i += 3
                continue
            if c == '<' and script.startswith('<<', i):
                dash, delim, end = _heredoc_delim(script, i + 2)
                if delim:
                    eol = script.find('\n', i)
                    bodies.append({'delim': delim, 'dash': dash, 'body': '',
                                   'line': script[script.rfind('\n', 0, i) + 1:(n if eol < 0 else eol)]})
                    pending.append(len(bodies) - 1)
                    out.append(' @@HD%d@@ ' % (len(bodies) - 1))
                    i = end
                    continue
            out.append(c)
            i += 1
            if c == '\n':
                for idx in pending:
                    lines = []
                    ended = False
                    while i < n:
                        j = script.find('\n', i)
                        j = n if j < 0 else j
                        line = script[i:j]
                        i = min(j + 1, n)
                        if (line.lstrip('\t') if bodies[idx]['dash'] else line) == bodies[idx]['delim']:
                            ended = True
                            break
                        lines.append(line)
                    if ended:
                        bodies[idx]['body'] = '\n'.join(lines)
                    else:  # never terminated: do not hide anything, read the rest as commands
                        out.append('\n'.join(lines))
                pending = []
        return ''.join(out), i

    text, _ = scan(0, False)
    return text, bodies


_WORD_END = ' \t\n;|&()<>'


def _prep(script: str) -> str:
    """What a shell does before it looks at words, outside quotes only: a newline is a command separator; `# ...` at the
    start of a word is a comment; a redirection (`2>&1`, `> log`, `>> log`, `&> log`, `< in`) is not an argument and neither
    is the file it names. Inside quotes (a quoted ssh command, a `$(cat <<EOF ...)` message) everything is kept as written."""
    out: list[str] = []
    i, n, q = 0, len(script), None
    while i < n:
        c = script[i]
        if q:
            if c == '$' and q == '"' and script.startswith('$(', i):
                # "$(ssh h "rm -rf x")": the quotes inside the substitution belong to it, not to the outer string. Escape them so the
                # outer word stays one word (shlex turns \" back into ") and the rescan sees the command as written.
                k, d, iq, buf = i + 2, 1, None, ['$(']
                while k < n and d:
                    ch = script[k]
                    if ch == '\\' and k + 1 < n:  # keep an escape an escape: shlex turns \\ into \ and \" into ", so write both doubled
                        nxt = script[k + 1]
                        buf.append('\\\\' + ('\\"' if nxt == '"' else '\\\\' if nxt == '\\' else nxt))
                        k += 2
                        continue
                    if iq:
                        if ch == iq:
                            iq = None
                    elif ch in '"\'':
                        iq = ch
                    elif ch == '(':
                        d += 1
                    elif ch == ')':
                        d -= 1
                    buf.append('\\"' if ch == '"' else ch)
                    k += 1
                out.append(''.join(buf))
                i = k
                continue
            out.append(c)
            if c == '\\' and q == '"' and i + 1 < n:
                out.append(script[i + 1])
                i += 2
                continue
            if c == q:
                q = None
            i += 1
            continue
        if c == '\\' and i + 1 < n:
            out.append(script[i:i + 2])
            i += 2
            continue
        if c in '"\'':
            q = c
            out.append(c)
            i += 1
            continue
        prev = out[-1][-1:] if out else ' '
        if c == '\n':
            tail = ''.join(out).rstrip()
            out.append(' ' if tail.endswith(('|', '&&', '|&')) else ' ; ')  # a trailing | or && continues the command on the next line
            i += 1
            continue
        if c == '#' and prev in ' \t;|&()':
            while i < n and script[i] != '\n':
                i += 1
            continue
        if c == '<' and script.startswith('<<', i):  # here-string (the text is run by what reads it) or a heredoc left in place
            k = 3 if script.startswith('<<<', i) else 2
            out.append(script[i:i + k])
            i += k
            continue
        redir = None
        if c == '&' and script.startswith('&>', i) and prev in ' \t;|&(':
            redir = re.compile(r'&>>?\s*')
        elif c in '<>' and not script.startswith('<(', i) and not script.startswith('>(', i):
            redir = re.compile(r'[<>]&?\s*')
        if redir:
            m = redir.match(script, i)
            k = m.end()
            if k < n and script[k] in '-0123456789' and script[i + 1:i + 2] == '&':  # `>&2`, `>&-`
                while k < n and script[k] not in _WORD_END:
                    k += 1
            else:  # the file the redirection names: one word, quotes allowed
                wq = None
                k0 = k
                while k < n:
                    ch = script[k]
                    if wq:
                        if ch == wq:
                            wq = None
                    elif ch in '"\'':
                        wq = ch
                    elif ch in _WORD_END:
                        break
                    k += 1
                if '$(' in script[k0:k] or '`' in script[k0:k]:  # bash runs a substitution in the target: keep it as a word
                    k = k0
                elif c == '<' and script[i:i + 1] == '<' and not script.startswith('<&', i):  # `bash < x.sh`: the file is the script
                    try:
                        name = ' '.join(shlex.split(script[k0:k]))
                    except ValueError:
                        name = script[k0:k]
                    if name:
                        out.append(' @@IN:%s@@ ' % urllib.parse.quote(name, safe='/.-_~'))
            j = len(out)  # a file-descriptor number right before the operator (`2>`) goes with it
            while j > 0 and out[j - 1].isdigit():
                j -= 1
            if j < len(out) and (j == 0 or out[j - 1] in ' \t;|&('):
                del out[j:]
            out.append(' ')
            i = k
            continue
        out.append(c)
        i += 1
    return ''.join(out)


class _HereStr(str):
    """The text of a here-string (`cmd <<< text`): what the command reads on stdin."""


def _shlex_words(script: str) -> tuple[list[str], bool]:
    """Shell words of a prepared script, and whether quoting parsed (False: unbalanced, split on whitespace)."""
    parts = script.split('`')  # `cmd` is $(cmd)
    if len(parts) > 1:
        script = parts[0] + ''.join(('$(' if k % 2 == 0 else ')') + p for k, p in enumerate(parts[1:]))
    try:
        lex = shlex.shlex(script, posix=True, punctuation_chars=True)
        lex.whitespace_split = True
        lex.commenters = ''
        return list(lex), True
    except ValueError:
        return script.split(), False


def _lex(script: str) -> list[tuple[list[str], str]]:
    """Split a shell snippet into simple commands: (words, separator that came before). Unbalanced quotes: whitespace split."""
    words, _ok = _shlex_words(_prep(script.replace('\r', '').replace('\\\n', ' ')))
    commands: list[tuple[list[str], str]] = []
    cur: list[str] = []
    sep = ''
    here = False
    for w in words:
        if here:
            cur.append(_HereStr(w))
            here = False
            continue
        if w == '<<<':
            here = True
            continue
        if w and set(w) <= set(';&|()') or w in ('&&', '||'):
            if cur:
                commands.append((cur, sep))
                cur = []
                sep = '|' if w in ('|', '|&') else w
        elif w and set(w) <= set('<>'):
            continue
        else:
            cur.append(w)
    if cur:
        commands.append((cur, sep))
    return commands


RCLONE_DELETERS = {'purge', 'delete', 'deletefile', 'rmdir', 'rmdirs', 'cleanup', 'dedupe'}
_RCLONE_ONTHEFLY_LOCAL = re.compile(r'^:local(?:,[^:]*)?:')
RCLONE_SUBS = RCLONE_DELETERS | {'sync', 'move', 'moveto', 'bisync'}
_RCLONE_PLAIN = {'copy', 'copyto', 'ls', 'lsd', 'lsl', 'lsf', 'lsjson', 'cat', 'size', 'check', 'mount', 'serve', 'config', 'about', 'tree', 'ncdu', 'md5sum',
                 'sha1sum', 'hashsum', 'version', 'help', 'listremotes', 'mkdir', 'touch', 'link', 'genautocomplete', 'selfupdate', 'authorize', 'obscure'}


def _rclone_deletions(rest: list[str], host: str | None, st: _State) -> list[Deletion]:
    """`rclone purge|delete|deletefile|rmdir|rmdirs|cleanup|dedupe PATH`, `sync SRC DEST` (deletes in DEST), `bisync A B`, `move|moveto SRC DEST`
    (deletes SRC), `--remove-source-files` (deletes SRC) and any command with `--delete-*` (deletes in DEST). Global flags and their values
    (`--config FILE`, `--log-file L`, `-v`) come first and are skipped: the subcommand is the first word that is one. Only paths on this machine
    (no `remote:`) are mapped; a local SOURCE that is only copied from is not a delete."""
    words = [w for w in rest if w not in ('{}', '+', '\\;', ';')]
    sub_at = next((i for i, w in enumerate(words) if w in RCLONE_SUBS), None)
    flags = [w for w in words if w.startswith('-')]
    rm_source = '--remove-source-files' in flags
    del_dest = any(w.startswith('--delete-') or w == '--delete' for w in flags)
    sub = words[sub_at] if sub_at is not None else ''
    after = words[sub_at + 1:] if sub_at is not None else words
    args = [w for w in after if not w.startswith('-') and w not in _RCLONE_PLAIN and not w.isdigit()]
    args = [_RCLONE_ONTHEFLY_LOCAL.sub('', a) for a in args]  # `:local:/mnt/x` and `:local,links:/mnt/x` are this machine's path
    local = [a for a in args if ':' not in a.split('/')[0]]
    if sub in RCLONE_DELETERS or sub == 'bisync':
        targets = local
    else:
        targets = []
        if sub == 'sync' or del_dest:
            targets += args[-1:] if args and args[-1] in local else []
        if sub in ('move', 'moveto') or rm_source:
            targets += [a for a in args[:-1] if a in local]
    return [_mk('rclone-delete', targets, host, True, st)] if targets else []


def _positionals(words: list[str]) -> list[str]:
    out, after_dd = [], False
    for w in words:
        if after_dd or not w.startswith('-'):
            if w not in ('{}', '+', '\\;', ';'):
                out.append(w)
        elif w == '--':
            after_dd = True
    return out


def _rsync_positionals(words: list[str]) -> list[str]:
    out, i, after_dd = [], 0, False
    while i < len(words):
        w = words[i]
        if after_dd or not w.startswith('-'):
            out.append(w)
        elif w == '--':
            after_dd = True
        elif w in RSYNC_VALUE_FLAGS:
            i += 1
        i += 1
    return out


def _mv_sources(rest: list[str]) -> list[str]:
    """Everything `mv` moves away: all positionals but the last, or all of them when a target directory is given with -t,
    -ft, -tDIR or --target-directory[=]."""
    pos, tdir, i, after_dd = [], None, 0, False
    while i < len(rest):
        x = rest[i]
        if after_dd or not x.startswith('-'):
            pos.append(x)
        elif x == '--':
            after_dd = True
        elif x.startswith('--target-directory='):
            tdir = x.split('=', 1)[1]
        elif x == '--target-directory':
            tdir = rest[i + 1] if i + 1 < len(rest) else ''
            i += 1
        elif not x.startswith('--') and 't' in x[1:]:
            k = x.index('t', 1)
            if k == len(x) - 1:
                tdir = rest[i + 1] if i + 1 < len(rest) else ''
                i += 1
            else:
                tdir = x[k + 1:]
        i += 1
    if tdir is not None or len(pos) < 2:
        return pos
    return pos[:-1]


def _ssh_split(rest: list[str]) -> tuple[str | None, list[str]]:
    """(host, remote command words) of an ssh invocation's arguments."""
    i = 0
    while i < len(rest):
        w = rest[i]
        if w.startswith('-') and len(w) > 1:
            flag = w[1]
            i += 2 if (flag in SSH_VALUE_FLAGS and len(w) == 2) else 1
            continue
        return w, rest[i + 1:]
    return None, []


def _head(words: list[str]) -> int:
    """Index of the command a simple command really runs: past `VAR=x`, shell keywords and wrappers with their options
    (`sudo -g docker rm` is `rm`; `timeout 5 nice -n 3 find` is `find`). len(words) = no command (assignments only)."""
    i, n = 0, len(words)
    while i < n:
        w = words[i]
        b = os.path.basename(w)
        if b in KEYWORDS or _ASSIGN.match(w):
            i += 1
            continue
        spec = WRAPPERS.get(b)
        if spec is None:
            return i
        vflags, vlong, npos = spec
        i += 1
        while i < n and words[i].startswith('-') and words[i] != '-':
            f = words[i]
            if f == '--':
                i += 1
                break
            takes = f in vflags or f in vlong
            if not takes and not f.startswith('--') and len(f) > 2:  # cluster such as `-nu root`: a value flag last takes the next word
                takes = ('-' + f[-1]) in vflags and all(('-' + ch) not in vflags for ch in f[1:-1])
            i += 2 if takes else 1
        if b == 'env':
            while i < n and _ASSIGN.match(words[i]):
                i += 1
        i += npos
    return n


# options of each wrapper that take a value (getopt: `-iC DIR`, `-C DIR`, `-CDIR`, `-vC DIR` are all one -C), and the one that sets the directory
_WRAPPER_VALUE_OPTS = {'env': 'CuSP', 'sudo': 'Dgsup'.replace('s','') + 'hrtTUCR', 'doas': 'uCD', 'systemd-run': 'pGEHMtu', 'nsenter': ''}
_WRAPPER_DIR_OPT = {'env': 'C', 'sudo': 'D', 'doas': 'D'}
_DIR_LONG = re.compile(r'^--(?:chdir|working-directory|wd)(?:=(.*))?$')


def _wrapper_dir(words: list[str], hi: int, head: str) -> str | None:
    """The directory a wrapper runs the command in: `env -C D` (also `-iC D`, `-vC D`, `-CD`), `env --chdir[=]D`, `sudo|doas -D D` (`-DD`),
    `sudo --chdir[=]D`, `systemd-run --working-directory[=]D | -p WorkingDirectory=D`, `nsenter --wd[=]D`. None = the wrapper does not change
    it. '' = it does, but the directory could not be read: the caller treats the directory as unknown, so a relative target is refused."""
    scan = words if head in ('systemd-run', 'nsenter') else words[:hi]
    out: str | None = None
    i, n = 0, len(scan)
    while i < n:
        wrapper = os.path.basename(scan[i])
        i += 1
        if wrapper not in _WRAPPER_VALUE_OPTS:
            continue
        valued, dir_opt = _WRAPPER_VALUE_OPTS[wrapper], _WRAPPER_DIR_OPT.get(wrapper)
        while i < n and scan[i].startswith('-') and scan[i] != '-':
            w = scan[i]
            i += 1
            if w == '--':
                break
            m = _DIR_LONG.match(w)
            if m:
                if m.group(1) is not None:
                    out = m.group(1)
                elif i < n:
                    out, i = scan[i], i + 1
                else:
                    out = ''
                continue
            if w.startswith('--'):
                if 'WorkingDirectory=' in w:
                    out = w.split('WorkingDirectory=', 1)[1]
                elif w in ('--property', '--setenv', '--unit', '--user', '--group', '--uid', '--gid', '--chroot', '--unset-environment', '--split-string', '--path') and i < n:
                    if wrapper == 'systemd-run' and 'WorkingDirectory=' in scan[i]:
                        out = scan[i].split('WorkingDirectory=', 1)[1]
                    i += 1
                continue
            for k in range(1, len(w)):  # a cluster: flags until the first one that takes a value; the value is the rest of the word or the next one
                ch = w[k]
                if ch in valued or ch == dir_opt or (wrapper == 'nsenter' and ch == 'w'):
                    value = w[k + 1:] if k + 1 < len(w) else (scan[i] if i < n else '')
                    if k + 1 >= len(w) and i < n:
                        i += 1
                    if ch == dir_opt or (wrapper == 'nsenter' and ch == 'w'):
                        out = value
                    elif wrapper == 'systemd-run' and ch == 'p' and value.startswith('WorkingDirectory='):
                        out = value.split('=', 1)[1]
                    break
        if wrapper == 'env':
            while i < n and _ASSIGN.match(scan[i]):
                i += 1
    return out


def _home() -> str:
    return os.environ.get('HOME') or os.path.expanduser('~')


def _expand_target(t: str, host: str | None, st: _State, soft: bool = False, join_cwd: bool = True) -> list[str]:
    """What a target word means: the script's own variables (`for d in ...`, `x=/abs`) and, for this machine only, `~`,
    `$HOME`, `$TMPDIR` and `$PWD` (the hook runs as the same user); a relative path is made absolute from the known cwd.
    A variable it cannot resolve is left in place, so the target is refused as `shell_variable_or_substitution`; with
    `soft` (mv sources) it is dropped instead."""
    local = host is None
    if local and (t == '~' or t.startswith('~/')):
        t = _home() + t[1:]
    results = [t]
    for _ in range(4):
        out, changed = [], False
        for r in results:
            m = _VARREF.search(r)
            if not m:
                out.append(r)
                continue
            name = m.group(1) or m.group(3)
            vals = st.vars.get(name)
            if vals is None and local:
                if name == 'HOME':
                    vals = [_home()]
                elif name == 'TMPDIR':
                    tmp = os.environ.get('TMPDIR') or m.group(2)
                    vals = [tmp] if tmp else None
                elif name == 'PWD' and st.cwd:
                    where = [st.cwd] + list(st.alt)
                    vals = None if None in where else list(dict.fromkeys(where))
            if vals is None:
                out.append(r)
                continue
            for v in vals:
                out.append(r[:m.start()] + v + r[m.end():])
            changed = True
        results = out
        if not changed or len(results) > 200:
            break
    final = []
    for r in results[:200]:
        if '$' in r or '`' in r:
            if not soft:
                final.append(r if len(results) <= 200 else '$too-many-values')
            continue
        if join_cwd and (st.cwd or st.alt) and r and not r.startswith('/') and not r.startswith('~'):
            final.extend(dict.fromkeys((c.rstrip('/') + '/' + r) if c else r for c in [st.cwd] + list(st.alt)))
            continue
        final.append(r)
    return final


def _mk(verb: str, targets: list[str], host: str | None, strict: bool, st: _State, soft: bool = False) -> Deletion:
    out: list[str] = []
    for t in targets:
        out.extend(_expand_target(t, host, st, soft))
    return Deletion(verb, out, host, strict)


def _interp_deletions(text: str, args: list[str], host: str | None, st: _State) -> list[Deletion]:
    """A delete hidden in python / perl / node / ruby code (`-c`, `-e`, combined flags, or a heredoc body). The paths it
    names as string literals or arguments are checked; code that deletes without naming a path is refused."""
    code = text + '\n' + '\n'.join(args)
    deletes = DELETE_CODE.search(code) or (SHELL_OUT.search(code) and re.search(r'\b(?:rm|rmdir|unlink|shred)\b', code))
    if not deletes:
        return []
    paths = re.findall(r'''["'](~?/[^"'\n]*)["']''', code) + [a for a in args if a.startswith('/') or a.startswith('~/')]
    if not paths:
        return [Deletion('interpreter-delete', ['<code>'], host, True, 'interpreter_delete_not_checkable: the code deletes without naming a path; use delete-guard rm')]
    return [_mk('interpreter-delete', list(dict.fromkeys(paths)), host, True, st)]


def _reads_script(words: list[str], hi: int) -> tuple[str, str | None] | None:
    """If this command runs what it reads on stdin as a script: ('shell' | 'interp', ssh target or None for the same machine)."""
    if hi >= len(words):  # `sudo -s <<EOF`: only options, so it runs a shell
        if words and os.path.basename(words[0]) in ('sudo', 'doas') and any(w in ('-s', '-i', '--shell', '--login') for w in words[1:]):
            return ('shell', None)
        return None
    head = os.path.basename(words[hi])
    rest = words[hi + 1:]
    ops = [w for w in rest if not w.startswith('-') or w == '-']
    dash_c = any(re.fullmatch(r'-[A-Za-z]*c[A-Za-z]*', w) for w in rest)
    if head in ('source', '.'):
        return ('shell', None) if ops[:1] and ops[0] in ('/dev/stdin', '/dev/fd/0', '-') else None
    if head == 'su':
        return None if dash_c else ('shell', None)
    if head in SHELL_WORDS:
        if dash_c:
            return None
        return ('shell', None) if ('-s' in rest or not ops or ops[0] in ('/dev/stdin', '-')) else None
    if INTERPRETER.match(head):
        if any(w in ('-c', '-e', '-E', '-r', '-R', '-p', '-B') for w in rest):
            return None
        return ('interp', None) if not ops or ops[0] == '-' else None
    if head == 'ssh':
        target, remote = _ssh_split(rest)
        if not remote:
            return ('shell', target or 'remote')
        if len(remote) == 1 and _multiword(remote[0]):
            try:
                remote = shlex.split(remote[0])
            except ValueError:
                remote = remote[0].split()
        r = _reads_script(remote, _head(remote))
        return (r[0], target or 'remote') if r else None
    return None


def _scan_heredocs(hds: list[dict], hstrs: list[str], words: list[str], hi: int, host: str | None, depth: int, st: _State,
                   nxt: list[str] | None = None) -> list[Deletion]:
    """Heredoc bodies and here-strings are scripts only when the command that owns them, or the next stage of its pipeline,
    runs stdin as a script (a shell, `source`, ssh to a shell or with no command, an interpreter reading stdin)."""
    found: list[Deletion] = []
    head = os.path.basename(words[hi]) if hi < len(words) else ''
    docker = head in ('docker', 'podman', 'nerdctl', 'docker-compose')
    runner = _reads_script(words, hi)
    if runner is None and nxt:
        runner = _reads_script(nxt, _head(nxt))
    for body, line in [(hd['body'], hd['line']) for hd in hds] + [(t, '') for t in hstrs]:
        r = runner
        if r is None and line:
            m = PIPE_RUNS.search(line)  # `{ cat <<EOF; } | sh`: a pipe on the opening line into a runner
            if m:
                r = ('shell', 'remote') if m.group('ssh') else ('interp', None) if m.group('py') else ('shell', None)
            elif docker and (RUNS_SHELL_LINE.search(line) or RUNS_INTERP_LINE.search(line)):
                r = ('shell', None)
        sub: list[Deletion] = []
        if r is not None:
            kind, target = r
            tgt = host if target is None else target
            if kind == 'shell':
                sub.extend(find_deletions(body, tgt, depth + 1, state=_State(None) if target is not None else st))
            else:
                sub.extend(_interp_deletions(body, [], tgt, st))
        if sub and docker:
            sub = [Deletion('container-rm', ['<in container>'], host, True, 'delete_inside_container_not_checkable: use delete-guard rm on the host path')]
        found.extend(sub)
    return found


_WRITES_FILE = re.compile(r'''(?:\btee\s+(?:-a\s+)?|>>?\s*(?!&))(["']?)([^\s"'<>|;&]+)\1''')


def _written_files(bodies: list[dict]) -> dict[str, str]:
    """Heredoc bodies that were written to a file on their own line (`cat <<'EOF' > x.sh`, `tee x.sh <<EOF`), by the file's
    base name (the same file is spelled x.sh, ./x.sh, /tmp/x.sh, scratch/x.sh)."""
    out: dict[str, str] = {}
    for b in bodies:
        if b.get('body'):
            for m in _WRITES_FILE.finditer(b['line']):
                out[os.path.basename(os.path.normpath(m.group(2)))] = b['body']
    return out


def _scan_docker(words: list[str], hi: int, host: str | None, depth: int) -> list[Deletion]:
    """docker / podman / compose. A delete that runs INSIDE a container (exec, run, compose run|exec) cannot be mapped to a
    host path, so it is refused; so are the commands that drop named volumes."""
    found: list[Deletion] = []
    head = os.path.basename(words[hi])
    rest = words[hi + 1:]
    i = 0
    while i < len(rest) and rest[i].startswith('-'):
        i += 2 if rest[i] in DOCKER_VALUE_FLAGS else 1
    sub = rest[i:]
    comp = None
    if head == 'docker-compose':
        comp = sub
    elif sub[:1] == ['compose']:
        j = 1
        while j < len(sub) and sub[j].startswith('-'):
            j += 2 if sub[j] in COMPOSE_VALUE_FLAGS else 1
        comp = sub[j:]
    if comp is not None:
        j = 0
        while j < len(comp) and comp[j].startswith('-'):
            j += 2 if comp[j] in COMPOSE_VALUE_FLAGS else 1
        comp = comp[j:]
    verbs = comp if comp is not None else (sub[1:] if sub[:1] == ['container'] else sub)
    if not verbs:
        return found
    if verbs[0] in ('exec', 'run'):
        if verbs[1:] and _scan_command(verbs[1:], host, depth + 1, _State(None), []):
            found.append(Deletion('container-rm', ['<in container>'], host, True, 'delete_inside_container_not_checkable: use delete-guard rm on the host path'))
    elif comp is None and (sub[:2] in (['volume', 'rm'], ['volume', 'prune']) or (sub[:2] == ['system', 'prune'] and '--volumes' in rest)):
        found.append(Deletion('volume-rm', ['<volume>'], host, True, 'volume_delete_not_checkable: named volumes cannot be mapped to host paths'))
    elif comp is not None and verbs[0] == 'down' and ('-v' in verbs or '--volumes' in verbs):
        found.append(Deletion('compose-down-v', ['<volumes>'], host, True, 'volume_delete_not_checkable: compose down -v deletes named volumes'))
    return found


def _scan_git(words: list[str], hi: int, host: str | None, st: _State) -> list[Deletion]:
    """`git clean -f` deletes untracked files in the work tree, and `git rm` (without --cached) deletes tracked ones (`git mv` and the rest are ordinary)."""
    rest = words[hi + 1:]
    cdir, i = None, 0
    while i < len(rest) and rest[i].startswith('-'):
        if rest[i] == '-C' and i + 1 < len(rest):
            cdir = rest[i + 1]
            i += 2
        elif rest[i] in ('-c', '--git-dir', '--work-tree', '--namespace', '--exec-path'):
            i += 2
        else:
            i += 1
    sub = rest[i:]
    before_dd = sub[1:sub.index('--')] if '--' in sub else sub[1:]  # after `--` every word is a path, `--cached` included
    flags = [x for x in before_dd if x.startswith('-')]
    if sub[:1] == ['rm']:
        if '--cached' in flags:
            return []
        paths = [x for x in _positionals(sub[1:]) if x not in ('--',)] or ['.']
        if cdir:
            paths = [x if x.startswith(('/', '~')) else cdir.rstrip('/') + '/' + x for x in paths]
        return [_mk('git-rm', paths, host, True, st)]
    if sub[:1] != ['clean']:
        return []
    force = any(x == '--force' or (not x.startswith('--') and 'f' in x) for x in flags)
    dry = any(x == '--dry-run' or (not x.startswith('--') and 'n' in x) for x in flags)
    return [_mk('git-clean', [cdir or '.'], host, True, st)] if force and not dry else []


def _dash_c_script(rest: list[str]) -> str | None:
    """The script of `sh -c SCRIPT`, also behind combined flags (`-lc`, `-ec`, `-ic`)."""
    for j, x in enumerate(rest):
        if re.fullmatch(r'-[A-Za-z]*c[A-Za-z]*', x):
            return rest[j + 1] if j + 1 < len(rest) else None
    return None


def find_deletions(script: str, host: str | None = None, depth: int = 0, cwd: str | None = None,
                   state: _State | None = None, shared: list[dict] | None = None) -> list[Deletion]:
    """Every delete this script would run, wherever it hides: after wrappers and shell keywords, inside ssh (quoted or
    not), sh -c, docker exec|run, compose run|exec, heredocs to a shell, and as rsync --delete, mv out of a directory,
    truncate, dd of=, find -delete, git clean, python / perl / node code. Relative targets are made absolute from `cwd`
    (the tool call's directory) and every literal `cd`; `~` and $HOME are this user's home."""
    found: list[Deletion] = []
    if depth > 8:
        return found
    st = state.copy() if state is not None else _State(cwd)
    text, bodies = _split_heredocs(script.replace('\r', '').replace('\\\n', ' '), shared)
    prev: list[str] | None = None
    cmds = _lex(text)
    for ci, (words, sep) in enumerate(cmds):
        if sep == '|' and prev:  # `echo "rm -rf x" | sh`: the text the left side prints is the script
            h = _head(words)
            hb = os.path.basename(words[h]) if h < len(words) else ''
            tgt = host
            runs = hb in SHELL_WORDS or hb == 'eval'
            if hb == 'ssh':
                tgt, remote = _ssh_split(words[h + 1:])
                runs = not remote
            if runs:
                for w in prev:
                    if _multiword(w):
                        found.extend(find_deletions(w, tgt, depth + 1, state=st if tgt == host else _State(None)))
        nxt = cmds[ci + 1][0] if ci + 1 < len(cmds) and cmds[ci + 1][1] == '|' else None
        found.extend(_scan_command(words, host, depth, st, bodies, nxt))
        prev = words
    return found


def _scan_command(words: list[str], host: str | None, depth: int, st: _State, bodies: list[dict],
                  nxt: list[str] | None = None) -> list[Deletion]:
    found: list[Deletion] = []
    hds = []
    hstrs: list[str] = []
    stdin_files: list[str] = []
    clean = []
    for w in words:
        m = _HDMARK.fullmatch(w)
        m2 = _STDIN_MARK.fullmatch(w)
        if isinstance(w, _HereStr):
            hstrs.append(str(w))
        elif m and int(m.group(1)) < len(bodies):
            hds.append(bodies[int(m.group(1))])
        elif m2:
            stdin_files.append(urllib.parse.unquote(m2.group(1)))
        else:
            clean.append(w)
    words = clean
    if len(words) >= 3 and words[0] == 'for' and words[2] == 'in':
        st.vars[words[1]] = words[3:]
        return found
    hi = _head(words)
    if hi >= len(words):
        found.extend(_scan_heredocs(hds, hstrs, words, hi, host, depth, st, nxt))  # `sudo -s <<EOF`
        for w in words + hstrs:  # a bare assignment: `c=rm`, `d=/mnt/x`, `out="$(ssh h 'rm -rf x')"`
            for m in re.finditer(r'\$\(', w):
                if _multiword(w) or len(w) > m.end():
                    found.extend(find_deletions(w[m.end():], host, depth + 1, state=st, shared=bodies))
            m = _ASSIGN.match(w)
            if m:
                st.vars[m.group(1)] = [m.group(2)]
        return found
    if words[hi].startswith('$') or '`' in words[hi]:  # a command named by a variable
        vals = _expand_target(words[hi], host, st, join_cwd=False)
        if len(vals) == 1 and '$' not in vals[0]:
            words = words[:hi] + vals[0].split() + words[hi + 1:]
            hi = _head(words)
        if hi >= len(words) or words[hi].startswith('$'):
            return [Deletion('dynamic-command', ['<dynamic>'], host, True, 'variable_command_not_checkable: the command is a shell variable; write the command')]
    head = os.path.basename(words[hi])
    wd = _wrapper_dir(words, hi, head)
    if wd is not None:  # `env -C /mnt/user/ai-models sh -c 'rm -rf *'` runs in that directory, not in the tool call's
        res = _expand_target(wd, host, st) if wd else []
        st = st.copy()
        st.cwd = res[0] if len(res) == 1 and res[0].startswith('/') else None
        st.alt = []
    found.extend(_scan_heredocs(hds, hstrs, words, hi, host, depth, st, nxt))
    for w in words + hstrs:  # "$(rm ...)" inside a quoted argument (or a here-string) still runs
        for m in re.finditer(r'\$\(', w):
            if _multiword(w) or len(w) > m.end():
                found.extend(find_deletions(w[m.end():], host, depth + 1, state=st, shared=bodies))
    if head in ('cd', 'pushd', 'popd'):
        # No cd is ever trusted to have worked, to have stayed in a subshell or to have gone where it says: the tool call's cwd stays one
        # candidate, and every place a cd may have gone becomes another. A relative target is judged in all of them; one unknown = refused.
        args = [x for x in words[hi + 1:] if x == '-' or not x.startswith('-')]
        if head == 'popd' or args == ['-'] or (host is not None and not args):
            dests: list[str | None] = [None]
        elif not args:
            dests = [_home()]
        else:
            dests = []
            for c in dict.fromkeys([st.cwd] + list(st.alt)):  # a relative cd is relative to wherever the earlier cds went
                part = _State(c, st.vars)
                res = _expand_target(args[0], host, part)
                dests.extend(r if (len(res) == 1 and r.startswith('/')) else None for r in res)
        for d in dests:
            if d not in st.alt:
                st.alt.append(d)
        return found
    if head in ('docker', 'podman', 'nerdctl', 'docker-compose'):
        found.extend(_scan_docker(words, hi, host, depth))
        return found
    if head == 'git':
        found.extend(_scan_git(words, hi, host, st))
        return found
    written = _written_files(bodies) if bodies else {}
    if written:  # a script this very command line wrote with a heredoc and now runs: `bash x.sh`, `./x.sh`, `source x.sh`, `bash < x.sh`
        ops = [w for w in words[hi + 1:] if not w.startswith('-')]
        runs = []  # (file, kind, ssh target)
        if head in SHELL_WORDS or head in ('source', '.'):
            if ops and not any(re.fullmatch(r'-[A-Za-z]*c[A-Za-z]*', w) for w in words[hi + 1:]):
                runs.append((ops[0], 'shell', None))
        elif INTERPRETER.match(head):
            if ops and not any(w in ('-c', '-e', '-E', '-r', '-R') for w in words[hi + 1:]):
                runs.append((ops[0], 'interp', None))
        elif head != 'ssh' and ('/' in words[hi] or os.path.basename(words[hi]) in written):
            runs.append((words[hi], 'shell', None))
        reader = _reads_script(words, hi)
        if reader:
            runs.extend((f, reader[0], reader[1]) for f in stdin_files)
        for name, kind, target in runs:
            body = written.get(os.path.basename(os.path.normpath(name)))
            if body is None:
                continue
            tgt = host if target is None else target
            if kind == 'interp':
                found.extend(_interp_deletions(body, [], tgt, st))
            else:
                found.extend(find_deletions(body, tgt, depth + 1, state=_State(None) if target is not None else st))
    if head in _GREP_HEADS and any(_runs_a_command(x) for x in words[hi + 1:]):  # `rg --pre rm . DIR` runs rm on every file it searches
        found.append(_mk('grep-pre', _positionals(words[hi + 1:]) or ['.'], host, True, st))
        return found
    if head in NON_DELETE_CONTEXT:  # echo / grep / sed / gh / cat ...: `rm` after them is text, not a command
        return found
    if head in RESCAN_HEADS:
        for w in words[hi + 1:]:
            if _multiword(w):
                found.extend(find_deletions(w, host, depth + 1, state=st, shared=bodies))
    for idx in range(hi, len(words)):
        w = words[idx]
        b = os.path.basename(w)
        rest = words[idx + 1:]
        before = {os.path.basename(x) for x in words[hi:idx]}
        strict = not (before & NON_DELETE_CONTEXT)
        if b in DELETE_VERBS:
            if not (idx > hi and head in ARGS_ONLY_HEADS):  # `rsync --exclude rm ...`: rm is an option value, not a command
                found.append(_mk(b, _positionals(rest), host, strict, st))
        elif b == 'rclone':
            found.extend(_rclone_deletions(rest, host, st))
        elif b == 'find':
            execs = any(x in ('-exec', '-execdir', '-ok', '-okdir') for x in rest)
            if '-delete' in rest or (execs and any(os.path.basename(x) in DELETE_VERBS for x in rest)):
                r = list(rest)
                while r and (r[0] in ('-H', '-L', '-P') or r[0].startswith('-O')):
                    r.pop(0)
                if r and r[0] == '-D':
                    r = r[2:]
                start = []
                for x in r:
                    if x.startswith('-') or x in ('(', ')', '!'):
                        break
                    start.append(x)
                found.append(_mk('find-delete', start or ['.'], host, True, st))
        elif b == 'xargs' and any(os.path.basename(x) in DELETE_VERBS or x in ('mv', 'rsync') for x in rest):
            found.append(Deletion('xargs-delete', ['<piped>'], host, True, 'piped_delete_not_checkable: use delete-guard rm with explicit paths'))
        elif b == 'rsync':
            del_flag = any(x == '--del' or x.startswith('--delete') for x in rest)
            rm_source = '--remove-source-files' in rest
            pos = _rsync_positionals(rest) if (del_flag or rm_source) else []
            if pos:
                def spec(s, verb):
                    m = re.match(r'^(?:([^/:@\s]+)@)?([^/:\s]+):(.*)$', s)  # host:/path  or  user@host:/path
                    if m:
                        return _mk(verb, [m.group(3) or '/'], m.group(2), True, st)
                    return _mk(verb, [s], host, True, st)
                if del_flag:
                    found.append(spec(pos[-1], 'rsync-delete'))
                if rm_source:
                    found.extend(spec(s, 'rsync-remove-source') for s in pos[:-1])
        elif b == 'mv':
            sources = _mv_sources(rest)
            if sources:
                found.append(_mk('mv-out', sources, host, strict, st, soft=True))
        elif b == 'tar' and '--remove-files' in rest:
            found.append(_mk('tar-remove-files', _positionals(rest), host, True, st))
        elif b == 'truncate':
            size = re.compile(r'^[+\-<>/%]?\d+[KMGTPEZY]?B?$', re.I)
            found.append(_mk('truncate', [x for x in _positionals(rest) if not size.match(x)], host, True, st))
        elif b == 'dd':
            found.append(_mk('dd-of', [x[3:] for x in rest if x.startswith('of=')], host, True, st))
        elif b == 'ssh':
            target, remote = _ssh_split(rest)
            if remote:  # ssh joins every word after the host with spaces and the remote shell re-parses the result
                found.extend(find_deletions(' '.join(remote), target, depth + 1, state=_State(None), shared=bodies))
            return found
        elif b in SHELL_WORDS:
            script = _dash_c_script(rest)
            if script is not None:
                found.extend(find_deletions(script, host, depth + 1, state=st, shared=bodies))
            else:  # `sh -s "..."`
                for x in rest:
                    if _multiword(x):
                        found.extend(find_deletions(x, host, depth + 1, state=st, shared=bodies))
            return found
        elif INTERPRETER.match(b):
            found.extend(_interp_deletions(' '.join(rest), rest, host, st))
            return found
    return found


def _probe_for(host: str | None, probe: Probe | None) -> Probe | None:
    """The probe that really looks at the machine this deletion runs on, else None (static judgement)."""
    if probe is None:
        return None
    if host is None:
        return probe if probe.host_label is None else None
    if probe.host_label is None:
        return None
    names = {norm_host(probe.host_label)} | {norm_host(a) for a in probe.aliases}
    return probe if norm_host(host) in names else None


# ---------------------------------------------------------------------------------------------------------------------
# The fail-closed backstop. The parser above is a tripwire: shell can spell a delete in more ways than any parser follows.
# This runs on the raw command text and does not depend on it.
# ---------------------------------------------------------------------------------------------------------------------
_DELETE_WORD = re.compile(r'(?<![\w.-])(?:rm|rmdir|shred|unlink|rimraf|truncate)(?![\w.-])|(?<![\w-])-delete(?![\w-])|--remove-files'
                          r'|--remove-source-files|(?<![\w-])--del(?:ete[\w-]*)?(?![\w-])|rmtree|remove_tree|rmSync|rmdirSync|unlinkSync'
                          r'|(?<![\w.-])rclone(?![\w.-])|' + DELETE_CODE.pattern)
_RUNNER_WORD = re.compile(r'(?<![\w.-])(?:ssh|sh|bash|zsh|dash|ash|ksh|eval|source|xargs|python[\d.]*|perl[\d.]*|node(?:js)?|ruby|php[\d.]*|deno|bun)(?![\w.-])')
_SSH_WORD = re.compile(r'(?<![\w.-])ssh(?![\w.-])')
_SEPARATORS = ';&|(\n'
_GREP_HEADS = {'grep', 'egrep', 'fgrep', 'rg', 'ag'}
_GREP_VALUE_FLAGS = {'-e', '--regexp', '-f', '--file', '-m', '--max-count', '-A', '-B', '-C', '--after-context', '--before-context', '--context', '-g', '--glob',
                     '-t', '-T', '--type', '--type-not', '--include', '--exclude', '--exclude-dir', '--include-dir', '-d', '--directories', '-D', '--devices',
                     '--label', '-j', '--threads', '--max-depth', '--ignore-file'}
_GREP_RUNS_COMMAND = ('--pre', '--pager', '--hostname-bin')  # rg --pre CMD / --pre-glob / --hostname-bin CMD, ag --pager CMD: the value is run


def _runs_a_command(word: str) -> bool:
    return word.startswith(_GREP_RUNS_COMMAND)


_GIT_VALUE_FLAGS = {'-C', '--git-dir', '--work-tree', '--namespace', '--exec-path'}


def _raw(command: str) -> str:
    return command.replace('\r', '').replace('\\\n', ' ')


def _tokens(seg: str, base: int) -> list[tuple[int, int, str]]:
    """(start, end, value) of the shell words of `seg`, in positions of the whole text. Lenient: an unterminated quote runs to the end and a stray
    closing quote (a segment cut out of an `ssh "a | grep x"` string) just ends the word."""
    out, i, n = [], 0, len(seg)
    while i < n:
        if seg[i].isspace():
            i += 1
            continue
        start, val, q = i, [], None
        while i < n:
            c = seg[i]
            if q:
                if c == q:
                    q = None
                elif c == '\\' and q == '"' and i + 1 < n:
                    i += 1
                    val.append(seg[i])
                else:
                    val.append(c)
            elif c.isspace():
                break
            elif c in '"\'':
                q = c
            elif c == '\\' and i + 1 < n:
                i += 1
                val.append(seg[i])
            else:
                val.append(c)
            i += 1
        out.append((base + start, base + i, ''.join(val)))
    return out


def _is_text_use(seg: str, base: int, pos: int) -> bool:
    """The delete word at `pos` is plain text, in one of two shapes only: inside the PATTERN argument of grep / egrep / fgrep / rg / ag
    (`rg 'rmSync|rmtree' dir`), or the `rm` of `git [-C D] rm --cached` (which touches the index, not the files). `seg` = the simple command
    that holds it, starting at `base`. Anything else (`man`, `git -c alias.x=!rm`, `docker rm`, `env -u gh rm` ...) counts as a delete word."""
    toks = _tokens(seg, base)
    k = 0
    while k < len(toks) and _ASSIGN.match(toks[k][2]):
        k += 1
    if k >= len(toks):
        return False
    head = os.path.basename(toks[k][2])
    rest = toks[k + 1:]
    inside = lambda t: t[0] <= pos < t[1]  # noqa: E731
    if head in _GREP_HEADS:
        if any(_runs_a_command(t[2]) for t in rest):
            return False
        patterns, plain, i = [], [], 0
        while i < len(rest):
            v = rest[i][2]
            if v == '--':
                plain.extend(rest[i + 1:])
                break
            if v in ('-e', '--regexp') and i + 1 < len(rest):
                patterns.append(rest[i + 1])
                i += 2
                continue
            if v.startswith('--regexp='):
                patterns.append(rest[i])
            elif v.startswith('-e') and not v.startswith('--'):
                patterns.append(rest[i])
            elif v in _GREP_VALUE_FLAGS:
                i += 1
            elif not v.startswith('-'):
                plain.append(rest[i])
            i += 1
        pat = patterns or plain[:1]
        return any(inside(t) and '$(' not in _raw_of(seg, base, t) and '`' not in _raw_of(seg, base, t) and '<(' not in _raw_of(seg, base, t) for t in pat)
    if head == 'git':
        i = 0
        while i < len(rest) and rest[i][2].startswith('-'):
            v = rest[i][2]
            if v.startswith(('-c', '--config-env')):
                return False  # a one-off alias or config can run anything
            i += 2 if v in _GIT_VALUE_FLAGS else 1
        if i < len(rest) and rest[i][2] == 'rm' and inside(rest[i]):
            after = rest[i + 1:]
            dd = next((k for k, t in enumerate(after) if t[2] == '--'), len(after))
            return any(t[2] == '--cached' for t in after[:dd])
    return False


def _raw_of(seg: str, base: int, tok: tuple[int, int, str]) -> str:
    return seg[tok[0] - base:tok[1] - base]


def _rclone_is_safe(seg: str, base: int, pos: int, guarded: list[str] | None) -> bool:
    """A bare `rclone` word is only a delete word when its arguments say so: a deleter subcommand, --remove-source-files or --delete-* with a
    LOCAL path. `rclone sync /mnt/user/appdata remote:bk` reads the source; `rclone copy ...` writes only the remote. A risky rclone is never
    exempt when a REMOTE-looking argument names a guarded root (`purge loc:/mnt/user/ai-models/b`, where `loc` is a `type = local` remote), nor when
    `guarded` is None (the cheap pre-check)."""
    toks = [t for t in _tokens(seg, base) if t[1] > pos]
    if not toks:
        return False
    first = toks[0][2]
    at = pos - base
    if seg[at - 1:at] == '/' and seg[at + 6:at + 7] == '/' and os.path.basename(first) != 'rclone' and not any(c.isspace() for c in first):
        return True  # a directory called rclone in a path (`--config /boot/config/plugins/rclone/.rclone.conf`), not the command
    words = [t[2] for t in toks]
    if os.path.basename(words[0]) != 'rclone':
        return False
    rest = words[1:]
    risky = any(w in RCLONE_SUBS or w == '--remove-source-files' or w.startswith('--delete') for w in rest)
    if not risky:
        return not any('$' in w or '`' in w for w in rest)
    if guarded is None:
        return False
    for w in rest:
        if not w.startswith('-') and not _RCLONE_ONTHEFLY_LOCAL.match(w) and re.match(r'^[^/:\s]*:', w) and _protected_mentioned(w, guarded):
            return False
    return not _rclone_deletions(rest, None, _State(None))


def _delete_words(raw: str, guarded: list[str] | None = None) -> int:
    """How many delete-family words the raw text holds, one linear pass. A word is not counted only when it is text in one of the two narrow
    shapes of `_is_text_use` (judged twice: with every `;|&(` and newline as a command boundary, inside an `ssh "a | grep x"` string too,
    and with only the unquoted ones, for `rg 'rmSync|rmtree' dir`). The parser never lowers this count."""
    seps, outer, q, i, n = [], [], None, 0, len(raw)
    while i < n:
        c = raw[i]
        if q:
            if c == '\\' and q == '"':
                i += 1
            elif c == q:
                q = None
        elif c in '"\'':
            q = c
        elif c == '\\':
            i += 1
        if c in _SEPARATORS and i < n:
            seps.append(i)
            if not q:
                outer.append(i)
        i += 1
    count = 0
    for m in _DELETE_WORD.finditer(raw):
        text = False
        is_rclone = m.group(0) == 'rclone'
        for table in ((outer,) if is_rclone else (seps, outer)):  # a quoted `|` must not cut the risky subcommand off an rclone
            k = bisect.bisect_left(table, m.start())
            start = table[k - 1] + 1 if k else 0
            end = table[k] if k < len(table) else n
            seg = raw[start:end]
            if is_rclone:
                if _rclone_is_safe(seg, start, m.start(), guarded):
                    text = True
                    break
            elif _is_text_use(seg, start, m.start()):
                text = True
                break
        if not text:
            count += 1
    return count


def _protected_mentioned(raw: str, guarded: list[str]) -> str | None:
    for g in guarded:
        pat = r'(?<![\w.~-])' + re.escape(g) + (r'(?![\w.-])' if g.startswith('/') else r'(?![\w.-])')
        if re.search(pat, raw):
            return g
    return None


def _unparseable(raw: str) -> bool:
    text, _ = _split_heredocs(raw)
    return not _shlex_words(_prep(text))[1]


def _needs_backstop(command: str) -> bool:
    """Cheap pre-check for the hook: anything to look at at all?"""
    raw = _raw(command)
    return _delete_words(raw) > 0 or (_RUNNER_WORD.search(raw) is not None and _unparseable(raw))


def _backstop(command: str, found: list[Deletion], verdicts: list[Verdict], guarded: list[str]) -> list[Verdict]:
    raw = _raw(command)
    n_delete = _delete_words(raw, guarded)
    root = _protected_mentioned(raw, guarded)
    ssh = _SSH_WORD.search(raw) is not None
    out: list[Verdict] = []
    if (n_delete or _RUNNER_WORD.search(raw)) and _unparseable(raw):
        out.append(Verdict('<command>', ['backstop: the quotes in this command do not balance, so it cannot be read reliably, and it contains a delete word, '
                                         'ssh, a shell or an interpreter. Rewrite it (put text in a file and pass --body-file / -F)']))
    if n_delete and (root or ssh) and not any(v.reasons for v in verdicts):
        what = 'the protected path "%s"' % root if root else 'ssh'
        out.append(Verdict('<command>', ['backstop: a delete word (rm, unlink, rmtree, -delete, --delete ...) and %s both appear in this command. Whatever the '
                                         'parser made of it, that is refused: it can only make this stricter. If this is only text (a commit or PR message), rephrase '
                                         'it or put it in a file and pass --body-file / -F; otherwise list the paths with `delete-guard rm`' % what]))
    return out


_APPROVED_CLI_BAD = re.compile(r'[;|&<>()$`\n\r\\{}#!]')
_APPROVED_CLI_OPTIONS = {'--approved', '--host'}  # each takes a value; --json takes none. Nothing that picks the signers, the guarded roots or the probe.


def _approved_cli(command: str, cwd: str | None) -> bool:
    """The one command the hook lets through although it holds a delete word and a guarded path: exactly ONE bare invocation of THIS script,
    `delete-guard rm [--approved LIST] [--host H] [--json] PATH...` (or `python3 .../delete_guard.py rm ...`), with no chaining, substitution,
    redirection, variable, comment or other option. The CLI then checks every path against the signed list and the live bind sources and deletes only
    if all pass, so the safe path stays usable under the hook. A fake script of the same name does not count: it must be this very file."""
    raw = command.strip()
    if not raw or _APPROVED_CLI_BAD.search(raw):
        return False
    try:
        words = shlex.split(raw)
    except ValueError:
        return False
    if words and re.fullmatch(r'python[\d.]*', os.path.basename(words[0])):
        words = words[1:]
    if len(words) < 3 or words[1] != 'rm':
        return False
    tok = words[0]
    cand = tok if '/' in tok else shutil.which(tok)
    if not cand:
        return False
    if not os.path.isabs(cand):
        if not cwd:
            return False
        cand = os.path.join(cwd, cand)
    if os.path.realpath(cand) != os.path.realpath(__file__):
        try:  # another checkout of the same file (a worktree) is fine; a modified copy is not
            if not filecmp.cmp(cand, __file__, shallow=False):
                return False
        except OSError:
            return False
    paths, i = [], 2
    while i < len(words):
        w = words[i]
        if w == '--json':
            pass
        elif w in _APPROVED_CLI_OPTIONS and i + 1 < len(words) and not words[i + 1].startswith('-'):
            i += 1
        elif w.split('=', 1)[0] in _APPROVED_CLI_OPTIONS and '=' in w:
            pass
        elif w.startswith('-'):
            return False
        else:
            paths.append(w)
        i += 1
    return bool(paths)


def check_command(command: str, approved: Approved, probe: Probe | None, guarded: list[str],
                  bind_sources: list[str] | None = None, cwd: str | None = None) -> list[Verdict]:
    if _approved_cli(command, cwd):
        return []  # the CLI itself checks and deletes; see _approved_cli
    verdicts: list[Verdict] = []
    found = find_deletions(command, cwd=cwd)
    for d in found:
        if d.unmappable:
            verdicts.append(Verdict(' '.join(d.targets), [d.unmappable]))
            continue
        # A relative target that could not be made absolute (no cwd known) is a refusal only for a real delete in command
        # position (`cd $X && rm -rf *`). For `mv a b` and the like a relative word is not something we can judge.
        rel_refuse = d.verb in DELETE_VERBS | {'find-delete', 'git-clean', 'git-rm', 'grep-pre', 'tar-remove-files', 'truncate'} and d.strict
        real = [t for t in d.targets if t.startswith('/') or rel_refuse or _bad_syntax(t) or any(c in GLOB_CHARS for c in t)]
        if not real:
            continue
        use = _probe_for(d.host, probe)
        bs = bind_sources if use is probe else None
        vs = check_targets(real, approved, use, guarded, bs)
        if d.host is not None and use is None:
            for v in vs:
                if v.reasons and not any(r.startswith(('glob_in_static', 'top_level')) for r in v.reasons):
                    v.reasons.append('remote_host_not_probed: runs on %s; run the guard with --host %s to check that machine' % (d.host, d.host))
        verdicts.extend(vs)
    verdicts.extend(_backstop(command, found, verdicts, guarded))
    return verdicts


# ---------------------------------------------------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------------------------------------------------
def _mk_probe(args) -> Probe | None:
    if getattr(args, 'static', False):
        return None
    if args.host:
        return SshProbe(args.host, args.ssh_opt, args.host_alias)
    return Probe(args.root or os.environ.get('DELETE_GUARD_ROOT', ''), docker=shlex.split(os.environ.get('DELETE_GUARD_DOCKER', 'docker')))


def _report(verdicts: list[Verdict], as_json: bool) -> int:
    bad = [v for v in verdicts if not v.ok]
    if as_json:
        print(json.dumps([{'path': v.path, 'ok': v.ok, 'reasons': v.reasons} for v in verdicts]))
    else:
        for v in bad:
            for r in v.reasons:
                print('REFUSED %s: %s' % (v.path, r), file=sys.stderr)
        if not bad:
            print('delete-guard: %d target(s) pass' % len(verdicts), file=sys.stderr)
        else:
            print('delete-guard: refused %d of %d target(s); nothing deleted' % (len(bad), len(verdicts)), file=sys.stderr)
    return 1 if bad else 0


def _rm_argv(args, paths: list[str]) -> list[str]:
    if args.host:
        return ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=20'] + args.ssh_opt + [args.host,
                'rm -rf --one-file-system -- ' + ' '.join(shlex.quote(p) for p in paths)]
    root = args.root or os.environ.get('DELETE_GUARD_ROOT', '')
    flag = ['--one-file-system'] if sys.platform.startswith('linux') else []
    return ['rm', '-rf'] + flag + ['--'] + [root + p for p in paths]


def _build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(prog='delete-guard', description=__doc__.split('\n')[0])
    sub = ap.add_subparsers(dest='cmd', required=True)

    def common(p):
        p.add_argument('--approved', help='owner-approved list (TSV, see README); must be signed or root-owned')
        p.add_argument('--allowed-signers', default=os.environ.get('DELETE_GUARD_ALLOWED_SIGNERS'),
                       help='ssh-keygen allowed_signers file: the list must carry a valid <list>.sig (namespace delete-guard)')
        p.add_argument('--signer', default='owner', help='principal name in allowed_signers (default owner)')
        p.add_argument('--protected', help='guarded roots file (default: built-in)')
        p.add_argument('--host', help='check (and act on) another host over ssh; probes are read-only')
        p.add_argument('--host-alias', action='append', default=[], help='another name commands use for --host (repeatable)')
        p.add_argument('--ssh-opt', action='append', default=shlex.split(os.environ.get('DELETE_GUARD_SSH_OPTS', '')),
                       help='extra ssh option, repeatable (e.g. -oHostKeyAlias=name); env DELETE_GUARD_SSH_OPTS')
        p.add_argument('--root', help='filesystem prefix (tests)')
        p.add_argument('--json', action='store_true')
    p1 = sub.add_parser('check', help='check explicit paths/globs')
    common(p1)
    p1.add_argument('paths', nargs='+')
    p2 = sub.add_parser('check-command', help='scan a shell command string for deletes and check their targets')
    common(p2)
    p2.add_argument('--static', action='store_true', help='no probes: globs and guarded paths are refused')
    p2.add_argument('--cwd', help='directory the command runs in (relative targets are resolved against it; default: refuse them)')
    p2.add_argument('command')
    p3 = sub.add_parser('rm', help='check, re-check, then delete (rm -rf --one-file-system) only if everything passes')
    common(p3)
    p3.add_argument('paths', nargs='+')
    p4 = sub.add_parser('hook', help='Claude Code PreToolUse hook: reads the tool JSON on stdin, exit 2 refuses (also on ANY error)')
    common(p4)
    p4.add_argument('--static', action='store_true')
    p4.add_argument('--cwd', help='directory to use when the hook payload has no cwd (default: relative targets are refused)')
    return ap


def _load(args):
    guarded = load_protected(args.protected)
    approved = load_approved(args.approved, allowed_signers=args.allowed_signers, signer=args.signer)
    return guarded, approved, _mk_probe(args)


def _run_hook(args) -> int:
    """Exit 2 blocks the tool call. EVERY other outcome that is not a clean pass must also be 2 (a hook fails closed)."""
    budget = DEFAULT_DEADLINE

    def _out_of_time(signum, frame):
        raise DeadlineExceeded('deadline of %ds exceeded' % budget)
    try:
        budget = _deadline_seconds()
        try:
            signal.signal(signal.SIGALRM, _out_of_time)
            signal.alarm(budget)
        except (AttributeError, ValueError, OSError):  # no SIGALRM here: the README timeout is the only budget
            pass
        try:
            payload = json.load(sys.stdin)
        except ValueError as exc:
            print('delete-guard hook: unreadable payload (%s); blocking' % exc, file=sys.stderr)
            return 2
        if not isinstance(payload, dict) or not isinstance(payload.get('tool_input', {}), dict):
            print('delete-guard hook: unexpected payload shape; blocking', file=sys.stderr)
            return 2
        command = payload.get('tool_input', {}).get('command')
        if command is None:
            return 0
        if not isinstance(command, str):
            print('delete-guard hook: command is not a string; blocking', file=sys.stderr)
            return 2
        cwd = payload.get('cwd') if isinstance(payload.get('cwd'), str) and payload.get('cwd', '').startswith('/') else getattr(args, 'cwd', None)
        if _approved_cli(command, cwd) or (not find_deletions(command, cwd=cwd) and not _needs_backstop(command)):
            return 0
        guarded, approved, probe = _load(args)
        rc = _report(check_command(command, approved, probe, guarded, cwd=cwd), False)
        if rc:
            print('delete-guard: the command was NOT run. List each path with its size in the owner-approved file (see tools/delete-guard/README.md), '
                  'then run exactly one bare command: `delete-guard rm --approved LIST PATH...` (nothing chained, no $(...), no other options). '
                  'A delete word next to a guarded path or ssh in any other command is refused whatever the list says.', file=sys.stderr)
            return 2
        return 0
    except BaseException as exc:  # noqa: BLE001 - a hook must never fail open
        if isinstance(exc, SystemExit) and exc.code == 0:
            return 0
        if isinstance(exc, DeadlineExceeded):
            print('delete-guard hook: %s while checking the command; blocking (the command was NOT run)' % exc, file=sys.stderr)
            return 2
        print('delete-guard hook: %s: %s; blocking' % (type(exc).__name__, exc), file=sys.stderr)
        return 2
    finally:
        try:
            signal.alarm(0)  # a late alarm must not kill the process after the verdict
        except (AttributeError, ValueError, OSError):
            pass


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    if args.cmd == 'hook':
        return _run_hook(args)
    try:
        guarded, approved, probe = _load(args)
        if args.cmd == 'check':
            return _report(check_targets(args.paths, approved, probe, guarded), args.json)
        if args.cmd == 'check-command':
            return _report(check_command(args.command, approved, probe, guarded, cwd=args.cwd), args.json)
        if args.cmd == 'rm':
            first = check_targets(args.paths, approved, probe, guarded)
            if _report(first, args.json):
                return 1
            # Re-check immediately before deleting: a container may have started since the first look.
            second = check_targets([v.path for v in first], approved, probe, guarded)
            if _report(second, args.json):
                print('delete-guard: state changed between the check and the delete; aborting', file=sys.stderr)
                return 1
            return subprocess.run(_rm_argv(args, [v.path for v in second])).returncode
    except ProbeError as exc:
        print('REFUSED: %s (fail closed: nothing deleted)' % exc, file=sys.stderr)
        return 1
    except Exception as exc:  # noqa: BLE001 - fail closed
        print('REFUSED: %s: %s (fail closed: nothing deleted)' % (type(exc).__name__, exc), file=sys.stderr)
        return 1
    return 2


if __name__ == '__main__':
    sys.exit(main())
