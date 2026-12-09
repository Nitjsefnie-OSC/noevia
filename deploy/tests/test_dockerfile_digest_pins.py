"""Every external base image of a shipped Dockerfile is pinned to a digest (`image:tag@sha256:<64 hex>`), so a
floating tag cannot change what a build does (a newer node:22 once changed how malformed credential envelopes
were treated). Stage references (`FROM builder`, `FROM runtime AS production`) and `scratch` are exempt.
Frozen historical copies under a `fixtures/` directory are not checked."""
import re
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DIGEST = re.compile(r'@sha256:[0-9a-f]{64}$')
FROM = re.compile(r'^\s*FROM\s+(?:--\S+\s+)*(\S+)(?:\s+AS\s+(\S+))?\s*$', re.I)
ARG_DEFAULT = re.compile(r'^\s*ARG\s+([A-Za-z_][A-Za-z0-9_]*)=(\S+)\s*$')


def tracked_files():
    try:
        out = subprocess.run(['git', 'ls-files'], cwd=ROOT, check=True, capture_output=True, text=True).stdout.split('\n')
        return [f for f in out if f]
    except (OSError, subprocess.CalledProcessError):  # a synced tree without .git: walk it
        skip = {'.git', 'node_modules', 'target', 'rs-pins'}
        return [p.relative_to(ROOT).as_posix() for p in ROOT.rglob('*')
                if p.is_file() and not skip.intersection(p.relative_to(ROOT).parts)]


def dockerfiles():
    for rel in tracked_files():
        name = rel.rsplit('/', 1)[-1]
        if '/fixtures/' in f'/{rel}':
            continue
        if name == 'Dockerfile' or name.startswith('Dockerfile.') or name.endswith('.Dockerfile') or name.lower().endswith('dockerfile.template'):
            yield rel


def unpinned_bases(text):
    """The external bases of `text` that carry no valid digest, as (line number, base)."""
    stages, args, bad = set(), {}, []
    for n, line in enumerate(text.split('\n'), 1):
        a = ARG_DEFAULT.match(line)
        if a and not stages:
            args[a.group(1)] = a.group(2)
        m = FROM.match(line)
        if not m:
            continue
        base = m.group(1)
        var = re.fullmatch(r'\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?', base)
        if var:
            base = args.get(var.group(1), base)
        if base.lower() != 'scratch' and base.lower() not in stages and not DIGEST.search(base):
            bad.append((n, base))
        if m.group(2):
            stages.add(m.group(2).lower())
    # a global ARG that names an image is itself a base: its default must be pinned
    for name, value in args.items():
        if re.search(r'(?:^|_)IMAGE$', name) and not DIGEST.search(value) and not any(b == value for _, b in bad):
            bad.append((0, value))
    return bad


class DockerfileDigestPins(unittest.TestCase):
    def test_every_external_base_image_of_a_shipped_dockerfile_is_digest_pinned(self):
        files = list(dockerfiles())
        self.assertGreater(len(files), 10, 'the scan found the shipped Dockerfiles')
        problems = [f'{rel}:{n}: {base}' for rel in files for n, base in unpinned_bases((ROOT / rel).read_text())]
        self.assertEqual(problems, [], 'pin each FROM as image:tag@sha256:<64 hex>')

    def test_the_scanner_flags_floating_tags_and_malformed_digests_and_exempts_stage_references(self):
        h = 'a' * 64
        self.assertEqual(unpinned_bases(f'FROM node:22@sha256:{h} AS b\nFROM b AS c\nFROM scratch\nFROM c\n'), [])
        self.assertEqual(unpinned_bases('FROM node:22\n'), [(1, 'node:22')])
        for bad in (h[:-1], h + '0', h.upper(), 'sha512:' + h):
            self.assertEqual(len(unpinned_bases(f'FROM node:22@sha256:{bad}\n' if not bad.startswith('sha512') else f'FROM node:22@{bad}\n')), 1, bad)
        self.assertEqual(unpinned_bases('ARG RUNTIME_IMAGE=python:3\nFROM ${RUNTIME_IMAGE}\n'), [(2, 'python:3')])
        self.assertEqual(unpinned_bases(f'ARG RUNTIME_IMAGE=python:3@sha256:{h}\nFROM ${{RUNTIME_IMAGE}}\n'), [])
        self.assertEqual(unpinned_bases('FROM --platform=linux/amd64 debian:bookworm-slim AS x\n'), [(1, 'debian:bookworm-slim')])


if __name__ == '__main__':
    unittest.main()
