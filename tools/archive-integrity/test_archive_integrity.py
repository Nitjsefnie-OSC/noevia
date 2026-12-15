"""Tests for archive_integrity: every way the 2026-12-11 loss (and quieter ones) could show up must alert."""
import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import archive_integrity as ai  # noqa: E402

CLI = [sys.executable, str(HERE / 'archive_integrity.py')]


def sha(b):
    return hashlib.sha256(b).hexdigest()


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(self.tmp.name).resolve()
        self.arc = self.base / 'archive'
        self.arc.mkdir()
        self.files = {'models/a.gguf': b'a' * 5000, 'models/b.gguf': b'b' * 3000, 'laya/model.safetensors': b'c' * 4000,
                      'laya/config.json': b'{}'}
        for rel, data in self.files.items():
            p = self.arc / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(data)
        (self.arc / ai.MARKER).write_text('protected')
        rows = ['path\tsize\tsha256'] + ['%s\t%d\t%s' % (r, len(d), sha(d)) for r, d in sorted(self.files.items())]
        (self.arc / 'MANIFEST.tsv').write_text('\n'.join(rows) + '\n')
        self.state = self.base / 'state.json'
        self.inbox = self.base / 'inbox.md'

    def run_cli(self, *extra, check_rc=None):
        r = subprocess.run(CLI + ['--archive', str(self.arc), '--state', str(self.state), '--inbox', str(self.inbox)] + list(extra),
                           capture_output=True, text=True)
        if check_rc is not None:
            self.assertEqual(r.returncode, check_rc, r.stdout + r.stderr)
        return r

    def inbox_lines(self):
        return self.inbox.read_text().splitlines() if self.inbox.exists() else []


class Checks(Fixture):
    def test_healthy_archive_is_quiet(self):
        r = self.run_cli('--full', check_rc=0)
        self.assertIn('OK ok', r.stdout)
        self.assertEqual(self.inbox_lines(), [])

    def test_the_incident_shape_empty_archive_dir_alerts_critical(self):
        shutil.rmtree(self.arc)
        self.arc.mkdir()  # what Docker re-created: an empty directory
        r = self.run_cli(check_rc=1)
        self.assertIn('MANIFEST_MISSING', r.stdout)
        self.assertEqual(len(self.inbox_lines()), 1)
        self.assertIn('ARCHIVE ALERT CRITICAL', self.inbox_lines()[0])
        self.assertRegex(self.inbox_lines()[0], r'^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ ARCHIVE-INTEGRITY -> Overseer: ')

    def test_archive_dir_gone(self):
        shutil.rmtree(self.arc)
        r = self.run_cli(check_rc=1)
        self.assertIn('ARCHIVE_DIR_MISSING', r.stdout)

    def test_manifest_on_disk_but_files_deleted(self):
        shutil.rmtree(self.arc / 'models')
        r = self.run_cli(check_rc=1)
        self.assertIn('FILES_MISSING 2 of 4 (50%', r.stdout)
        self.assertIn('CRITICAL', self.inbox_lines()[0])

    def test_size_mismatch_without_hashing(self):
        (self.arc / 'laya/config.json').write_bytes(b'{"x": 1}')
        r = self.run_cli(check_rc=1)
        self.assertIn('SIZE_MISMATCH 1', r.stdout)

    def test_silent_corruption_same_size_is_found_by_the_sample(self):
        (self.arc / 'models/a.gguf').write_bytes(b'z' * 5000)
        r = self.run_cli('--full', check_rc=1)
        self.assertIn('SHA_MISMATCH 1 e.g. models/a.gguf', r.stdout)

    def test_missing_protected_marker(self):
        (self.arc / ai.MARKER).unlink()
        r = self.run_cli('--full', check_rc=1)
        self.assertIn('PROTECTED_MARKER_MISSING', r.stdout)

    def test_extra_files_only_warn(self):
        (self.arc / 'other-models').mkdir()
        (self.arc / 'other-models/x.bin').write_bytes(b'x')
        r = self.run_cli('--full', check_rc=0)
        self.assertIn('EXTRA_FILES_NOT_IN_MANIFEST 1', r.stdout)
        self.assertEqual(self.inbox_lines(), [])

    def test_unreadable_manifest(self):
        (self.arc / 'MANIFEST.tsv').write_text('path\tsize\tsha256\nonly-one-column\n')
        r = self.run_cli(check_rc=1)
        self.assertIn('MANIFEST_UNREADABLE', r.stdout)

    def test_identical_alert_is_not_repeated_but_a_new_one_is(self):
        shutil.rmtree(self.arc / 'models')
        self.run_cli(check_rc=1)
        self.run_cli(check_rc=1)
        self.assertEqual(len(self.inbox_lines()), 1, 'same problem within the re-alert window')
        (self.arc / ai.MARKER).unlink()
        self.run_cli(check_rc=1)
        self.assertEqual(len(self.inbox_lines()), 2)
        self.run_cli('--realert-hours', '0', check_rc=1)
        self.assertEqual(len(self.inbox_lines()), 3, 'window elapsed')

    def test_recovery_clears_the_alert_state(self):
        shutil.rmtree(self.arc / 'models')
        self.run_cli(check_rc=1)
        for rel in ('models/a.gguf', 'models/b.gguf'):
            (self.arc / rel).parent.mkdir(exist_ok=True)
            (self.arc / rel).write_bytes(self.files[rel])
        self.run_cli('--full', check_rc=0)
        shutil.rmtree(self.arc / 'models')
        self.run_cli(check_rc=1)
        self.assertEqual(len(self.inbox_lines()), 2, 'a repeat after recovery alerts again')


