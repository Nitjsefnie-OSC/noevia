"""Tests for delete_guard. The headline test is the exact command from the 2026-12-11 incident, which must be refused."""
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import delete_guard as dg  # noqa: E402

CLI = [sys.executable, str(HERE / 'delete_guard.py')]

# The command the cleanup agent really ran (host names replaced), with its docker-ps guard.
INCIDENT_COMMAND = '''ssh host-a "ssh -o BatchMode=yes host-b '
set -e
# Double-check nothing mounts ai-models
if docker ps --format \\"{{.Names}} {{.Mounts}}\\" | grep -qi ai-models; then
  echo \\"ABORT: ai-models is mounted!\\"; exit 1
fi
ls -1 /mnt/user/ai-models
rm -rf /mnt/user/ai-models/*
echo \\"=== AFTER DELETE ===\\"
ls -la /mnt/user/ai-models '"'''

ENTRIES = ['OsaurusAI', 'Qwen3.5-4B-UD-Q8_K_XL', 'embeddinggemma-2', 'archive', 'nomic-embed-text-v1', 'uncensored']


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name).resolve()
        self.pool = self.root / 'mnt/nvme_pool/ai-models'
        self.pool.mkdir(parents=True)
        # Unraid's /mnt/user is a union view: a different directory tree, NOT a symlink, holding the same names.
        (self.root / 'mnt/user').mkdir(parents=True)
        (self.root / 'mnt/user/ai-models').symlink_to(self.pool)
        for name in ENTRIES:
            d = self.pool / name
            d.mkdir()
            (d / 'weights.gguf').write_bytes(b'x' * 1000)
        self.docker_sources = self.root / 'docker-sources'
        self.docker_sources.write_text('')
        self.docker = self.root / 'fake-docker'
        self.docker.write_text('''#!/bin/bash
if [ "$1" = ps ]; then [ -f "%(f)s.fail" ] && exit 1; echo abc123; exit 0; fi
if [ "$1" = inspect ]; then cat "%(f)s"; exit 0; fi
''' % {'f': self.docker_sources})
        self.docker.chmod(0o755)
        self.approved = self.root / 'approved.tsv'

    def probe(self, **kw):
        return dg.Probe(str(self.root), docker=[str(self.docker)], **kw)

    def bind(self, *sources):
        self.docker_sources.write_text(''.join(s + '\n' for s in sources))

    def approve(self, rows, header='# approved-by: owner 2026-12-15T00:00Z ref test'):
        self.approved.write_text(header + '\n' + ''.join('\t'.join(map(str, r)) + '\n' for r in rows))
        return dg.load_approved(str(self.approved))

    def reasons(self, verdicts):
        return [r for v in verdicts for r in v.reasons]


