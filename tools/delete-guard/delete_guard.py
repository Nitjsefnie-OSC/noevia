#!/usr/bin/env python3
"""delete-guard: refuse destructive deletes of guarded data unless the owner approved that exact path and size.

Written after the 2026-12-11 incident: an agent ran `rm -rf <share>/*` behind a guard that looked at `docker ps
{{.Mounts}}` (which shows no bind sources), and wiped the only copy of a model archive that a running container had
mounted. Nothing here is clever; it is a set of boring checks every agent delete tool shares:

  1. Resolve what the path REALLY is: realpath, device:inode, and every alias of an Unraid user-share path
     (/mnt/user/<x>, /mnt/user0/<x>, /mnt/<pool>/<x>, /mnt/diskN/<x>).
  2. Refuse anything that is, contains or sits inside a bind source of ANY container (running or stopped), read with
     `docker inspect`, never from `docker ps` text.
  3. Refuse anything that is, contains or sits under a directory holding a README.PROTECTED marker.
  4. Refuse anything under a guarded root (protected-paths.txt) that is not listed in an owner-approved file with its
     size, marked sole_copy=no, and not larger now than the owner was shown.
  5. Never expand a glob on the guarded paths blindly: globs are expanded, each match is checked, ONE refusal refuses
     the whole command.

Python 3 standard library only. Same code runs locally or against another host over ssh (--host): the probes are the
only part that touches the machine, and they are read-only.
"""
from __future__ import annotations

import argparse
import fnmatch
import json
import os
import re
import shlex
import subprocess
import sys
from dataclasses import dataclass, field

MARKER = 'README.PROTECTED'
DELETE_VERBS = {'rm', 'unlink', 'rmdir', 'shred'}
WRAPPERS = {'sudo', 'nohup', 'time', 'env', 'nice', 'ionice', 'command', 'exec', 'timeout', 'stdbuf', 'doas'}
SHELLS = {'sh', 'bash', 'zsh', 'dash', 'ash', 'ksh'}
USERSHARE_SKIP = {'user', 'user0', 'disks', 'remotes', 'addons', 'rootshare'}
SIZE_SLACK = 1.05  # the path may have grown 5 % since the owner saw its size
GLOB_CHARS = set('*?[')
SAFE_PATH = re.compile(r'^[A-Za-z0-9_@%+=:,.~/*?\[\]\- ]+$')


# ---------------------------------------------------------------------------------------------------------------------
# Probes: the only code that looks at a machine. All read-only.
# ---------------------------------------------------------------------------------------------------------------------
class ProbeError(RuntimeError):
    """A probe could not look at the machine. Always a refusal, never a pass."""


class Probe:
    """Reads facts about paths. `root` prefixes every filesystem path (tests; a mounted copy of a host)."""

    def __init__(self, root: str = '', docker: list[str] | None = None, allow_no_docker: bool = False):
        self.root = os.path.realpath(root) if root else ''
        self.docker = docker if docker is not None else ['docker']
        self.allow_no_docker = allow_no_docker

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

    def du_bytes(self, path: str) -> int:
        total = 0
        base = self._p(path)
        if os.path.islink(base) or os.path.isfile(base):
            return os.lstat(base).st_size
        for dirpath, dirnames, filenames in os.walk(base):
            for name in filenames + dirnames:
                try:
                    st = os.lstat(os.path.join(dirpath, name))
                    if not os.path.isdir(os.path.join(dirpath, name)) or os.path.islink(os.path.join(dirpath, name)):
                        total += st.st_size
                except OSError:
                    pass
        return total

    def glob(self, pattern: str) -> list[str]:
        import glob as _glob
        return sorted(self._unp(m) for m in _glob.glob(self._p(pattern)))

    def listdir(self, path: str) -> list[str]:
        try:
            return sorted(os.listdir(self._p(path)))
        except OSError:
            return []

    def markers_below(self, path: str, depth: int = 4) -> list[str]:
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
        """Bind sources of every container (running or not), from `docker inspect`. None = docker not usable."""
        try:
            ids = subprocess.run(self.docker + ['ps', '-aq', '--no-trunc'], capture_output=True, text=True, timeout=60)
            if ids.returncode != 0:
                return None
            ids_list = ids.stdout.split()
            if not ids_list:
                return []
            fmt = '{{range .Mounts}}{{if eq .Type "bind"}}{{.Source}}{{"\\n"}}{{end}}{{end}}'
            out = subprocess.run(self.docker + ['inspect', '-f', fmt] + ids_list, capture_output=True, text=True, timeout=120)
            if out.returncode != 0:
                return None
            return sorted({line for line in out.stdout.splitlines() if line})
        except (OSError, subprocess.TimeoutExpired):
            return None