class Sampling(Fixture):
    def test_rotation_covers_every_file_within_a_few_runs_oldest_first(self):
        manifest = ai.parse_manifest((self.arc / 'MANIFEST.tsv').read_text())
        seen, verified = set(), {}
        for i in range(8):
            picked = ai.choose_sample(manifest, verified, budget=6000, max_files=2, full=False)
            self.assertTrue(picked)
            for p in picked:
                verified[p] = float(i + 1)
            seen |= set(picked)
        self.assertEqual(seen, set(manifest))

    def test_the_first_pick_may_exceed_the_budget_so_big_files_are_still_verified(self):
        manifest = {'big': (10 * 2**30, 'a' * 64), 'small': (10, 'b' * 64)}
        self.assertEqual(ai.choose_sample(manifest, {}, budget=2**30, max_files=8, full=False)[0], 'big')

    def test_state_remembers_verification_times(self):
        self.run_cli('--sample-files', '2', check_rc=0)
        import json
        verified = json.loads(self.state.read_text())['verified']
        self.assertEqual(len(verified), 2)
        self.run_cli('--sample-files', '2', check_rc=0)
        self.assertEqual(len(json.loads(self.state.read_text())['verified']), 4, 'second run took the files not yet verified')


@unittest.skipUnless(subprocess.run(['find', '/dev/null', '-printf', ''], capture_output=True).returncode == 0, 'needs GNU find')
class OverSsh(Fixture):
    def fake_ssh(self, body):
        fake = self.base / 'bin'
        fake.mkdir(exist_ok=True)
        (fake / 'ssh').write_text(body)
        (fake / 'ssh').chmod(0o755)
        return {**os.environ, 'PATH': f'{fake}{os.pathsep}{os.environ["PATH"]}'}

    def test_ssh_failure_255_is_cannot_check_never_missing(self):
        """An unreachable host or a failed host-key check must not read as 'directory missing' or 'files missing'."""
        env = self.fake_ssh('#!/bin/bash\necho "ssh: connect to host: Connection timed out" >&2\nexit 255\n')
        r = subprocess.run(CLI + ['--host', 'host-x', '--archive', str(self.arc), '--state', str(self.state), '--inbox', str(self.inbox)],
                           env=env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertIn('CANNOT_CHECK', r.stdout)
        for wrong in ('ARCHIVE_DIR_MISSING', 'FILES_MISSING', 'MANIFEST_MISSING'):
            self.assertNotIn(wrong, r.stdout)
        self.assertEqual(len(self.inbox_lines()), 1)
        self.assertIn('ARCHIVE ALERT CRITICAL', self.inbox_lines()[0])
        self.assertIn('CANNOT_CHECK', self.inbox_lines()[0])

    def test_ssh_failure_midway_is_cannot_check(self):
        """ssh works for the first calls then drops: the listing/hash step must not turn into a file-level finding."""
        counter = self.base / 'n'
        env = self.fake_ssh('#!/bin/bash\nn=$(cat "%s" 2>/dev/null || echo 0); echo $((n+1)) > "%s"\n'
                            '[ "$n" -ge 3 ] && { echo "Connection reset" >&2; exit 255; }\n'
                            'while [ "$1" = -o ]; do shift 2; done\nshift\nexec bash -c "$*"\n' % (counter, counter))
        r = subprocess.run(CLI + ['--host', 'host-x', '--archive', str(self.arc), '--state', str(self.state), '--inbox', str(self.inbox), '--full'],
                           env=env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertIn('CANNOT_CHECK', r.stdout)
        self.assertNotIn('SHA_MISMATCH', r.stdout)

    def test_remote_run_through_a_fake_ssh_matches_local(self):
        fake = self.base / 'bin'
        fake.mkdir()
        (fake / 'ssh').write_text('#!/bin/bash\nwhile [ "$1" = -o ]; do shift 2; done\nshift\nexec bash -c "$*"\n')
        (fake / 'ssh').chmod(0o755)
        env = {**os.environ, 'PATH': f'{fake}{os.pathsep}{os.environ["PATH"]}'}
        (self.arc / 'models/a.gguf').write_bytes(b'z' * 5000)
        r = subprocess.run(CLI + ['--host', 'host-x', '--archive', str(self.arc), '--state', str(self.state), '--inbox', str(self.inbox), '--full'],
                           env=env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn('SHA_MISMATCH 1 e.g. models/a.gguf', r.stdout)


if __name__ == '__main__':
    unittest.main()
