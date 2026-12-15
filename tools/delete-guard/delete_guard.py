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
import json
import os
import re
import shlex
import shutil
import socket
import subprocess
import sys
from dataclasses import dataclass, field
from datetime import datetime, timezone

MARKER = 'README.PROTECTED'
DELETE_VERBS = {'rm', 'unlink', 'rmdir', 'shred'}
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
            return []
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
        script = ('command -v docker >/dev/null 2>&1 || exit 4; ids=$(docker ps -aq --no-trunc) || exit 3; '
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
    return os.path.normpath(path) if path else path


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


def verify_list_trust(path: str, allowed_signers: str | None, signer: str = 'owner') -> str:
    """'' when the list can be trusted, else the reason. Trusted = signed by an allowed owner key (ssh-keygen -Y) or
    owned by root and not writable by group/other. An agent can write any file; it cannot forge either of these."""
    if allowed_signers:
        sig = path + '.sig'
        if not os.path.exists(sig):
            return 'approved_list_not_signed: %s is missing' % sig
        try:
            with open(path, 'rb') as fh:
                r = subprocess.run(['ssh-keygen', '-Y', 'verify', '-f', allowed_signers, '-I', signer, '-n', 'delete-guard', '-s', sig],
                                   stdin=fh, capture_output=True, text=True, timeout=30)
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
        if trust != 'any':
            why = verify_list_trust(path, allowed_signers, signer)
            if why:
                result.error = why
                return result
        with open(path, encoding='utf-8') as fh:
            lines = fh.read().splitlines()
    except OSError as exc:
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


def _lex(script: str) -> list[list[str]]:
    """Split a shell snippet into simple commands (lists of words). Unbalanced quotes: fall back to whitespace split."""
    script = script.replace('\r', '').replace('\\\n', ' ').replace('\n', ' ; ')
    try:
        lex = shlex.shlex(script, posix=True, punctuation_chars=True)
        lex.whitespace_split = True
        lex.commenters = ''
        words = list(lex)
    except ValueError:
        words = script.split()
    commands, cur = [], []
    for w in words:
        if w and set(w) <= set(';&|()') or w in ('&&', '||'):
            if cur:
                commands.append(cur)
            cur = []
        elif w and set(w) <= set('<>'):
            continue
        else:
            cur.append(w)
    if cur:
        commands.append(cur)
    return commands


def _positionals(words: list[str]) -> list[str]:
    out, after_dd = [], False
    for w in words:
        if after_dd or not w.startswith('-'):
            if w not in ('{}', '+', '\\;', ';'):
                out.append(w)
        elif w == '--':
            after_dd = True
    return out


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


def find_deletions(script: str, host: str | None = None, depth: int = 0) -> list[Deletion]:
    """Every delete this script would run, wherever it hides: after wrappers and shell keywords, inside ssh (quoted or
    not), sh -c, docker exec, and as rsync --delete, mv out of a directory, truncate, dd of=, python rmtree."""
    found: list[Deletion] = []
    if depth > 8:
        return found
    for words in _lex(script):
        found.extend(_scan_words(words, host, depth))
    return found


def _scan_words(words: list[str], host: str | None, depth: int) -> list[Deletion]:
    found: list[Deletion] = []
    for idx, w in enumerate(words):
        b = os.path.basename(w)
        rest = words[idx + 1:]
        before = {os.path.basename(x) for x in words[:idx]}
        strict = not (before & NON_DELETE_CONTEXT)
        if b in DELETE_VERBS:
            found.append(Deletion(b, _positionals(rest), host, strict))
        elif b == 'find' and ('-delete' in rest or any(os.path.basename(x) in DELETE_VERBS for x in rest) and '-exec' in rest):
            start = []
            for x in rest:
                if x.startswith('-') or x in ('(', ')', '!'):
                    break
                start.append(x)
            found.append(Deletion('find-delete', start or ['.'], host, True))
        elif b == 'xargs' and any(os.path.basename(x) in DELETE_VERBS or x in ('mv', 'rsync') for x in rest):
            found.append(Deletion('xargs-delete', ['<piped>'], host, True, 'piped_delete_not_checkable: use delete-guard rm with explicit paths'))
        elif b == 'rsync' and any(x.startswith('--delete') or x == '--remove-source-files' for x in rest):
            pos = _positionals([x for x in rest])
            if pos:
                dest = pos[-1]
                m = re.match(r'^(?:([^/:@\s]+)@)?([^/:\s]+):(.*)$', dest)
                if m:  # host:/path  or  user@host:/path
                    found.append(Deletion('rsync-delete', [m.group(3) or '/'], m.group(2), True))
                else:
                    found.append(Deletion('rsync-delete', [dest], host, True))
        elif b == 'mv':
            pos = _positionals(rest)
            if '-t' in rest or len(pos) < 2:
                sources = pos
            else:
                sources = pos[:-1]
            if sources:
                found.append(Deletion('mv-out', sources, host, strict))
        elif b == 'truncate':
            found.append(Deletion('truncate', [x for x in _positionals(rest) if x.startswith('/')], host, True))
        elif b == 'dd':
            found.append(Deletion('dd-of', [x[3:] for x in rest if x.startswith('of=')], host, True))
        elif b == 'ssh':
            target, remote = _ssh_split(rest)
            if remote:
                found.extend(find_deletions(remote[0], target, depth + 1) if len(remote) == 1 else _scan_words(remote, target, depth + 1))
            break
        elif b == 'docker' or b == 'podman':
            sub = [x for x in rest if not x.startswith('-')]
            if sub[:1] == ['exec']:
                inner = rest[rest.index(sub[0]) + 1:]
                if any(os.path.basename(x) in DELETE_VERBS or (' ' in x and re.search(r'\b(rm|unlink|rmdir|shred)\b', x)) for x in inner):
                    found.append(Deletion('container-rm', ['<in container>'], host, True,
                                          'delete_inside_container_not_checkable: use delete-guard rm on the host path'))
            elif sub[:2] in (['volume', 'rm'], ['volume', 'prune'], ['system', 'prune']) and (sub[:2] != ['system', 'prune'] or '--volumes' in rest):
                found.append(Deletion('volume-rm', ['<volume>'], host, True, 'volume_delete_not_checkable: named volumes cannot be mapped to host paths'))
            elif 'down' in sub and ('-v' in rest or '--volumes' in rest):
                found.append(Deletion('compose-down-v', ['<volumes>'], host, True, 'volume_delete_not_checkable: compose down -v deletes named volumes'))
            break
        elif b.startswith('python'):
            code = rest[rest.index('-c') + 1] if '-c' in rest and rest.index('-c') + 1 < len(rest) else ''
            if re.search(r'rmtree|os\.remove|os\.unlink|os\.rmdir|\.unlink\(|shutil\.move|os\.rename', code):
                paths = re.findall(r'''["'](/[^"']+)["']''', code)
                found.append(Deletion('python-delete', paths or ['<python>'], host, True, '' if paths else 'python_delete_not_checkable'))
        if b in SHELL_WORDS and '-c' in rest and rest.index('-c') + 1 < len(rest):
            found.extend(find_deletions(rest[rest.index('-c') + 1], host, depth + 1))
            break
        if (' ' in w or ';' in w or '\n' in w or '|' in w) and b not in DELETE_VERBS:
            found.extend(find_deletions(w, host, depth + 1))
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


def check_command(command: str, approved: Approved, probe: Probe | None, guarded: list[str],
                  bind_sources: list[str] | None = None) -> list[Verdict]:
    verdicts: list[Verdict] = []
    for d in find_deletions(command):
        if d.unmappable:
            verdicts.append(Verdict(' '.join(d.targets), [d.unmappable]))
            continue
        # A relative target is a refusal only for a real delete in command position (`cd X && rm -rf *`). For `git rm f`,
        # `docker rm web`, `mv a b` and the like a relative word is not something we can or need to judge.
        rel_refuse = d.verb in DELETE_VERBS | {'find-delete'} and d.strict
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
    p2.add_argument('command')
    p3 = sub.add_parser('rm', help='check, re-check, then delete (rm -rf --one-file-system) only if everything passes')
    common(p3)
    p3.add_argument('paths', nargs='+')
    p4 = sub.add_parser('hook', help='Claude Code PreToolUse hook: reads the tool JSON on stdin, exit 2 refuses (also on ANY error)')
    common(p4)
    p4.add_argument('--static', action='store_true')
    return ap


def _load(args):
    guarded = load_protected(args.protected)
    approved = load_approved(args.approved, allowed_signers=args.allowed_signers, signer=args.signer)
    return guarded, approved, _mk_probe(args)


def _run_hook(args) -> int:
    """Exit 2 blocks the tool call. EVERY other outcome that is not a clean pass must also be 2 (a hook fails closed)."""
    try:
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
        if not find_deletions(command):
            return 0
        guarded, approved, probe = _load(args)
        rc = _report(check_command(command, approved, probe, guarded), False)
        if rc:
            print('delete-guard: the command was NOT run. List each path with its size in the owner-approved file '
                  '(see tools/delete-guard/README.md) and use `delete-guard rm`.', file=sys.stderr)
            return 2
        return 0
    except BaseException as exc:  # noqa: BLE001 - a hook must never fail open
        if isinstance(exc, SystemExit) and exc.code == 0:
            return 0
        print('delete-guard hook: %s: %s; blocking' % (type(exc).__name__, exc), file=sys.stderr)
        return 2


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    if args.cmd == 'hook':
        return _run_hook(args)
    try:
        guarded, approved, probe = _load(args)
        if args.cmd == 'check':
            return _report(check_targets(args.paths, approved, probe, guarded), args.json)
        if args.cmd == 'check-command':
            return _report(check_command(args.command, approved, probe, guarded), args.json)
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