class IncidentCommand(Fixture):
    def test_exact_incident_command_is_refused_static(self):
        verdicts = dg.check_command(INCIDENT_COMMAND, dg.load_approved(None), None, dg.DEFAULT_GUARDED)
        self.assertTrue(verdicts, 'the nested rm must be found inside ssh "ssh \'...\'"')
        self.assertTrue(any('glob_over_guarded_path' in r for r in self.reasons(verdicts)), self.reasons(verdicts))

    def test_exact_incident_command_is_refused_with_probes_even_if_everything_is_listed(self):
        """The old guard printed NONE_MOUNTED. The real bind source is the pool path; docker inspect sees it."""
        self.bind('/mnt/nvme_pool/ai-models/archive')
        rows = [('/mnt/user/ai-models/' + n, 1_000_000, 'no', 'x') for n in ENTRIES]
        approved = self.approve(rows)
        verdicts = dg.check_command(INCIDENT_COMMAND, approved, self.probe(), dg.DEFAULT_GUARDED)
        refused = [v for v in verdicts if not v.ok]
        self.assertEqual([os.path.basename(v.path) for v in refused], ['archive'])
        self.assertTrue(any('contains_bind_source' in r or 'same_inode' in r for r in refused[0].reasons), refused[0].reasons)
        self.assertEqual(len(verdicts), len(ENTRIES), 'every glob match was checked')

    def test_exact_incident_command_cli_exit_codes(self):
        self.bind('/mnt/nvme_pool/ai-models/archive')
        env = {**os.environ, 'DELETE_GUARD_ROOT': str(self.root), 'DELETE_GUARD_DOCKER': str(self.docker)}
        r = subprocess.run(CLI + ['check-command', INCIDENT_COMMAND], env=env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn('REFUSED', r.stderr)
        self.assertIn('nothing deleted', r.stderr)
        for name in ENTRIES:
            self.assertTrue((self.pool / name / 'weights.gguf').exists())

    def test_hook_refuses_with_exit_2_and_passes_harmless_commands(self):
        env = {**os.environ, 'DELETE_GUARD_ROOT': str(self.root), 'DELETE_GUARD_DOCKER': str(self.docker)}
        run = lambda cmd: subprocess.run(CLI + ['hook'], input=json.dumps({'tool_name': 'Bash', 'tool_input': {'command': cmd}}),
                                         env=env, capture_output=True, text=True)
        self.assertEqual(run(INCIDENT_COMMAND).returncode, 2)
        self.assertEqual(run('ls -la /mnt/user/ai-models').returncode, 0)
        self.assertEqual(run('rm -f /tmp/some-scratch-file').returncode, 0)
        self.assertEqual(subprocess.run(CLI + ['hook'], input='not json', env=env, capture_output=True, text=True).returncode, 0)


class Checks(Fixture):
    def test_unlisted_path_under_a_guarded_root_is_refused(self):
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], dg.load_approved(None), self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(any('guarded_path_needs_approval' in r for r in self.reasons(v)))
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], self.approve([]), self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(any('not_in_approved_list' in r for r in self.reasons(v)))

    def test_listed_with_size_and_sole_copy_no_passes(self):
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', 're-downloadable')])
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertEqual(self.reasons(v), [])

    def test_sole_copy_unknown_or_yes_is_refused(self):
        for value in ('yes', 'unknown', ''):
            a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, value, '')])
            v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(), dg.DEFAULT_GUARDED)
            self.assertTrue(any('sole_copy_is' in r for r in self.reasons(v)), value)

    def test_bigger_than_the_owner_saw_is_refused(self):
        (self.pool / 'OsaurusAI' / 'new.bin').write_bytes(b'y' * 100000)
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', '')])
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(any('bigger_than_approved' in r for r in self.reasons(v)))

    def test_approved_list_without_an_approver_header_is_refused(self):
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', '')], header='# nobody signed this')
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(any('approved-by' in r for r in self.reasons(v)))

    def test_protected_marker_blocks_the_dir_its_children_and_its_parent(self):
        (self.pool / 'archive' / dg.MARKER).write_text('sole copy of the model archive; do not delete')
        a = self.approve([('/mnt/user/ai-models/archive', 2000, 'no', ''), ('/mnt/user/ai-models/archive/weights.gguf', 1000, 'no', ''),
                          ('/mnt/user/ai-models', 9000, 'no', '')])
        for target, expect in (('/mnt/user/ai-models/archive', 'protected_marker'), ('/mnt/user/ai-models/archive/weights.gguf', 'protected_marker'),
                               ('/mnt/user/ai-models', 'contains_protected')):
            v = dg.check_targets([target], a, self.probe(), dg.DEFAULT_GUARDED)
            self.assertTrue(any(expect in r for r in self.reasons(v)), (target, self.reasons(v)))

    def test_bind_source_found_through_the_user_share_alias(self):
        """Bind source is given by the pool path; the agent deletes by the /mnt/user path: only alias resolution links them."""
        self.bind('/mnt/nvme_pool/ai-models/archive')
        (self.root / 'mnt/user/ai-models').unlink()
        (self.root / 'mnt/user/ai-models').mkdir()  # union view that is not a symlink
        for name in ENTRIES:
            (self.root / 'mnt/user/ai-models' / name).mkdir()
        a = self.approve([('/mnt/user/ai-models/archive', 1000, 'no', '')])
        v = dg.check_targets(['/mnt/user/ai-models/archive'], a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(any('bind_source' in r for r in self.reasons(v)), self.reasons(v))

    def test_inside_a_bind_source_needs_mount_ack(self):
        self.bind('/mnt/nvme_pool/ai-models/archive')
        path = '/mnt/user/ai-models/archive/weights.gguf'
        a = self.approve([(path, 1000, 'no', '')])
        self.assertTrue(any('inside_bind_source' in r for r in self.reasons(dg.check_targets([path], a, self.probe(), dg.DEFAULT_GUARDED))))
        a = self.approve([(path, 1000, 'no', '', 'mount_ack')])
        self.assertEqual(self.reasons(dg.check_targets([path], a, self.probe(), dg.DEFAULT_GUARDED)), [])

    def test_stopped_containers_count_and_docker_failure_fails_closed(self):
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', '')])
        (Path(str(self.docker_sources) + '.fail')).write_text('x')
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(any('docker_unavailable' in r for r in self.reasons(v)))
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(allow_no_docker=True), dg.DEFAULT_GUARDED)
        self.assertEqual(self.reasons(v), [])

    def test_top_level_relative_and_unexpandable_targets(self):
        a = self.approve([])
        for t in ('/', '/mnt/user', 'relative/path'):
            self.assertTrue(self.reasons(dg.check_targets([t], a, self.probe(), dg.DEFAULT_GUARDED)), t)
        v = dg.check_command('rm -rf $TARGET_DIR/*', a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(any('variable_or_substitution' in r for r in self.reasons(v)))
        v = dg.check_command('find /mnt/user/ai-models -mindepth 1 -delete', a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(self.reasons(v), 'find -delete is a delete')
        v = dg.check_command('ls /mnt/user/ai-models | xargs rm -rf', a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(any('piped_delete' in r for r in self.reasons(v)))

    def test_unguarded_paths_are_left_alone(self):
        (self.root / 'tmp').mkdir()
        (self.root / 'tmp/scratch').write_text('x')
        v = dg.check_targets(['/tmp/scratch'], dg.load_approved(None), self.probe(), dg.DEFAULT_GUARDED)
        self.assertEqual(self.reasons(v), [])

    def test_rm_subcommand_deletes_only_when_everything_passes(self):
        self.bind('/mnt/nvme_pool/ai-models/archive')
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', ''), ('/mnt/user/ai-models/archive', 1000, 'no', '')])
        env = {**os.environ, 'DELETE_GUARD_ROOT': str(self.root), 'DELETE_GUARD_DOCKER': str(self.docker)}
        r = subprocess.run(CLI + ['rm', '--approved', str(self.approved), '/mnt/user/ai-models/OsaurusAI', '/mnt/user/ai-models/archive'],
                           env=env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertTrue((self.pool / 'OsaurusAI').exists(), 'one refusal refuses the whole command')
        r = subprocess.run(CLI + ['rm', '--approved', str(self.approved), '/mnt/user/ai-models/OsaurusAI'], env=env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertFalse((self.pool / 'OsaurusAI').exists())
        self.assertTrue((self.pool / 'archive').exists())


class SshProbe(Fixture):
    def test_remote_probe_refuses_the_same_way(self):
        """A fake ssh that runs the remote command locally proves the quoting and the read-only probes end to end."""
        fake = self.root / 'bin'
        fake.mkdir()
        (fake / 'ssh').write_text('#!/bin/bash\nwhile [ "$1" = -o ]; do shift 2; done\nshift\nexec bash -c "$*"\n')
        (fake / 'ssh').chmod(0o755)
        (fake / 'docker').write_text(self.docker.read_text())
        (fake / 'docker').chmod(0o755)
        self.bind(str(self.pool / 'archive'))  # the fake ssh runs on the real filesystem, so real paths
        (self.pool / 'archive' / dg.MARKER).write_text('keep')
        env = {**os.environ, 'PATH': f'{fake}{os.pathsep}{os.environ["PATH"]}'}
        r = subprocess.run(CLI + ['check', '--host', 'host-b', str(self.pool) + '/*'], env=env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn('protected_marker', r.stderr)
        self.assertIn('bind_source', r.stderr)
        # ssh that cannot connect (exit 255) must be a refusal, never "no marker, no mount, nothing there"
        (fake / 'ssh').write_text('#!/bin/bash\necho "Host key verification failed." >&2\nexit 255\n')
        down = subprocess.run(CLI + ['check', '--host', 'host-b', str(self.pool / 'OsaurusAI')], env=env, capture_output=True, text=True)
        self.assertEqual(down.returncode, 1, down.stderr)
        self.assertIn('fail closed', down.stderr)
        down = subprocess.run(CLI + ['rm', '--host', 'host-b', str(self.pool / 'OsaurusAI')], env=env, capture_output=True, text=True)
        self.assertEqual(down.returncode, 1, down.stderr)
        self.assertTrue((self.pool / 'OsaurusAI').exists())
        bad = subprocess.run(CLI + ['check', '--host', 'host-b', '/tmp/x;rm -rf /*'], env=env, capture_output=True, text=True)
        self.assertNotEqual(bad.returncode, 0)


if __name__ == '__main__':
    unittest.main()