class SshProbe(Probe):
    """The same probes run on another host over ssh with fixed, quoted read-only commands (no python needed there)."""

    def __init__(self, host: str, ssh_opts: list[str] | None = None, allow_no_docker: bool = False):
        super().__init__('', ['docker'], allow_no_docker)
        self.host = host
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

    def du_bytes(self, path):
        r = self._run('du -sb -- "$1" | cut -f1', path)
        return int(r.stdout.strip() or 0)

    def glob(self, pattern):
        if not SAFE_PATH.match(pattern):
            raise ValueError('refusing to send an unusual glob to the host: %r' % pattern)
        r = self._run('for f in $1; do [ -e "$f" ] || [ -L "$f" ] && printf "%s\\n" "$f"; done', pattern)
        return sorted(line for line in r.stdout.splitlines() if line)

    def listdir(self, path):
        r = self._run('ls -A -- "$1"', path)
        return sorted(r.stdout.splitlines())

    def markers_below(self, path, depth=4):
        r = self._run('find "$1" -maxdepth "$2" -name README.PROTECTED -type f 2>/dev/null', path, str(depth + 1))
        return sorted(os.path.dirname(line) for line in r.stdout.splitlines() if line)

    def marker_at(self, directory):
        return self._run('test -e "$1/README.PROTECTED"', directory).returncode == 0

    def bind_sources(self):
        script = ('ids=$(docker ps -aq --no-trunc) || exit 3; [ -z "$ids" ] && exit 0; '
                  'docker inspect -f \'{{range .Mounts}}{{if eq .Type "bind"}}{{.Source}}{{"\\n"}}{{end}}{{end}}\' $ids')
        r = self._run(script)
        return sorted({line for line in r.stdout.splitlines() if line}) if r.returncode == 0 else None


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


def aliases(path: str, probe: Probe | None) -> list[str]:
    """The path itself, its realpath and, for an Unraid user-share path, every real location that holds it."""
    out = [norm(path)]
    if probe is not None:
        rp = probe.realpath(path)
        if rp not in out:
            out.append(rp)
    m = re.match(r'^/mnt/(user0?)/(.+)$', norm(path))
    if m and probe is not None:
        rest = m.group(2)
        for entry in probe.listdir('/mnt'):
            if entry in USERSHARE_SKIP:
                continue
            cand = '/mnt/%s/%s' % (entry, rest)
            if probe.exists(cand):
                out.append(cand)
                rp = probe.realpath(cand)
                if rp not in out:
                    out.append(rp)
    return list(dict.fromkeys(out))


def within(child: str, parent: str) -> bool:
    child, parent = norm(child).rstrip('/'), norm(parent).rstrip('/')
    return child == parent or child.startswith(parent + '/')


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


@dataclass
class Approved:
    approver: str = ''
    items: dict[str, Approval] = field(default_factory=dict)
    error: str = ''


def load_approved(path: str | None) -> Approved:
    """TSV: `# approved-by: <who and when>` header, then `path<TAB>bytes<TAB>sole_copy<TAB>note[<TAB>mount_ack]`."""
    result = Approved()
    if not path:
        result.error = 'no_approved_list'
        return result
    try:
        with open(path, encoding='utf-8') as fh:
            lines = fh.read().splitlines()
    except OSError as exc:
        result.error = 'approved_list_unreadable: %s' % exc
        return result
    for line in lines:
        if line.startswith('# approved-by:'):
            result.approver = line.split(':', 1)[1].strip()
        if not line.strip() or line.startswith('#'):
            continue
        cols = line.split('\t')
        if len(cols) < 3 or not cols[1].strip().isdigit():
            result.error = 'approved_list_bad_line: %r' % line[:80]
            return result
        p = norm(cols[0].strip())
        result.items[p] = Approval(p, int(cols[1]), cols[2].strip().lower(), cols[3].strip() if len(cols) > 3 else '',
                                   len(cols) > 4 and cols[4].strip().lower() in ('yes', 'true', '1', 'mount_ack'))
    if not result.approver:
        result.error = 'approved_list_has_no_approved-by_header'
    return result


