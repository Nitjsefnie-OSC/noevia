#!/usr/bin/env python3
"""archive-integrity: compare an archive's MANIFEST.tsv with the disk and alert when they disagree.

Written after the 2026-12-11 incident: ~0.5 TB of archived models were deleted and nobody noticed for three and a half
days, because the archive path is only read when someone needs a model. This runs from a timer on a DIFFERENT machine
than the archive, reads the archive over ssh with read-only commands only (find, stat-style listing, sha256sum, cat),
and appends one line to the coordination inbox when anything is wrong, including when it cannot look.

Manifest: TSV with a header, columns `path<TAB>size<TAB>sha256`, paths relative to the archive directory.
Checks every run: archive dir present and not empty, README.PROTECTED present, manifest readable, every manifest file
present with the exact size, files on disk that the manifest does not list (warning). Every run also re-hashes a
rotating sample of files (oldest-verified first, under a byte budget) so silent corruption is found within days and the
whole archive within a bounded number of runs; `--full` hashes everything.

Exit 0 = ok, 1 = problem found (alerted), 2 = could not check (alerted). Python 3 standard library only.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shlex
import subprocess
import sys
import time
from datetime import datetime, timezone

MARKER = 'README.PROTECTED'
GIB = 1 << 30


class Runner:
    """Reads an archive directory. Local (tests, or run on the archive host) or over ssh with fixed read-only commands."""

    def __init__(self, host: str = '', ssh_opts: list[str] | None = None):
        self.host = host
        self.ssh = ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=20'] + (ssh_opts or []) + [host] if host else None

    def _remote(self, script: str, *args: str, timeout: int = 3600) -> subprocess.CompletedProcess:
        cmd = 'sh -c ' + shlex.quote(script) + ' integrity ' + ' '.join(shlex.quote(a) for a in args)
        try:
            r = subprocess.run(self.ssh + [cmd], capture_output=True, text=True, timeout=timeout)
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise RuntimeError('ssh to %s could not run: %s' % (self.host, exc))
        if r.returncode == 255:  # ssh itself failed (unreachable, host key, auth): not "the directory/file is missing"
            raise RuntimeError('ssh to %s failed: %s' % (self.host, r.stderr.strip()[:200]))
        return r

    def is_dir(self, path: str) -> bool:
        if not self.host:
            return os.path.isdir(path)
        return self._remote('test -d "$1"', path, timeout=60).returncode == 0

    def exists(self, path: str) -> bool:
        if not self.host:
            return os.path.exists(path)
        return self._remote('test -e "$1"', path, timeout=60).returncode == 0

    def read_text(self, path: str) -> str | None:
        if not self.host:
            try:
                with open(path, encoding='utf-8') as fh:
                    return fh.read()
            except OSError:
                return None
        r = self._remote('cat -- "$1"', path, timeout=300)
        return r.stdout if r.returncode == 0 else None

    def list_files(self, root: str) -> dict[str, int]:
        """{relative path: size} of every regular file under root (symlinks are not followed)."""
        out: dict[str, int] = {}
        if not self.host:
            for dirpath, dirnames, filenames in os.walk(root):
                for name in filenames:
                    full = os.path.join(dirpath, name)
                    if os.path.isfile(full) and not os.path.islink(full):
                        out[os.path.relpath(full, root)] = os.path.getsize(full)
            return out
        r = self._remote('cd "$1" && find . -type f -printf "%P\\t%s\\n"', root, timeout=1800)
        if r.returncode != 0:
            raise RuntimeError('listing failed: ' + r.stderr.strip()[:200])
        for line in r.stdout.splitlines():
            p, _, s = line.rpartition('\t')
            if p:
                out[p] = int(s)
        return out

    def sha256(self, path: str) -> str:
        if not self.host:
            h = hashlib.sha256()
            with open(path, 'rb') as fh:
                for chunk in iter(lambda: fh.read(1 << 22), b''):
                    h.update(chunk)
            return h.hexdigest()
        r = self._remote('sha256sum -- "$1"', path, timeout=7200)
        if r.returncode != 0 or not r.stdout:
            raise RuntimeError('sha256sum failed: ' + r.stderr.strip()[:200])
        return r.stdout.split()[0]


def parse_manifest(text: str) -> dict[str, tuple[int, str]]:
    rows: dict[str, tuple[int, str]] = {}
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if not line.strip():
            continue
        cols = line.split('\t')
        if i == 0 and cols[0] == 'path':
            continue
        if len(cols) != 3 or not cols[1].isdigit() or len(cols[2]) != 64:
            raise ValueError('manifest line %d is not "path<TAB>size<TAB>sha256"' % (i + 1))
        rows[cols[0]] = (int(cols[1]), cols[2].lower())
    return rows


def load_state(path: str) -> dict:
    try:
        with open(path, encoding='utf-8') as fh:
            data = json.load(fh)
            return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def save_state(path: str, state: dict) -> None:
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    tmp = path + '.tmp'
    with open(tmp, 'w', encoding='utf-8') as fh:
        json.dump(state, fh, indent=1, sort_keys=True)
    os.replace(tmp, path)


def choose_sample(manifest: dict[str, tuple[int, str]], verified: dict[str, float], budget: int, max_files: int, full: bool) -> list[str]:
    """Oldest-verified first (never verified first), within the byte budget; the first pick may exceed the budget."""
    if full:
        return sorted(manifest)
    order = sorted(manifest, key=lambda p: (verified.get(p, 0.0), p))
    chosen, used = [], 0
    for p in order:
        size = manifest[p][0]
        if chosen and (used + size > budget or len(chosen) >= max_files):
            continue
        chosen.append(p)
        used += size
        if len(chosen) >= max_files and not full:
            break
    return chosen


def run_check(runner: Runner, archive: str, manifest_path: str, state_path: str, budget: int, max_files: int, full: bool,
              now: float | None = None) -> tuple[list[str], list[str], dict, dict]:
    """Returns (problems, warnings, stats, state). Raises RuntimeError when the archive host cannot be read at all."""
    now = time.time() if now is None else now
    problems: list[str] = []
    warnings: list[str] = []
    state = load_state(state_path)
    verified: dict[str, float] = state.setdefault('verified', {})

    if not runner.is_dir(archive):
        return ['ARCHIVE_DIR_MISSING %s' % archive], warnings, {}, state
    text = runner.read_text(manifest_path)
    if text is None:
        return ['MANIFEST_MISSING %s' % manifest_path], warnings, {}, state
    try:
        manifest = parse_manifest(text)
    except ValueError as exc:
        return ['MANIFEST_UNREADABLE %s' % exc], warnings, {}, state
    if not manifest:
        return ['MANIFEST_EMPTY'], warnings, {}, state

    if not runner.exists(os.path.join(archive, MARKER)):
        problems.append('PROTECTED_MARKER_MISSING %s' % MARKER)
    disk = runner.list_files(archive)
    missing = sorted(p for p in manifest if p not in disk)
    resized = sorted(p for p in manifest if p in disk and disk[p] != manifest[p][0])
    extra = sorted(p for p in disk if p not in manifest and p not in (os.path.basename(manifest_path), MARKER))
    if missing:
        share = 100.0 * len(missing) / len(manifest)
        lost = sum(manifest[p][0] for p in missing)
        problems.append('FILES_MISSING %d of %d (%.0f%%, %.1f GB) e.g. %s' % (len(missing), len(manifest), share, lost / 1e9, ', '.join(missing[:3])))
    if resized:
        problems.append('SIZE_MISMATCH %d e.g. %s' % (len(resized), ', '.join(resized[:3])))
    if extra:
        warnings.append('EXTRA_FILES_NOT_IN_MANIFEST %d e.g. %s' % (len(extra), ', '.join(extra[:3])))

    candidates = {p: manifest[p] for p in manifest if p in disk and disk[p] == manifest[p][0]}
    sample = choose_sample(candidates, verified, budget, max_files, full)
    bad = []
    for p in sample:
        got = runner.sha256(os.path.join(archive, p))
        if got != candidates[p][1]:
            bad.append(p)
        else:
            verified[p] = now
    if bad:
        problems.append('SHA_MISMATCH %d e.g. %s' % (len(bad), ', '.join(bad[:3])))
    state['last_run'] = now
    if not problems:
        state['last_ok'] = now
    stats = {'manifest_files': len(manifest), 'disk_files': len(disk), 'sampled': len(sample), 'extra': len(extra),
             'never_verified': sum(1 for p in manifest if p not in verified)}
    return problems, warnings, stats, state


def iso(ts: float | None = None) -> str:
    return datetime.fromtimestamp(time.time() if ts is None else ts, timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')


def append_inbox(path: str, sender: str, text: str) -> None:
    with open(path, 'a', encoding='utf-8') as fh:
        fh.write('%s %s -> Overseer: %s\n' % (iso(), sender, text.replace('\n', ' ')))


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog='archive-integrity', description=__doc__.split('\n')[0])
    ap.add_argument('--host', default=os.environ.get('ARCHIVE_HOST', ''), help='ssh target of the archive host (empty = local)')
    ap.add_argument('--archive', default=os.environ.get('ARCHIVE_DIR', ''), help='archive directory on that host')
    ap.add_argument('--ssh-opt', action='append', default=shlex.split(os.environ.get('ARCHIVE_SSH_OPTS', '')), help='extra ssh option, repeatable (e.g. -o HostKeyAlias=...); env ARCHIVE_SSH_OPTS')
    ap.add_argument('--manifest', default='', help='manifest path on that host (default <archive>/MANIFEST.tsv)')
    ap.add_argument('--state', default=os.environ.get('ARCHIVE_STATE', os.path.expanduser('~/.local/state/archive-integrity.json')))
    ap.add_argument('--inbox', default=os.environ.get('ARCHIVE_INBOX', ''), help='append alerts to this inbox file (empty = print only)')
    ap.add_argument('--sender', default='ARCHIVE-INTEGRITY')
    ap.add_argument('--sample-gib', type=float, default=64.0, help='byte budget of the rotating sha sample per run')
    ap.add_argument('--sample-files', type=int, default=8)
    ap.add_argument('--full', action='store_true', help='hash every file')
    ap.add_argument('--realert-hours', type=float, default=6.0, help='repeat an identical alert at most this often')
    args = ap.parse_args(argv)
    if not args.archive.startswith('/'):
        print('archive-integrity: --archive (absolute path on the archive host) is required', file=sys.stderr)
        return 64
    manifest_path = args.manifest or os.path.join(args.archive, 'MANIFEST.tsv')
    runner = Runner(args.host, args.ssh_opt)
    code = 0
    try:
        problems, warnings, stats, st = run_check(runner, args.archive, manifest_path, args.state, int(args.sample_gib * GIB),
                                                  args.sample_files, args.full)
    except (RuntimeError, subprocess.TimeoutExpired, OSError) as exc:
        problems, warnings, stats, st, code = ['CANNOT_CHECK %s' % str(exc)[:200]], [], {}, load_state(args.state), 2
    if problems and code == 0:
        code = 1
    summary = ('; '.join(problems) if problems else 'ok') + (' | warn: ' + '; '.join(warnings) if warnings else '')
    print('archive-integrity %s %s %s' % (iso(), 'OK' if not problems else 'ALERT', summary))
    if stats:
        print('stats: ' + json.dumps(stats, sort_keys=True))
    if problems:
        key = '|'.join(sorted(p.split(' ', 1)[0] for p in problems))
        last = st.get('alert', {})
        due = last.get('key') != key or time.time() - last.get('ts', 0) > args.realert_hours * 3600
        critical = any(p.split(' ', 1)[0] in ('ARCHIVE_DIR_MISSING', 'FILES_MISSING', 'CANNOT_CHECK', 'MANIFEST_MISSING') for p in problems)
        if due and args.inbox:
            append_inbox(args.inbox, args.sender, 'ARCHIVE ALERT%s (%s:%s): %s' % (' CRITICAL' if critical else '', args.host or 'local', args.archive, summary))
            st['alert'] = {'key': key, 'ts': time.time()}
    else:
        st.pop('alert', None)
    try:
        save_state(args.state, st)
    except OSError as exc:
        print('archive-integrity: cannot save state: %s' % exc, file=sys.stderr)
    return code


if __name__ == '__main__':
    sys.exit(main())