def load_protected(path: str | None) -> list[str]:
    """Guarded roots, one per line (# comments). Entries are pool-independent keys, e.g. `ai-models`, or absolute paths."""
    if not path:
        return list(DEFAULT_GUARDED)
    keys = []
    with open(path, encoding='utf-8') as fh:
        text = fh.read()
    for line in text.splitlines():
        line = re.sub(r'\s*#.*$', '', line).strip()
        if line:
            keys.append(line.strip('/') if not line.startswith('/') else static_key(line))
    return keys


DEFAULT_GUARDED = ['ai-models', 'noevia-backups', 'backups', 'archive']


def under_guarded_root(path: str, guarded: list[str]) -> str | None:
    """The guarded root a path is at, under, or above (rm -rf of a parent of a guarded root counts)."""
    key = static_key(path)
    for root in guarded:
        if key == root or key.startswith(root + '/') or root.startswith(key + '/'):
            return root
        # a mid-path component equal to the root name, e.g. /mnt/disk3/x/ai-models/y
        if ('/' + root + '/') in ('/' + key + '/'):
            return root
    return None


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


def check_targets(targets: list[str], approved: Approved, probe: Probe | None, guarded: list[str],
                  bind_sources: list[str] | None = None) -> list[Verdict]:
    """Verdict per target. `probe=None` is static mode (no machine to look at: globs and unknown paths are refused)."""
    verdicts: list[Verdict] = []
    expanded: list[tuple[str, str]] = []  # (pattern, concrete path)
    for target in targets:
        t = norm(target)
        if not t.startswith('/'):
            verdicts.append(Verdict(target, ['relative_path: give an absolute path']))
            continue
        if t in ('/', '/mnt', '/mnt/user', '/mnt/user0', '/srv', '/home', '/boot', '/var', '/etc', '/usr'):
            verdicts.append(Verdict(target, ['top_level_path']))
            continue
        if any(c in GLOB_CHARS for c in t):
            literal_prefix = re.split(r'[*?\[]', t)[0].rstrip('/') or '/'
            guard_root = under_guarded_root(literal_prefix, guarded)
            if probe is None:
                # Static mode cannot expand the glob: over guarded data that is a refusal, elsewhere it passes unchecked.
                verdicts.append(Verdict(target, ['glob_over_guarded_path(%s): cannot be expanded here; list each path' % guard_root]
                                        if guard_root else []))
                continue
            matches = probe.glob(t)
            if not matches:
                verdicts.append(Verdict(target, ['glob_matches_nothing']))
                continue
            expanded.extend((t, m) for m in matches)
        else:
            expanded.append((t, t))

    if bind_sources is None and probe is not None:
        bind_sources = probe.bind_sources()
    binds_known = bind_sources is not None
    bind_alias: list[tuple[str, list[str]]] = []
    if binds_known:
        for source in bind_sources or []:
            bind_alias.append((source, aliases(source, probe)))

    for pattern, path in expanded:
        v = Verdict(path)
        ids = aliases(path, probe)
        guard_root = None
        for candidate in ids:
            guard_root = guard_root or under_guarded_root(candidate, guarded)

        # (2) bind sources of any container, on every alias
        if probe is not None:
            if not binds_known and not probe.allow_no_docker:
                v.reasons.append('docker_unavailable: cannot see container bind sources (use --allow-no-docker only off a Docker host)')
            for source, src_ids in bind_alias:
                for a in ids:
                    for s in src_ids:
                        if within(s, a):
                            v.reasons.append('contains_bind_source: %s is mounted into a container (%s)' % (s, a))
                        elif within(a, s):
                            ack = approved.items.get(norm(path))
                            if not (ack and ack.mount_ack):
                                v.reasons.append('inside_bind_source: %s is inside the container mount %s (list it with mount_ack to allow)' % (a, s))
            # same inode (aliases the string match cannot see)
            mine = {probe.devino(a) for a in ids} - {None}
            for source, src_ids in bind_alias:
                if mine & ({probe.devino(s) for s in src_ids} - {None}):
                    v.reasons.append('same_inode_as_bind_source: %s' % source)
            # (3) protected markers: at the path, above it, or below it
            for a in ids:
                cur = a
                while True:
                    if probe.marker_at(cur):
                        v.reasons.append('protected_marker: %s/%s' % (cur.rstrip('/'), MARKER))
                    if cur in ('/', ''):
                        break
                    parent = os.path.dirname(cur)
                    if parent == cur:
                        break
                    cur = parent
                for below in probe.markers_below(a):
                    if below != a:
                        v.reasons.append('contains_protected: %s/%s' % (below, MARKER))

        # (4) guarded roots need an owner-approved, sized, not-sole-copy entry
        if guard_root:
            if approved.error:
                v.reasons.append('guarded_path_needs_approval(%s): %s' % (guard_root, approved.error))
            else:
                item = approved.items.get(norm(path))
                if item is None:
                    v.reasons.append('not_in_approved_list: %s is under guarded root "%s" and the owner did not approve this path' % (path, guard_root))
                else:
                    if item.sole_copy != 'no':
                        v.reasons.append('sole_copy_is_%s: only sole_copy=no may be deleted' % (item.sole_copy or 'unset'))
                    if probe is None:
                        v.reasons.append('size_unchecked: static mode cannot compare the size the owner saw')
                    else:
                        actual = probe.du_bytes(path)
                        if actual > item.bytes * SIZE_SLACK + 4096:
                            v.reasons.append('bigger_than_approved: %d bytes now, owner saw %d' % (actual, item.bytes))
        v.reasons = list(dict.fromkeys(v.reasons))
        verdicts.append(v)
    return verdicts


# ---------------------------------------------------------------------------------------------------------------------
# Command scanning (a tripwire for agent tools, not a shell parser)
# ---------------------------------------------------------------------------------------------------------------------
def _lex(script: str) -> list[list[str]]:
    """Split a shell snippet into simple commands (lists of words). Unbalanced quotes: fall back to whitespace split."""
    script = script.replace('\r', '').replace('\\\n', ' ')
    script = script.replace('\n', ' ; ')
    try:
        lex = shlex.shlex(script, posix=True, punctuation_chars=True)
        lex.whitespace_split = True
        lex.commenters = ''
        words = list(lex)
    except ValueError:
        words = script.split()
    commands, cur = [], []
    for w in words:
        if w and set(w) <= set(';&|()<>') and w not in ('>', '>>', '<', '<<', '2>', '&>'):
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


def find_deletions(script: str, depth: int = 0) -> list[tuple[str, list[str]]]:
    """(verb, [targets]) for every delete this script would run, looking inside ssh/sh -c/quoted scripts."""
    found: list[tuple[str, list[str]]] = []
    if depth > 6:
        return found
    for words in _lex(script):
        i = 0
        while i < len(words) and (re.match(r'^[A-Za-z_][A-Za-z0-9_]*=', words[i]) or os.path.basename(words[i]) in WRAPPERS):
            i += 1
            while i < len(words) and words[i].startswith('-'):
                i += 1
        if i >= len(words):
            continue
        cmd = os.path.basename(words[i])
        rest = words[i + 1:]
        if cmd in DELETE_VERBS:
            targets, after_dd = [], False
            for w in rest:
                if after_dd or not w.startswith('-'):
                    targets.append(w)
                elif w == '--':
                    after_dd = True
            if targets:
                found.append((cmd, targets))
        elif cmd == 'find' and ('-delete' in rest or ('-exec' in rest and any(os.path.basename(x) in DELETE_VERBS for x in rest))):
            start = []
            for w in rest:
                if w.startswith('-') or w in ('(', ')', '!'):
                    break
                start.append(w)
            found.append(('find-delete', start or ['.']))
        elif cmd == 'xargs' and any(os.path.basename(x) in DELETE_VERBS for x in rest):
            found.append(('xargs-delete', ['<unknown: piped>']))
        # nested scripts: any word that looks like a script (ssh remote command, sh -c body, docker exec sh -c ...)
        for w in rest:
            if (' ' in w or ';' in w or '\n' in w) and re.search(r'\b(rm|unlink|rmdir|shred|find|xargs|ssh|sh|bash)\b', w):
                found.extend(find_deletions(w, depth + 1))
    return found


def check_command(command: str, approved: Approved, probe: Probe | None, guarded: list[str],
                  bind_sources: list[str] | None = None) -> list[Verdict]:
    verdicts: list[Verdict] = []
    for verb, targets in find_deletions(command):
        real = []
        for t in targets:
            if t.startswith('<unknown'):
                verdicts.append(Verdict(t, ['piped_delete_not_checkable: use delete-guard rm with explicit paths']))
            elif t.startswith('$') or '`' in t:
                verdicts.append(Verdict(t, ['variable_or_substitution_in_delete_target: not checkable']))
            else:
                real.append(t)
        verdicts.extend(check_targets(real, approved, probe, guarded, bind_sources))
    return verdicts


# ---------------------------------------------------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------------------------------------------------
def _mk_probe(args) -> Probe | None:
    if getattr(args, 'static', False):
        return None
    if args.host:
        return SshProbe(args.host, args.ssh_opt, allow_no_docker=args.allow_no_docker)
    return Probe(args.root or os.environ.get('DELETE_GUARD_ROOT', ''), docker=shlex.split(os.environ.get('DELETE_GUARD_DOCKER', 'docker')),
                 allow_no_docker=args.allow_no_docker)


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


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog='delete-guard', description=__doc__.split('\n')[0])
    sub = ap.add_subparsers(dest='cmd', required=True)

    def common(p):
        p.add_argument('--approved', help='owner-approved list (TSV, see README)')
        p.add_argument('--protected', help='guarded roots file (default: built-in ai-models, noevia-backups, backups, archive)')
        p.add_argument('--host', help='check (and act on) another host over ssh; probes are read-only')
        p.add_argument('--ssh-opt', action='append', default=shlex.split(os.environ.get('DELETE_GUARD_SSH_OPTS', '')),
                       help='extra ssh option, repeatable (e.g. -oHostKeyAlias=name); env DELETE_GUARD_SSH_OPTS')
        p.add_argument('--root', help='filesystem prefix (tests)')
        p.add_argument('--allow-no-docker', action='store_true', help='this machine has no Docker (a non-container host)')
        p.add_argument('--json', action='store_true')
    p1 = sub.add_parser('check', help='check explicit paths/globs')
    common(p1)
    p1.add_argument('paths', nargs='+')
    p2 = sub.add_parser('check-command', help='scan a shell command string for deletes and check their targets')
    common(p2)
    p2.add_argument('--static', action='store_true', help='no probes: globs over guarded paths and unlisted paths are refused')
    p2.add_argument('command')
    p3 = sub.add_parser('rm', help='check, then delete (rm -rf --one-file-system) only if everything passes')
    common(p3)
    p3.add_argument('paths', nargs='+')
    p4 = sub.add_parser('hook', help='Claude Code PreToolUse hook: reads the tool JSON on stdin, exit 2 refuses')
    common(p4)
    p4.add_argument('--static', action='store_true')
    args = ap.parse_args(argv)

    guarded = load_protected(args.protected)
    approved = load_approved(args.approved)
    probe = _mk_probe(args)
    try:
        return _dispatch(args, guarded, approved, probe)
    except ProbeError as exc:
        print('REFUSED: %s (fail closed: nothing deleted)' % exc, file=sys.stderr)
        return 1


def _dispatch(args, guarded, approved, probe) -> int:
    if args.cmd == 'check':
        return _report(check_targets(args.paths, approved, probe, guarded), args.json)
    if args.cmd == 'check-command':
        verdicts = check_command(args.command, approved, probe, guarded)
        return _report(verdicts, args.json)
    if args.cmd == 'hook':
        try:
            payload = json.load(sys.stdin)
            command = (payload.get('tool_input') or {}).get('command', '')
        except (ValueError, AttributeError):
            return 0
        if not command or not find_deletions(command):
            return 0
        rc = _report(check_command(command, approved, probe, guarded), False)
        if rc:
            print('delete-guard: the command was NOT run. List each path with its size in the owner-approved file '
                  '(see tools/delete-guard/README.md) and use `delete-guard rm`.', file=sys.stderr)
            return 2
        return 0
    if args.cmd == 'rm':
        verdicts = check_targets(args.paths, approved, probe, guarded)
        if _report(verdicts, args.json):
            return 1
        paths = [v.path for v in verdicts]
        if args.host:
            cmd = ['ssh', '-o', 'BatchMode=yes', args.host, 'rm -rf --one-file-system -- ' + ' '.join(shlex.quote(p) for p in paths)]
        else:
            root = args.root or os.environ.get('DELETE_GUARD_ROOT', '')
            cmd = ['rm', '-rf', '--'] + [root + p for p in paths]
        return subprocess.run(cmd).returncode
    return 2


if __name__ == '__main__':
    sys.exit(main())
