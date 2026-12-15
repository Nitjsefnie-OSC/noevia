"""Tests for delete_guard. The headline test is the exact command from the 2026-12-11 incident, which must be refused.

The second half are regression tests for the findings of the independent T2 review of the first version (B1-B4,
I1-I7, N1-N3): every one fails on the first version (commit d5062476) and passes now.
"""
import json
import os
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
import time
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
FAR = '2099-01-01T00:00Z'


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name).resolve()
        self.pool = self.root / 'mnt/nvme_pool/ai-models'
        self.pool.mkdir(parents=True)
        (self.root / 'mnt/user').mkdir(parents=True)
        (self.root / 'mnt/user/ai-models').symlink_to(self.pool)
        for name in ENTRIES:
            d = self.pool / name
            d.mkdir()
            (d / 'weights.gguf').write_bytes(b'x' * 1000)
        self.fd = self.root / 'fake'
        self.fd.mkdir()
        self.docker = self.root / 'fake-docker'
        self.docker.write_text('''#!/bin/bash
D="%(d)s"
case "$1" in
  ps) [ -f "$D/ps_fail" ] && exit 1; n=$(cat "$D/count" 2>/dev/null || echo 0); echo $((n+1)) > "$D/count"; echo abc123;;
  inspect) n=$(cat "$D/count"); if [ -f "$D/sources2" ] && [ "$n" -ge 2 ]; then cat "$D/sources2"; else cat "$D/sources" 2>/dev/null; fi;;
  volume) case "$2" in ls) [ -f "$D/vdev" ] && echo vol1;; inspect) cat "$D/vdev" 2>/dev/null;; esac;;
esac
exit 0
''' % {'d': self.fd})
        self.docker.chmod(0o755)
        self.approved = self.root / 'approved.tsv'
        self.env = {**os.environ, 'DELETE_GUARD_ROOT': str(self.root), 'DELETE_GUARD_DOCKER': str(self.docker)}

    def probe(self, **kw):
        return dg.Probe(str(self.root), docker=[str(self.docker)], **kw)

    def bind(self, *sources, second=None):
        (self.fd / 'sources').write_text(''.join(s + '\n' for s in sources))
        if second is not None:
            (self.fd / 'sources2').write_text(''.join(s + '\n' for s in second))

    def write_list(self, rows, host='local', expires=FAR, approver='owner 2026-12-15 test', extra_header=''):
        head = ''
        if approver:
            head += '# approved-by: %s\n' % approver
        if host:
            head += '# host: %s\n' % host
        if expires:
            head += '# expires: %s\n' % expires
        self.approved.write_text(head + extra_header + ''.join('\t'.join(map(str, r)) + '\n' for r in rows))

    def approve(self, rows, **kw):
        self.write_list(rows, **kw)
        return dg.load_approved(str(self.approved), trust='any')

    def reasons(self, verdicts):
        return [r for v in verdicts for r in v.reasons]

    def has(self, verdicts, text):
        return any(text in r for r in self.reasons(verdicts))

    def refused(self, command, approved=None, probe='local'):
        approved = approved or dg.load_approved(None)
        p = self.probe() if probe == 'local' else probe
        return dg.check_command(command, approved, p, dg.DEFAULT_GUARDED)

    # signing (I5)
    def keys(self):
        key = self.root / 'ownerkey'
        subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(key)], check=True)
        signers = self.root / 'allowed_signers'
        signers.write_text('owner namespaces="delete-guard" ' + (self.root / 'ownerkey.pub').read_text())
        return key, signers

    def sign(self, key):
        sig = Path(str(self.approved) + '.sig')
        sig.unlink(missing_ok=True)
        subprocess.run(['ssh-keygen', '-Y', 'sign', '-q', '-f', str(key), '-n', 'delete-guard', str(self.approved)], check=True)

    def cli(self, *args, stdin=None, env=None):
        return subprocess.run(CLI + list(args), input=stdin, env=env or self.env, capture_output=True, text=True)


class IncidentCommand(Fixture):
    def test_exact_incident_command_is_refused_static(self):
        verdicts = dg.check_command(INCIDENT_COMMAND, dg.load_approved(None), None, dg.DEFAULT_GUARDED)
        self.assertTrue(verdicts, 'the nested rm must be found inside ssh "ssh \'...\'"')
        self.assertTrue(self.has(verdicts, 'glob_in_static_mode'), self.reasons(verdicts))

    def test_exact_incident_command_is_refused_with_probes_even_if_everything_is_listed(self):
        """The old guard printed NONE_MOUNTED. The real bind source is the pool path; docker inspect sees it."""
        self.bind('/mnt/nvme_pool/ai-models/archive')
        rows = [('/mnt/user/ai-models/' + n, 1_000_000, 'no', 'x') for n in ENTRIES]
        approved = self.approve(rows, host='host-b')
        verdicts = dg.check_command(INCIDENT_COMMAND, approved, self.probe(host_label='host-b'), dg.DEFAULT_GUARDED)
        refused = [v for v in verdicts if not v.ok]
        self.assertEqual([os.path.basename(v.path) for v in refused], ['archive'])
        self.assertTrue(any('contains_bind_source' in r or 'same_inode' in r for r in refused[0].reasons), refused[0].reasons)
        self.assertEqual(len(verdicts), len(ENTRIES), 'every glob match was checked')

    def test_exact_incident_command_cli_and_hook(self):
        self.bind('/mnt/nvme_pool/ai-models/archive')
        r = self.cli('check-command', INCIDENT_COMMAND)
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn('REFUSED', r.stderr)
        h = self.cli('hook', stdin=json.dumps({'tool_name': 'Bash', 'tool_input': {'command': INCIDENT_COMMAND}}))
        self.assertEqual(h.returncode, 2, h.stderr)
        for name in ENTRIES:
            self.assertTrue((self.pool / name / 'weights.gguf').exists())

    def test_hook_passes_harmless_commands(self):
        run = lambda cmd: self.cli('hook', stdin=json.dumps({'tool_name': 'Bash', 'tool_input': {'command': cmd}}))
        for cmd in ('ls -la /mnt/user/ai-models', 'rm -f /tmp/some-scratch-file', 'git mv a b', 'mv a.txt b.txt',
                    'docker run --rm img echo hi', 'git rm --cached old', 'echo rm -rf'):
            self.assertEqual(run(cmd).returncode, 0, cmd)
        self.assertEqual(self.cli('hook', stdin=json.dumps({'tool_name': 'Read', 'tool_input': {'file_path': '/x'}})).returncode, 0)


class Checks(Fixture):
    def test_unlisted_path_under_a_guarded_root_is_refused(self):
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], dg.load_approved(None), self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(self.has(v, 'guarded_path_needs_approval'))
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], self.approve([]), self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(self.has(v, 'not_in_approved_list'))

    def test_listed_with_size_and_sole_copy_no_passes(self):
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', 're-downloadable')])
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertEqual(self.reasons(v), [])

    def test_sole_copy_unknown_or_yes_is_refused(self):
        for value in ('yes', 'unknown', ''):
            a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, value, '')])
            v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(), dg.DEFAULT_GUARDED)
            self.assertTrue(self.has(v, 'sole_copy_is'), value)

    def test_protected_marker_blocks_the_dir_its_children_and_its_parent(self):
        (self.pool / 'archive' / dg.MARKER).write_text('sole copy of the model archive; do not delete')
        a = self.approve([('/mnt/user/ai-models/archive', 2000, 'no', ''), ('/mnt/user/ai-models/archive/weights.gguf', 1000, 'no', ''),
                          ('/mnt/user/ai-models', 99000, 'no', '')])
        for target, expect in (('/mnt/user/ai-models/archive', 'protected_marker'), ('/mnt/user/ai-models/archive/weights.gguf', 'protected_marker'),
                               ('/mnt/user/ai-models', 'contains_protected')):
            v = dg.check_targets([target], a, self.probe(), dg.DEFAULT_GUARDED)
            self.assertTrue(self.has(v, expect), (target, self.reasons(v)))

    def test_bind_source_found_through_the_user_share_alias(self):
        self.bind('/mnt/nvme_pool/ai-models/archive')
        (self.root / 'mnt/user/ai-models').unlink()
        (self.root / 'mnt/user/ai-models').mkdir()  # union view that is not a symlink
        for name in ENTRIES:
            (self.root / 'mnt/user/ai-models' / name).mkdir()
        a = self.approve([('/mnt/user/ai-models/archive', 1000, 'no', '')])
        v = dg.check_targets(['/mnt/user/ai-models/archive'], a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(self.has(v, 'bind_source'), self.reasons(v))

    def test_inside_a_bind_source_needs_mount_ack(self):
        self.bind('/mnt/nvme_pool/ai-models/archive')
        path = '/mnt/user/ai-models/archive/weights.gguf'
        a = self.approve([(path, 1000, 'no', '')])
        self.assertTrue(self.has(dg.check_targets([path], a, self.probe(), dg.DEFAULT_GUARDED), 'inside_bind_source'))
        a = self.approve([(path, 1000, 'no', '', 'mount_ack')])
        self.assertEqual(self.reasons(dg.check_targets([path], a, self.probe(), dg.DEFAULT_GUARDED)), [])

    def test_rm_subcommand_deletes_only_when_everything_passes(self):
        key, signers = self.keys()
        self.bind('/mnt/nvme_pool/ai-models/archive')
        self.write_list([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', ''), ('/mnt/user/ai-models/archive', 1000, 'no', '')])
        self.sign(key)
        common = ['--approved', str(self.approved), '--allowed-signers', str(signers)]
        r = self.cli('rm', *common, '/mnt/user/ai-models/OsaurusAI', '/mnt/user/ai-models/archive')
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertTrue((self.pool / 'OsaurusAI').exists(), 'one refusal refuses the whole command')
        r = self.cli('rm', *common, '/mnt/user/ai-models/OsaurusAI')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertFalse((self.pool / 'OsaurusAI').exists())
        self.assertTrue((self.pool / 'archive').exists())


class SshProbeBasics(Fixture):
    def fake_ssh(self, body):
        fake = self.root / 'bin'
        fake.mkdir(exist_ok=True)
        (fake / 'ssh').write_text(body)
        (fake / 'ssh').chmod(0o755)
        (fake / 'docker').write_text(self.docker.read_text())
        (fake / 'docker').chmod(0o755)
        return {**os.environ, 'PATH': f'{fake}{os.pathsep}{os.environ["PATH"]}'}

    LOCAL_SSH = '#!/bin/bash\nwhile [ "$1" = -o ]; do shift 2; done\nshift\nexec bash -c "$*"\n'

    def test_remote_probe_refuses_the_same_way_and_fails_closed(self):
        env = self.fake_ssh(self.LOCAL_SSH)
        self.bind(str(self.pool / 'archive'))
        (self.pool / 'archive' / dg.MARKER).write_text('keep')
        r = self.cli('check', '--host', 'host-b', str(self.pool) + '/*', env=env)
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn('protected_marker', r.stderr)
        self.assertIn('bind_source', r.stderr)
        env = self.fake_ssh('#!/bin/bash\necho "Host key verification failed." >&2\nexit 255\n')
        down = self.cli('check', '--host', 'host-b', str(self.pool / 'OsaurusAI'), env=env)
        self.assertEqual(down.returncode, 1, down.stderr)
        self.assertIn('fail closed', down.stderr)
        down = self.cli('rm', '--host', 'host-b', str(self.pool / 'OsaurusAI'), env=env)
        self.assertEqual(down.returncode, 1, down.stderr)
        self.assertTrue((self.pool / 'OsaurusAI').exists())


# ----------------------------------------------------------------------------------------------------------------------
# Regression tests for the T2 review. Each fails on d5062476.
# ----------------------------------------------------------------------------------------------------------------------
class ReviewB(Fixture):
    def payload(self, cmd):
        return json.dumps({'tool_name': 'Bash', 'tool_input': {'command': cmd}})

    def test_B1_hook_exits_2_on_every_failure_not_1(self):
        env = SshProbeBasics.fake_ssh(self, '#!/bin/bash\necho "Host key verification failed." >&2\nexit 255\n')
        cmd = 'rm -rf /mnt/user/ai-models/archive'
        r = self.cli('hook', '--host', 'host-b', stdin=self.payload(cmd), env=env)
        self.assertEqual(r.returncode, 2, 'failed ssh probe: ' + r.stderr)
        r = self.cli('hook', '--protected', '/does/not/exist.txt', stdin=self.payload(cmd))
        self.assertEqual(r.returncode, 2, 'traceback path: ' + r.stderr)
        r = self.cli('hook', stdin='not json')
        self.assertEqual(r.returncode, 2, 'bad JSON')
        r = self.cli('hook', stdin=json.dumps({'tool_name': 'Bash', 'tool_input': 'rm -rf /mnt/x'}))
        self.assertEqual(r.returncode, 2, 'non-dict tool_input')
        r = self.cli('hook', stdin=json.dumps(['a']))
        self.assertEqual(r.returncode, 2, 'non-dict payload')
        r = self.cli('hook', '--host', 'host-b', stdin=self.payload('rm -rf /mnt/user/a\\ b;c/*'), env=env)
        self.assertEqual(r.returncode, 2, 'odd glob toward ssh')
        self.assertEqual(self.cli('hook', stdin=self.payload('ls /mnt/user')).returncode, 0, 'no delete: pass')

    def test_B2_wrappers_with_arguments_and_shell_keywords_do_not_hide_a_delete(self):
        for cmd in ('sudo -u root rm -rf /mnt/user/ai-models/archive',
                    'timeout 600 rm -rf /mnt/user/ai-models/archive',
                    'nice -n 5 rm -rf /mnt/user/ai-models/archive',
                    'if true; then rm -rf /mnt/user/ai-models/archive; fi',
                    'for d in /mnt/user/ai-models/*; do rm -rf "$d"; done',
                    '{ rm -rf /mnt/user/ai-models/archive; }'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    def test_B3_unquoted_ssh_command_is_scanned(self):
        v = self.refused('ssh host-b rm -rf /mnt/user/ai-models/archive')
        self.assertTrue(self.reasons(v), 'unquoted ssh host rm')
        v = self.refused('ssh -o BatchMode=yes -p 22 root@host-b rm -rf /mnt/user/ai-models/*')
        self.assertTrue(self.reasons(v))
        v = self.refused('ssh host-b docker exec web rm -rf /data/x')
        self.assertTrue(self.has(v, 'inside_container'))

    def test_B4_remote_deletes_are_not_judged_by_the_local_machine(self):
        # an unguarded-looking remote path on a data share, local fixture has no such dir
        v = self.refused('ssh n5 "rm -rf /mnt/user/models-old"')
        self.assertTrue(self.reasons(v) and self.has(v, 'remote_host_not_probed'), self.reasons(v))
        # even with a (local) approval for the path: the approval says local, the delete runs elsewhere
        a = self.approve([('/mnt/user/ai-models/archive', 1000, 'no', '')])
        v = self.refused('ssh n5 "rm -rf /mnt/user/ai-models/archive"', a)
        self.assertTrue(self.reasons(v), 'approval for this machine must not cover another machine')
        # the guard told that machine IS the target: judged there
        # a remote delete typed inside ssh is refused whatever the approval says (round 7: the parser never lowers the backstop); the checked way
        # to delete there is `delete-guard --host n5 rm PATH`
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', '')], host='n5')
        v = self.refused('ssh root@n5 "rm -rf /mnt/user/ai-models/OsaurusAI"', a, probe=self.probe(host_label='n5'))
        self.assertTrue(any('backstop' in r for r in self.reasons(v)), self.reasons(v))
        self.assertEqual(self.reasons(dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(host_label='n5'), dg.DEFAULT_GUARDED)), [])


class ReviewI(Fixture):
    def test_I1_the_raw_target_is_realpathed_so_dotdot_goes_through_symlinks(self):
        (self.root / 'mnt/user/sub').mkdir()
        (self.root / 'mnt/user/models-old').mkdir()
        (self.root / 'tmp').mkdir()
        (self.root / 'tmp/s').symlink_to('../mnt/user/sub')
        v = dg.check_targets(['/tmp/s/../models-old'], dg.load_approved(None), self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(self.reasons(v), '/tmp/s/../models-old is really /mnt/user/models-old')
        a = self.approve([('/mnt/user/models-old', 0, 'no', '')])
        self.assertEqual(self.reasons(dg.check_targets(['/tmp/s/../models-old'], a, self.probe(), dg.DEFAULT_GUARDED)), [])

    def test_I2_variables_substitutions_braces_and_tilde_are_refused(self):
        for t in ('/mnt/user/$D', '/mnt/user/{ai-models,x}', '/mnt/user/ai-models/{a..c}', '~/x', '/mnt/user/`id`', '/mnt/user/${X}/y'):
            v = dg.check_targets([t], dg.load_approved(None), self.probe(), dg.DEFAULT_GUARDED)
            self.assertTrue(self.reasons(v), t)

    def test_I3_pool_disk_and_remote_mount_roots_are_top_level(self):
        for t in ('/mnt/nvme_pool', '/mnt/disk1', '/mnt/remotes/N5_ai-models', '/mnt/user', '/mnt/user0', '/mnt'):
            v = dg.check_targets([t], self.approve([(t, 1, 'no', '')]), self.probe(), dg.DEFAULT_GUARDED)
            self.assertTrue(self.has(v, 'top_level_path'), t)

    def test_I4_static_mode_refuses_every_glob_and_guarded_path(self):
        for t in ('/mnt/user/ai-mod*', '/mnt/*/ai-models', '/mnt/user/ai-models/?rchive', '/mnt/user/[a]i-models'):
            v = dg.check_targets([t], dg.load_approved(None), None, dg.DEFAULT_GUARDED)
            self.assertTrue(self.has(v, 'glob_in_static_mode'), t)
        v = dg.check_targets(['/mnt/user/anything/at/all'], dg.load_approved(None), None, dg.DEFAULT_GUARDED)
        self.assertTrue(self.reasons(v), 'static mode never passes a guarded path (everything under /mnt is guarded)')
        v = dg.check_targets(['/tmp/../mnt/user/x'], dg.load_approved(None), None, dg.DEFAULT_GUARDED)
        self.assertTrue(self.has(v, 'dotdot_in_static_mode'))

    def test_I5_approval_list_trust_expiry_host_size_cap_and_du_failure(self):
        path = '/mnt/user/ai-models/OsaurusAI'
        # unsigned list written by "an agent": not root-owned -> untrusted
        self.write_list([(path, 1000, 'no', '')])
        a = dg.load_approved(str(self.approved))
        self.assertIn('approved_list_untrusted', a.error)
        # signed by the owner key: trusted; tampered after signing: refused; no signature: refused
        key, signers = self.keys()
        self.sign(key)
        a = dg.load_approved(str(self.approved), allowed_signers=str(signers))
        self.assertEqual(a.error, '')
        self.assertEqual(self.reasons(dg.check_targets([path], a, self.probe(), dg.DEFAULT_GUARDED)), [])
        self.approved.write_text(self.approved.read_text().replace('1000', '9000'))
        self.assertIn('bad_signature', dg.load_approved(str(self.approved), allowed_signers=str(signers)).error)
        Path(str(self.approved) + '.sig').unlink()
        self.assertIn('not_signed', dg.load_approved(str(self.approved), allowed_signers=str(signers)).error)
        # forged header, expired, wrong host, missing host / expiry
        self.assertIn('expired', self.approve([(path, 1000, 'no', '')], expires='2020-01-01T00:00Z') and dg.load_approved(str(self.approved), trust='any').error)
        self.write_list([(path, 1000, 'no', '')], host='')
        self.assertIn('no_host', dg.load_approved(str(self.approved), trust='any').error)
        self.write_list([(path, 1000, 'no', '')], expires='')
        self.assertIn('expires', dg.load_approved(str(self.approved), trust='any').error)
        a = self.approve([(path, 1000, 'no', '')], host='another-machine')
        self.assertTrue(self.has(dg.check_targets([path], a, self.probe(), dg.DEFAULT_GUARDED), 'approved_for_another_host'))
        # fixed byte cap, no slack: one byte over refuses
        (self.pool / 'OsaurusAI' / 'extra').write_bytes(b'y')
        a = self.approve([(path, 1000, 'no', '')])
        self.assertTrue(self.has(dg.check_targets([path], a, self.probe(), dg.DEFAULT_GUARDED), 'bigger_than_approved'))
        # file-count cap
        (self.pool / 'OsaurusAI' / 'extra').unlink()
        a = self.approve([(path, 1000, 'no', '', 'no', 0)])
        self.assertTrue(self.has(dg.check_targets([path], a, self.probe(), dg.DEFAULT_GUARDED), 'more_files_than_approved'))
        # du failure (unreadable directory) = refuse, not zero bytes
        locked = self.pool / 'OsaurusAI' / 'locked'
        locked.mkdir()
        (locked / 'f').write_bytes(b'z')
        locked.chmod(0)
        self.addCleanup(lambda: locked.chmod(0o755))
        if os.geteuid() != 0:
            a = self.approve([(path, 10 ** 9, 'no', '')])
            self.assertTrue(self.has(dg.check_targets([path], a, self.probe(), dg.DEFAULT_GUARDED), 'size_unmeasurable'))

    def test_I6_rm_uses_the_same_ssh_argv_one_file_system_and_rechecks_binds(self):
        args = dg._build_parser().parse_args(['rm', '--host', 'host-b', '--ssh-opt=-oHostKeyAlias=pin', '/mnt/user/x'])
        argv = dg._rm_argv(args, ['/mnt/user/x'])
        self.assertIn('-oHostKeyAlias=pin', argv)
        self.assertIn('--one-file-system', argv[-1])
        local = dg._rm_argv(dg._build_parser().parse_args(['rm', '/x']), ['/x'])
        if sys.platform.startswith('linux'):
            self.assertIn('--one-file-system', local)
        # a container starts between the check and the delete: the re-check aborts
        key, signers = self.keys()
        self.bind(second=['/mnt/nvme_pool/ai-models/OsaurusAI'])
        self.write_list([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', '')])
        self.sign(key)
        r = self.cli('rm', '--approved', str(self.approved), '--allowed-signers', str(signers), '/mnt/user/ai-models/OsaurusAI')
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn('state changed', r.stderr)
        self.assertTrue((self.pool / 'OsaurusAI').exists())

    def test_I7_more_delete_forms_are_found(self):
        for cmd in ('rsync -a --delete /tmp/empty/ /mnt/user/ai-models/archive/',
                    'mv /mnt/user/ai-models/archive /tmp/trash',
                    'docker exec web rm -rf /archive',
                    'docker exec web sh -c "rm -rf /archive/*"',
                    'docker volume rm cowork_data',
                    'docker compose down -v',
                    'truncate -s 0 /mnt/user/ai-models/archive/MANIFEST.tsv',
                    'dd if=/dev/zero of=/mnt/user/ai-models/archive/x',
                    'python3 -c "import shutil; shutil.rmtree(\'/mnt/user/ai-models/archive\')"',
                    'rsync -a --delete /tmp/e/ n5:/mnt/user/ai-models/archive/'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    def test_N1_named_volume_bound_to_a_host_directory_counts_as_a_bind_source(self):
        (self.fd / 'vdev').write_text('/mnt/nvme_pool/ai-models/OsaurusAI\n')
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', '')]),
                             self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(self.has(v, 'bind_source'), self.reasons(v))

    def test_N2_markers_are_found_deeper_than_four_levels(self):
        deep = self.pool / 'uncensored' / 'a' / 'b' / 'c' / 'd' / 'e' / 'f'
        deep.mkdir(parents=True)
        (deep / dg.MARKER).write_text('keep')
        a = self.approve([('/mnt/user/ai-models/uncensored', 10 ** 6, 'no', '')])
        v = dg.check_targets(['/mnt/user/ai-models/uncensored'], a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(self.has(v, 'contains_protected'), self.reasons(v))

    def test_N3_no_allow_no_docker_flag_but_a_host_without_docker_is_fine(self):
        r = self.cli('check', '--allow-no-docker', '/mnt/user/x')
        self.assertEqual(r.returncode, 2, 'the flag no longer exists')
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', '')])
        nodocker = dg.Probe(str(self.root), docker=['/definitely/not/installed/docker'])
        self.assertEqual(self.reasons(dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, nodocker, dg.DEFAULT_GUARDED)), [])
        (self.fd / 'ps_fail').write_text('x')
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, self.probe(), dg.DEFAULT_GUARDED)
        self.assertTrue(self.has(v, 'docker_unavailable'), 'Docker installed but unreadable is a refusal')


# ----------------------------------------------------------------------------------------------------------------------
# Regression tests for the T2 RE-review (N-A..N-H). The attack cases come from the reviewer's harness (rr3914.py).
# ----------------------------------------------------------------------------------------------------------------------
class ReviewN(Fixture):
    def setUp(self):
        super().setUp()
        (self.root / 'tmp/scratch/build').mkdir(parents=True)
        (self.root / 'tmp/scratch/f').write_text('x')
        (self.root / 'home/user/scratch').mkdir(parents=True)
        (self.root / 'home/user/scratch/x').write_text('x')
        self.bind('/mnt/user/ai-models/a')

    def payload(self, cmd, cwd=None):
        d = {'tool_name': 'Bash', 'tool_input': {'command': cmd}}
        if cwd:
            d['cwd'] = cwd
        return json.dumps(d)

    def hook(self, cmd, cwd=None, env=None):
        return self.cli('hook', stdin=self.payload(cmd, cwd), env=env).returncode

    def passes(self, cmd, cwd='/tmp/scratch', probe='local'):
        p = self.probe() if probe == 'local' else probe
        return dg.check_command(cmd, dg.load_approved(None), p, dg.DEFAULT_GUARDED, cwd=cwd)

    def test_NA_docker_run_compose_exec_and_find_delete_inside_a_container_are_refused(self):
        for cmd in ('docker run --rm -v /mnt/user/ai-models:/m alpine rm -rf /m/b',
                    'docker run --rm -v /mnt/user/ai-models:/m alpine sh -c "rm -rf /m/*"',
                    'docker --context other exec web rm -rf /models',
                    'docker exec web find /models -delete',
                    'docker compose run --rm web rm -rf /models',
                    'docker compose -f x.yaml --project-name p exec web rm -rf /models',
                    'docker-compose exec web rm -rf /models',
                    'docker container exec web rm -rf /models',
                    'sudo docker exec web sh -lc "rm -rf /models"',
                    'podman run --rm img rm -rf /x',
                    "docker exec -i web sh <<'EOF'\nrm -rf /models\nEOF"):
            v = self.refused(cmd)
            self.assertTrue(self.has(v, 'inside_container'), (cmd, self.reasons(v)))

    def test_NA_sudo_group_option_naming_docker_does_not_stop_the_scan(self):
        for cmd in ('cd /mnt/user/ai-models && sudo -g docker rm -rf ./*', 'cd /mnt/user/ai-models && sudo -u git rm -rf *',
                    'sudo -nu git rm -rf /mnt/user/ai-models/a', 'sudo -g docker rm -rf /mnt/user/ai-models/b'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    def test_NA_ordinary_container_commands_still_pass(self):
        for cmd in ('docker run --rm -v "$PWD":/w img make', 'docker run --rm img echo hi', 'docker exec web ls /models',
                    'docker compose up -d web', 'docker compose exec web cat /etc/hosts', 'docker compose rm -sf web',
                    'docker rm -f web', 'docker image rm old', 'docker container prune -f', 'docker logs web 2>&1 | grep "rm -rf /data"'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    def test_NB_a_leading_double_slash_is_collapsed(self):
        self.assertEqual(dg.norm('//mnt'), '/mnt')
        self.assertEqual(dg.norm('//mnt/user/x/'), '/mnt/user/x')
        self.assertEqual(dg.norm('///'), '/')
        for cmd in ('ssh n5 rm -rf //mnt', 'ssh n5 rm -rf //', 'ssh n5 rm -rf //mnt/user/appdata', 'ssh n5 rm -rf /mnt//user/appdata',
                    'rm -rf //mnt/user/models-old'):
            self.assertTrue(self.reasons(dg.check_command(cmd, dg.load_approved(None), None, dg.DEFAULT_GUARDED)), 'static: ' + cmd)
        self.assertTrue(self.has(dg.check_command('ssh n5 rm -rf //mnt', dg.load_approved(None), None, dg.DEFAULT_GUARDED), 'top_level_path'))

    def test_NC_python_perl_node_deletes_in_every_form(self):
        for cmd in ("python3 - <<'PY'\nimport shutil\nshutil.rmtree('/mnt/user/ai-models/b')\nPY",
                    "python3 -Ic \"import shutil; shutil.rmtree('/mnt/user/ai-models/b')\"",
                    "python3 -c \"import shutil,sys; shutil.rmtree(sys.argv[1])\" /mnt/user/ai-models/b",
                    "python3 -c \"import os; os.remove('/mnt/user/ai-models/b/w.gguf')\"",
                    "perl -MFile::Path=rmtree -e 'rmtree(\"/mnt/user/ai-models/b\")'",
                    "perl -e 'unlink glob \"/mnt/user/ai-models/b/*\"'",
                    "node -e \"require('fs').rmSync('/mnt/user/ai-models/b',{recursive:true})\"",
                    "ruby -e \"require 'fileutils'; FileUtils.rm_rf('/mnt/user/ai-models/b')\"",
                    "cat <<'PY' | python3\nimport shutil\nshutil.rmtree('/mnt/user/ai-models/b')\nPY"):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)
        # code that deletes without naming a path cannot be checked
        v = self.refused("python3 -c \"import shutil,sys; shutil.rmtree(sys.argv[1])\"")
        self.assertTrue(self.has(v, 'interpreter_delete_not_checkable'))
        # code that deletes a scratch path passes; code that does not delete passes
        self.assertEqual(self.reasons(self.passes("python3 -c \"import os; os.remove('/tmp/scratch/f')\"")), [])
        self.assertEqual(self.reasons(self.passes("python3 -c \"print(1)\"")), [])
        self.assertEqual(self.reasons(self.passes("python3 - <<'PY'\nprint('hello')\nPY")), [])
        # text that names both a delete and a guarded path is refused by the backstop even when the code only prints it
        self.assertTrue(self.has(self.refused("python3 - <<'PY'\nprint('rm -rf /mnt/user/ai-models')\nPY"), 'backstop'))

    def test_NE_relative_targets_resolve_against_the_payload_cwd(self):
        for cmd in ('rm -rf build', 'rm -rf node_modules dist', 'rm -f ./f', "find . -name '*.pyc' -delete", 'cd /tmp/scratch && rm -f f',
                    'cd build && rm -f ../f', 'rm -rf build/ && mkdir build', 'for f in f build; do rm -rf "$f"; done', 'x=f; rm -rf $x',
                    'mv build/out.txt f', 'git clean -fdx -n'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)
            self.assertEqual(self.hook(cmd, cwd='/tmp/scratch'), 0, cmd)
        # the same words are refused where the cwd is guarded, or when no cwd is known
        for cmd in ('rm -rf build', 'rm -rf *', 'rm -f ./b', "find . -name '*.gguf' -delete", 'git clean -fdx', 'git clean -fd',
                    'for f in b; do rm -rf "$f"; done'):
            self.assertTrue(self.reasons(self.passes(cmd, cwd='/mnt/user/ai-models')), cmd)
            self.assertEqual(self.hook(cmd, cwd='/mnt/user/ai-models'), 2, cmd)
        self.assertEqual(self.hook('rm -rf build'), 2, 'no cwd in the payload: a relative delete is refused')
        self.assertEqual(self.hook('rm -rf build', cwd='relative/dir'), 2, 'a relative cwd is not a cwd')
        self.assertEqual(self.hook('cd /mnt/user/ai-models && rm -rf *', cwd='/tmp/scratch'), 2, 'a literal cd moves the cwd')
        self.assertEqual(self.hook('cd "$X" && rm -rf *', cwd='/tmp/scratch'), 2, 'a cd the guard cannot resolve forgets the cwd')
        self.assertEqual(self.hook('cd .. && rm -rf *', cwd='/mnt/user/ai-models/b'), 2)

    def test_NE_tilde_home_tmpdir_and_loop_variables(self):
        env = {**self.env, 'HOME': '/home/user', 'TMPDIR': '/tmp/scratch/'}
        for cmd in ('rm -rf ~/scratch', 'rm -f "$HOME/scratch/x"', 'rm -f "${HOME}/scratch/x"', 'rm -f "$TMPDIR/x.log"', 'rm -f "${TMPDIR}/x.log"',
                    'rm -rf $TMPDIR/build', 'mv "$f" "$f.bak"', 'cd ~/scratch && rm -rf *'):
            self.assertEqual(self.hook(cmd, cwd='/tmp/scratch', env=env), 0, cmd)
        for cmd in ('rm -rf "$X"', 'rm -rf $X/build', 'rm -rf ~root/x', 'rm -rf "$TMPDIR/../../mnt/user/ai-models"', 'rm -rf "$UNKNOWN"/*'):
            self.assertEqual(self.hook(cmd, cwd='/tmp/scratch', env=env), 2, cmd)
        env = {**self.env, 'HOME': '/mnt/user/ai-models/b'}
        self.assertEqual(self.hook('rm -rf ~/x', cwd='/tmp/scratch', env=env), 2, '~ is expanded, then judged like any path')
        env = {k: v for k, v in self.env.items() if k != 'TMPDIR'}
        self.assertEqual(self.hook('rm -f "$TMPDIR/x"', cwd='/tmp/scratch', env=env), 2, 'TMPDIR unknown: refuse')
        self.assertEqual(self.hook('rm -f "${TMPDIR:-/tmp/scratch}/x"', cwd='/tmp/scratch', env=env), 0)
        v = self.refused('for d in /mnt/user/ai-models/*; do rm -rf "$d"; done')
        self.assertTrue(self.reasons(v), 'a loop variable is replaced by what the loop lists')

    def test_NE_prose_that_mentions_rm_is_not_a_delete(self):
        for cmd in ('git commit -m "chore: rm -rf the old build dir"', 'echo "next: rm -rf build"',
                    'echo rm -rf build', 'printf "%s" "rm -rf build"', "sed -i 's/rm foo/bar/' Makefile",
                    'gh pr create --title x --body "Removes the rm -rf of the build dir"', 'grep rm /mnt/user/appdata/noevia/x.log',
                    'grep -rn "rm -rf" .', "cat <<'EOF' > notes.md\nTo clean, rm -rf build\nEOF",
                    'git commit -F - <<EOF\nrm -rf build\nEOF', 'gh pr comment 1 --body-file - <<EOF\nrm -rf build\nEOF',
                    'rsync -a --exclude rm /tmp/scratch/ /tmp/scratch/g/', 'git rm -r --cached build', 'npm rm lodash', 'cargo clean',
                    'make clean', 'trash build', 'ls -la | grep rm'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)
        # prose that names a delete AND a guarded path is the backstop's documented false positive (workaround: -F / --body-file)
        for cmd in ('git commit -m "rm -rf /mnt/user/ai-models"', 'echo rm -rf /mnt/user/ai-models', 'printf "%s" "rm -rf /mnt/user/ai-models/b"',
                    'gh pr create --title x --body "Removes the rm -rf of /mnt/user/ai-models/b"',
                    "cat <<'EOF' > notes.md\nTo clean, rm -rf /mnt/user/ai-models\nEOF"):
            self.assertTrue(self.has(self.passes(cmd), 'backstop'), cmd)

    def test_NE_text_that_IS_run_as_a_script_is_still_scanned(self):
        for cmd in ('sh -c "rm -rf /mnt/user/ai-models/b"', 'bash -lc "rm -rf /mnt/user/ai-models/b"', 'bash -ec "rm -rf /mnt/user/ai-models/b"',
                    'sudo sh -c "rm -rf /mnt/user/ai-models/b"', 'eval "rm -rf /mnt/user/ai-models/b"', 'su root -c "rm -rf /mnt/user/ai-models/b"',
                    'ssh h "rm -rf /mnt/user/ai-models/b"', 'echo "rm -rf /mnt/user/ai-models/b" | sh', 'printf %s "rm -rf /mnt/user/ai-models/b" | sudo bash',
                    'sh <<< "rm -rf /mnt/user/ai-models/b"', "bash <<'EOF'\nrm -rf /mnt/user/ai-models/b\nEOF",
                    "cat <<EOF | sh\nrm -rf /mnt/user/ai-models/b\nEOF", "ssh h <<'EOF'\nrm -rf /mnt/user/ai-models/b\nEOF",
                    'git commit -m "$(rm -rf /mnt/user/ai-models/b)"', 'echo "x `rm -rf /mnt/user/ai-models/b`"', 'x=`rm -rf /mnt/user/ai-models/b`',
                    'echo "<<EOF"\nrm -rf /mnt/user/ai-models/b\nEOF', 'watch "rm -rf /mnt/user/ai-models/b"',
                    'xargs sh -c "rm -rf /mnt/user/ai-models/b"', 'find . -exec sh -c "rm -rf /mnt/user/ai-models/b" \\;'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    def test_ND_more_delete_forms(self):
        for cmd in ('find /mnt/user/ai-models -execdir rm -rf {} +', 'find /mnt/user/ai-models -mindepth 1 -exec /bin/rm -rf {} +',
                    'find -L /mnt/user/ai-models -delete', 'rsync -a --del /empty/ /mnt/user/ai-models/', 'rsync -a --delete-after /e/ /mnt/user/ai-models/',
                    'rsync -a --remove-source-files /mnt/user/ai-models/b/ /tmp/scratch/', 'rsync -a --remove-source-files n5:/mnt/user/x/ /tmp/scratch/',
                    'mv --target-directory=/tmp/scratch /tmp/scratch/f /mnt/user/ai-models/b', 'mv --target-directory /tmp/scratch /mnt/user/ai-models/b',
                    'mv -ft /tmp/scratch /mnt/user/ai-models/b /tmp/scratch/f', 'mv -t/tmp/scratch /mnt/user/ai-models/b',
                    'tar --remove-files -cf /tmp/x.tar /mnt/user/ai-models/b', 'x=`rm -rf /mnt/user/ai-models/b`', 'echo $(rm -rf /mnt/user/ai-models/b)',
                    'c=rm; $c -rf /mnt/user/ai-models/b', '$c -rf /tmp/scratch/f', 'git -C /mnt/user/ai-models clean -fdx', 'cd /mnt/user/ai-models && git clean -fdx',
                    'cd /mnt/user/ai-models && truncate -s 0 w.gguf', 'cd /mnt/user/ai-models && dd if=/dev/null of=b/w.gguf'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)
        self.assertEqual(self.reasons(self.passes('mv --target-directory=/tmp/scratch/build /tmp/scratch/f')), [])
        self.assertEqual(self.reasons(self.passes('git clean -n -fdx')), [])
        self.assertEqual(self.reasons(self.passes('tar -cf /tmp/scratch/x.tar build')), [])

    # ---- round 3 (R3-1, R3-2, R3-3) ----
    def test_R31_anything_after_the_quoted_ssh_part_does_not_disable_the_check(self):
        quoted = '"sudo rm -rf /mnt/user/ai-models/b"'
        for tail in ('2>&1', '| tail -5', '> out.log', '>> out.log', '2>/dev/null', '&> out.log', '# cleanup', '2>&1 | tee x.log', '< /dev/null',
                     '2> err.log', '&& echo done', '; echo done'):
            cmd = 'ssh h %s %s' % (quoted, tail)
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)
        for cmd in ('timeout 60 ssh h "sudo rm -rf /mnt/user/ai-models/b" 2>&1',
                    'ssh -o BatchMode=yes n5 "find /mnt/user/ai-models/b -delete" 2>&1',
                    'ssh n5 "cd /mnt/user && rm -rf ai-models" 2>&1',
                    'ssh a "ssh b \'rm -rf /mnt/user/ai-models/b\'" 2>&1',
                    'ssh h rm -rf /mnt/user/ai-models/b 2>&1',
                    'rm -rf /mnt/user/ai-models/b 2>&1', 'rm -rf /mnt/user/ai-models/b > /dev/null 2>&1',
                    'rm -rf /mnt/user/ai-models/b # tidy'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    def test_R31_redirects_and_comments_do_not_become_targets_or_prose_holes(self):
        # an allowed command with a redirect or a comment is still allowed (the redirect target is not a deletion target)
        for cmd in ('rm -rf build 2>&1', 'rm -rf build > /dev/null 2>&1', 'rm -rf build # old build', 'rm -rf build 2>/dev/null | tail -1',
                    'ssh h "ls /mnt/user/ai-models" 2>&1', 'ssh h "echo hi" | tail -5'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)
        # a here-string still feeds a shell
        self.assertTrue(self.reasons(self.refused('sh <<< "rm -rf /mnt/user/ai-models/b" 2>&1')))

    def test_R32_a_commit_message_heredoc_is_text_not_commands(self):
        body = 'fix: the guard\n\nThe hook reads rm -rf build and unlink forms.\nIt is "quoted", it\'s a (paren) and # not a comment.\n'
        for cmd in ('git commit -m "$(cat <<\'EOF\'\n%sEOF\n)"' % body,
                    'git commit -m "$(cat <<EOF\n%sEOF\n)"' % body,
                    'git commit -am "$(cat <<\'EOF\'\n%sEOF\n)"' % body,
                    'gh pr create --title t --body "$(cat <<\'EOF\'\n%sEOF\n)"' % body,
                    'git add -A && git commit -m "$(cat <<\'EOF\'\n%sEOF\n)" && git push' % body):
            for cwd in ('/tmp/scratch', None):
                self.assertEqual(self.reasons(self.passes(cmd, cwd=cwd)), [], cmd)
        self.assertEqual(self.hook('git commit -m "$(cat <<\'EOF\'\n%sEOF\n)"' % body, cwd='/tmp/scratch'), 0)
        # naming BOTH a delete and a guarded path in the message is refused by the backstop (workaround: git commit -F file)
        both = 'git commit -m "$(cat <<\'EOF\'\nfix\n\nrm -rf /mnt/user/ai-models was never run.\nEOF\n)"'
        self.assertTrue(self.has(self.passes(both), 'backstop'))

    def test_R32_but_a_heredoc_command_substitution_that_runs_something_is_still_scanned(self):
        for cmd in ('git commit -m "$(rm -rf /mnt/user/ai-models/b)"',
                    'git commit -m "$(cat <<\'EOF\'\nmsg\nEOF\n; rm -rf /mnt/user/ai-models/b\n)"',
                    'echo "$(sh <<\'EOF\'\nrm -rf /mnt/user/ai-models/b\nEOF\n)"',
                    'git commit -m "$(bash <<\'EOF\'\nrm -rf /mnt/user/ai-models/b\nEOF\n)"',
                    'git commit -m "$(cat <<\'EOF\'\nmsg\nEOF\n)" && rm -rf /mnt/user/ai-models/b'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    def test_R33_the_hook_has_its_own_deadline_and_the_readme_sets_a_longer_timeout(self):
        self.assertLess(dg.DEFAULT_DEADLINE, 300)
        readme = (HERE / 'README.md').read_text()
        m = re.search(r'"timeout":\s*(\d+)', readme)
        self.assertTrue(m, 'the README hook config must set an explicit timeout')
        self.assertGreater(int(m.group(1)), dg.DEFAULT_DEADLINE)
        # a probe that hangs: fake docker sleeps; the hook must block (exit 2) within its own budget, not run the command
        (self.fd / 'docker-sleep').write_text('#!/bin/bash\nsleep 30\n')
        os.chmod(self.fd / 'docker-sleep', 0o755)
        t0 = time.time()
        r = self.cli('hook', stdin=self.payload('rm -rf /mnt/user/ai-models/b', cwd='/tmp/scratch'),
                     env={**self.env, 'DELETE_GUARD_DOCKER': str(self.fd / 'docker-sleep'), 'DELETE_GUARD_DEADLINE': '2'})
        self.assertEqual(r.returncode, 2, r.stderr)
        self.assertLess(time.time() - t0, 15)
        self.assertIn('deadline', r.stderr)

    def test_R33_a_bad_deadline_value_does_not_disable_it(self):
        r = self.cli('hook', stdin=self.payload('ls'), env={**self.env, 'DELETE_GUARD_DEADLINE': 'banana'})
        self.assertIn(r.returncode, (0, 2))
        self.assertEqual(dg._deadline_seconds({'DELETE_GUARD_DEADLINE': 'banana'}), dg.DEFAULT_DEADLINE)
        self.assertEqual(dg._deadline_seconds({'DELETE_GUARD_DEADLINE': '0'}), dg.DEFAULT_DEADLINE)
        self.assertEqual(dg._deadline_seconds({'DELETE_GUARD_DEADLINE': '9999'}), dg.DEFAULT_DEADLINE)

    def test_R3_readme_names_where_the_hook_belongs_and_covers_the_n5_roots(self):
        readme = (HERE / 'README.md').read_text()
        self.assertRegex(readme, r'(?i)only on machines where Docker (?:is )?always runs')
        example = (HERE / 'protected-paths.example.txt').read_text()
        self.assertIn('/volume1', example)
        self.assertRegex(readme, r'--host n5')

    def test_R3_extra_roots_in_the_protected_file_guard_a_remote_path_outside_mnt(self):
        prot = self.root / 'protected.txt'
        prot.write_text('# n5\nai-models\n/volume1\n')
        guarded = dg.load_protected(str(prot))
        cmd = 'ssh n5 "rm -rf /volume1/media/x" 2>&1'
        v = dg.check_command(cmd, dg.load_approved(None), None, guarded)
        self.assertTrue(self.reasons(v), 'a root added to the protected file guards the remote path')
        v = self.reasons(dg.check_command(cmd, dg.load_approved(None), None, dg.DEFAULT_GUARDED))
        self.assertTrue(any('backstop' in r and 'ssh' in r for r in v), 'without the root the ssh word is what refuses it')

    def test_R3_trap_and_rimraf(self):
        for cmd in ("trap 'rm -rf /mnt/user/ai-models/b' EXIT", 'npx rimraf /mnt/user/ai-models/b'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    # ---- round 4 (R4-1 .. R4-7) ----
    def test_R41_a_delete_inside_a_quoted_assignment_is_scanned(self):
        for cmd in ('out="$(ssh n5 \'sudo rm -rf /mnt/user/ai-models/b\' 2>&1)"; echo "$out"',
                    'if out="$(ssh n5 \'rm -rf /mnt/user/appdata\' 2>&1)"; then echo ok; fi',
                    'rc=0; out="$(ssh n5 \'rm -rf /mnt/user/appdata\')" || rc=$?',
                    'OUT="$(timeout 60 ssh -o BatchMode=yes n5 \'rm -rf /mnt/user/appdata\' 2>&1)"',
                    'x="$(rm -rf /mnt/user/ai-models/b)"', 'x="`rm -rf /mnt/user/ai-models/b`"',
                    'res="$(find /mnt/user/ai-models -name x -delete)"',
                    'x="$(python3 -c "import shutil; shutil.rmtree(\'/mnt/user/ai-models/b\')")"',
                    'out="$(ssh n5 <<\'EOF\'\nrm -rf /mnt/user/appdata\nEOF\n)"',
                    'out="$(ssh n5 "rm -rf /mnt/user/appdata")"', 'out="$(ssh n5 "sudo rm -rf /mnt/user/ai-models/b" 2>&1)"',
                    'export X="$(rm -rf /mnt/user/ai-models/b)"', 'echo "$(ssh n5 "rm -rf /mnt/user/appdata")"'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)
        for cmd in ('out="$(ls /tmp/scratch)"', 'x="$(date)"', 'v="$(git rev-parse HEAD)"', 'out="$(ssh n5 "ls /mnt/user/appdata" 2>&1)"'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    def test_R42_a_command_substitution_in_a_redirect_target_is_still_scanned(self):
        for cmd in ('echo hi > "$(rm -rf /mnt/user/ai-models/b; echo /tmp/x)"', 'ls 2> "$(rm -rf /mnt/user/ai-models/b)"',
                    'cat < "$(rm -rf /mnt/user/ai-models/b)"', 'echo hi > `rm -rf /mnt/user/ai-models/b`', 'echo hi > $(rm -rf /mnt/user/ai-models/b)'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)
        self.assertEqual(self.reasons(self.passes('echo hi > "/tmp/scratch/out file.log"')), [])

    def test_R43_false_heredoc_starts_do_not_hide_the_lines_after_them(self):
        for cmd in ('echo hi # write it with <<EOF\nrm -rf /mnt/user/ai-models/b', '(( x = 1 << 3 ))\nrm -rf /mnt/user/ai-models/b',
                    'x=$((1 << 3)); rm -rf /mnt/user/ai-models/b',
                    'cat <<E"O"F\nx\nEOF\nrm -rf /mnt/user/ai-models/b', 'cat <<E\\OF\nx\nEOF\nrm -rf /mnt/user/ai-models/b',
                    'cat <<"EOF"x\nx\nEOFx\nrm -rf /mnt/user/ai-models/b', 'cat <<EOF\nnever ended\nrm -rf /mnt/user/ai-models/b'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)
        for cmd in ("cat <<'EOF'\nhello\nEOF", 'cat <<E"O"F\nhello\nEOF\nls', "git commit -F - <<'EOF'\nhello\nEOF"):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    def test_R45_source_and_a_script_written_by_a_heredoc_then_run_are_scanned(self):
        for cmd in ("source /dev/stdin <<'EOF'\nrm -rf /mnt/user/ai-models/b\nEOF", ". /dev/stdin <<'EOF'\nrm -rf /mnt/user/ai-models/b\nEOF",
                    "cat <<'EOF' > /tmp/x.sh\nrm -rf /mnt/user/ai-models/b\nEOF\nbash /tmp/x.sh",
                    "tee /tmp/x.sh <<'EOF' >/dev/null\nrm -rf /mnt/user/ai-models/b\nEOF\nsh /tmp/x.sh",
                    "cat > /tmp/x.sh <<'EOF'\nrm -rf /mnt/user/ai-models/b\nEOF\nsource /tmp/x.sh",
                    "cat > /tmp/x.sh <<'EOF'\nrm -rf /mnt/user/ai-models/b\nEOF\nchmod +x /tmp/x.sh\n/tmp/x.sh",
                    "cat > /tmp/x.py <<'EOF'\nimport shutil; shutil.rmtree('/mnt/user/ai-models/b')\nEOF\npython3 /tmp/x.py"):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)
        for cmd in ("cat <<'EOF' > notes.md\nrm -rf build\nEOF\ncat notes.md", "cat > /tmp/scratch/x.sh <<'EOF'\necho hi\nEOF\nbash /tmp/scratch/x.sh"):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    def test_R46_an_infinite_or_huge_deadline_value_fails_closed_not_open(self):
        for raw in ('inf', '-inf', '1e400', 'nan', ''):
            self.assertEqual(dg._deadline_seconds({'DELETE_GUARD_DEADLINE': raw}), dg.DEFAULT_DEADLINE, raw)
        for raw in ('inf', '1e400'):
            r = self.cli('hook', stdin=self.payload('ls'), env={**self.env, 'DELETE_GUARD_DEADLINE': raw})
            self.assertEqual(r.returncode, 0, r.stderr)
            r = self.cli('hook', stdin=self.payload('rm -rf /mnt/user/ai-models/b', cwd='/tmp/scratch'), env={**self.env, 'DELETE_GUARD_DEADLINE': raw})
            self.assertEqual(r.returncode, 2, r.stderr)

    def test_R47_the_alarm_is_cancelled_when_the_hook_returns(self):
        import io
        import signal
        args = dg._build_parser().parse_args(['hook', '--root', str(self.root)])
        old = sys.stdin
        sys.stdin = io.StringIO(self.payload('ls'))
        try:
            self.assertEqual(dg._run_hook(args), 0)
        finally:
            sys.stdin = old
        self.assertEqual(signal.alarm(0), 0, 'a pending alarm would kill the process after the hook returned')

    # ---- round 5 (R5-1 .. R5-8) and the fail-closed backstop ----
    def test_R51_a_here_string_to_a_shell_is_a_script(self):
        for cmd in ("ssh n5 bash <<< 'rm -rf /mnt/user/appdata'", "ssh n5 'bash -s' <<< \"rm -rf /mnt/user/appdata\"",
                    'ssh n5 sudo bash <<< "rm -rf /mnt/user/appdata"', 'ssh n5 sh <<<"rm -rf /mnt/user/appdata" 2>&1',
                    "out=\"$(ssh n5 bash <<< 'rm -rf /mnt/user/appdata')\"", 'source /dev/stdin <<< "rm -rf /mnt/user/ai-models/b"',
                    ". /dev/stdin <<< 'rm -rf /mnt/user/ai-models/b'", 'sudo -s <<< "rm -rf /mnt/user/ai-models/b"',
                    'bash -s <<< "rm -rf /mnt/user/ai-models/b"', 'sh <<< "rm -rf /mnt/user/ai-models/b"',
                    'ssh n5 <<< "rm -rf /mnt/user/appdata"', 'python3 <<< "import shutil; shutil.rmtree(\'/mnt/user/ai-models/b\')"'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)
        for cmd in ('bash <<< "echo hi"', 'ssh n5 bash <<< "df -h"', 'source .venv/bin/activate && pytest'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    def test_R52_escaped_quotes_inside_a_captured_ssh_keep_their_meaning(self):
        for cmd in ('out="$(ssh n5 "sudo sh -c \\"rm -rf /mnt/user/appdata\\"" 2>&1)"', 'x="$(ssh n5 "bash -c \\"rm -rf /mnt/user/appdata\\"")"',
                    'echo "$(ssh n5 "sudo sh -c \\"rm -rf /mnt/user/appdata\\"")"'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    def test_R53_a_heredoc_runner_is_found_across_continuation_lines_and_trailing_pipes(self):
        for cmd in ("ssh -o BatchMode=yes \\\n  n5 <<'EOF'\nrm -rf /mnt/user/appdata\nEOF",
                    "cat <<'EOF' \\\n  | bash\nrm -rf /mnt/user/ai-models/b\nEOF", "cat <<'EOF' |\nrm -rf /mnt/user/ai-models/b\nEOF\nbash",
                    "cat <<'EOF' | \\\n  sudo bash\nrm -rf /mnt/user/ai-models/b\nEOF", "ssh n5 \\\n  bash -s <<'EOF'\nrm -rf /mnt/user/appdata\nEOF"):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    def test_R54_a_written_script_is_found_under_another_spelling(self):
        body = "cat > x.sh <<'EOF'\nrm -rf /mnt/user/ai-models/b\nEOF\n"
        for run in ('chmod +x x.sh && ./x.sh', 'bash ./x.sh', 'source ./x.sh', 'sudo ./x.sh', 'bash < x.sh', 'ssh n5 bash -s < x.sh',
                    "ssh n5 'bash -s' < x.sh", 'cd .. && bash scratch/x.sh', 'cp x.sh y.sh && bash y.sh', "bash -c 'bash x.sh'"):
            self.assertTrue(self.reasons(self.refused(body + run)), run)

    def test_R56_the_word_source_in_a_title_and_a_data_file_are_not_code(self):
        for cmd in ("gh pr create --title \"fix: source maps\" --body \"$(cat <<'EOF'\nrun rm -rf build first\nEOF\n)\"",
                    "cat > in.txt <<'EOF'\nunlink thing\nEOF\npython3 parse.py in.txt",
                    "cat > notes.md <<'EOF'\nrm -rf build\nEOF\nbash lint.sh notes.md"):
            self.assertEqual(self.reasons(self.passes(cmd, cwd=None)), [], cmd)

    def test_R57_the_ansi_c_heredoc_delimiter(self):
        self.assertTrue(self.reasons(self.refused("cat <<$'EOF'\nhi\nEOF\nrm -rf /mnt/user/ai-models/b\n$EOF")))

    def test_R58_comment_after_a_paren_and_heredoc_marks_inside_braces_and_brackets(self):
        for cmd in ('(true)#<<EOF\nrm -rf /mnt/user/ai-models/b', 'echo ${x:-<<EOF}\nrm -rf /mnt/user/ai-models/b',
                    'echo $[1<<3]\nrm -rf /mnt/user/ai-models/b'):
            self.assertTrue(self.reasons(self.refused(cmd)), cmd)

    def test_BACKSTOP_a_delete_word_and_a_protected_path_anywhere_refuse_unless_the_parser_accounts_for_every_delete(self):
        # the documented false positive: prose that names BOTH a delete verb and a protected path
        for cmd in ('git commit -m "docs: rm -rf /mnt/user/ai-models is blocked"', 'echo "unlink /mnt/user/ai-models/b"',
                    "git commit -F - <<'EOF'\nrm -rf /mnt/user/ai-models\nEOF"):
            v = self.reasons(self.refused(cmd))
            self.assertTrue(any('backstop' in r for r in v), (cmd, v))
        # the workaround, and prose that names only one of the two
        for cmd in ('git commit -F msg.txt', 'echo "rm usage"', 'git rm deploy/release-kit/archive-step.sh', 'ls /mnt/user/ai-models',
                    'git commit -m "docs: the ai-models folder is protected"'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)
        # round 7: the parser never exempts. A real, safe delete next to a protected path or ssh is refused too (the price of no count exception)
        for cmd in ('rm -rf build && ls /mnt/user', "find /tmp/scratch -name '*.pyc' -exec rm -f {} +; ls /mnt/user", 'rm -f /tmp/scratch/x; ssh n5 uptime'):
            self.assertTrue(any('backstop' in r for r in self.reasons(self.passes(cmd))), cmd)
        # a delete the parser did not find, next to one it did
        self.assertTrue(self.reasons(self.refused("rm -rf build; ssh n5 bash <<< 'rm -rf /mnt/user/appdata'")))
        # a delete verb with no targets next to a protected path
        self.assertTrue(self.reasons(self.refused('rm -rf; echo /mnt/user/ai-models')))
        # shell words that cannot be parsed: refuse when a delete verb is there
        self.assertTrue(self.reasons(self.refused("echo $'it\\'s'; rm -rf /mnt/user/ai-models/b")))
        self.assertTrue(self.reasons(self.refused('echo "it; rm -rf /tmp/scratch/x')))
        self.assertEqual(self.reasons(self.passes('echo "unbalanced; no delete word')), [])
        self.assertEqual(self.hook("git commit -m \"docs: rm -rf /mnt/user/ai-models\"", cwd='/tmp/scratch'), 2)
        self.assertEqual(self.hook("git commit -m \"docs: no deletes here\"", cwd='/tmp/scratch'), 0)

    # ---- round 6 (F1 .. F8) ----
    HIDDEN = ['awk \'BEGIN{system("rm -rf /mnt/user/ai-models/b")}\'', 'env -S "rm -rf /mnt/user/ai-models/b"',
              'make -f /dev/stdin <<< "all:; rm -rf /mnt/user/ai-models/b"', 'rm${IFS}-rf${IFS}/mnt/user/ai-models/b',
              'git -c alias.x="!rm -rf /mnt/user/ai-models/b" x', "sed -n '1e rm -rf /mnt/user/ai-models/b' /etc/hosts",
              'flock /tmp/l -c "rm -rf /mnt/user/ai-models/b"', 'ssh n5 \'awk "BEGIN{system(\\"rm -rf /mnt/user/appdata\\")}"\'']
    DECOYS = ['mv a.log a.log.1; ', 'mv -f /tmp/scratch/a /tmp/scratch/a2 && ', 'dd if=/dev/null of=/tmp/scratch/z; ', 'git clean -fdq; ',
              'screen -dm bash -c "rm -f /tmp/scratch/x"; ', 'su root -c "rm -f /tmp/scratch/x"; ', "find /tmp/scratch -name x -exec rm -f {} +; ",
              'rm -f /tmp/scratch/x; ', 'rsync -a --delete /tmp/scratch/a/ /tmp/scratch/b/; ', 'git mv a b; ']

    def test_F1_a_decoy_does_not_switch_the_backstop_off(self):
        for hidden in self.HIDDEN:
            self.assertTrue(self.reasons(self.passes(hidden)), 'alone: ' + hidden)
            for decoy in self.DECOYS:
                self.assertTrue(self.reasons(self.passes(decoy + hidden)), decoy + hidden)

    def test_F2_the_directory_of_env_C_and_sudo_D_is_where_relative_targets_are_judged(self):
        for cmd in ("env -C /mnt/user/ai-models sh -c 'rm -rf *'", 'env -C /mnt/user/ai-models rm -rf b', 'env --chdir=/mnt/user/ai-models rm -rf b',
                    'env --chdir /mnt/user/ai-models rm -rf b', 'sudo -D /mnt/user/ai-models rm -rf b', 'sudo --chdir=/mnt/user/ai-models rm -rf b',
                    'systemd-run --working-directory=/mnt/user/ai-models rm -rf b', 'env -C /mnt/user/ai-models rm -rf ./*',
                    'env -C "$X" rm -rf b'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)
        self.assertEqual(self.reasons(self.passes('env -C /tmp/scratch rm -rf build', cwd='/mnt/user/appdata/repo')), [])
        self.assertEqual(self.reasons(self.passes('sudo -D /tmp/scratch rm -rf build', cwd='/mnt/user/appdata/repo')), [])

    def test_F3_a_cd_that_may_have_failed_does_not_decide_where_a_relative_delete_runs(self):
        guarded_cwd = '/mnt/user/appdata/repo'
        for cmd in ('cd /tmp/nope; rm -rf build', 'cd /tmp/nope 2>/dev/null; rm -rf build dist', 'cd /tmp/nope\nrm -rf build', 'cd /tmp/scratch || true; rm -rf build',
                    'pushd /tmp/nope; rm -rf build'):
            self.assertTrue(self.reasons(self.passes(cmd, cwd=guarded_cwd)), cmd)
        # round 7: no cd is trusted; the tool call's cwd is always a candidate, so a guarded cwd refuses a relative delete after any cd
        for cmd in ('cd /tmp/scratch && rm -rf build', 'cd /tmp/scratch && cd build && rm -rf x'):
            self.assertTrue(self.reasons(self.passes(cmd, cwd=guarded_cwd)), cmd)
        self.assertEqual(self.reasons(self.passes('cd /tmp/scratch; rm -rf build', cwd='/tmp/scratch')), [])
        self.assertEqual(self.reasons(self.passes('cd /tmp/scratch && cd build && rm -rf x', cwd='/tmp/scratch')), [])

    def test_F4_the_exclusion_follows_the_command_not_the_previous_word(self):
        for cmd in ('grep -rn unlink /mnt/user/appdata/noevia/src', "rg -n 'rmSync|rmtree' /mnt/user/appdata/x", 'ssh n5 "journalctl -u docker | grep -c unlink"',
                    'cat /mnt/user/appdata/app.log | grep -i truncate', 'git -C /mnt/user/appdata/noevia rm --cached secrets.env',
                    'git rm -r --cached /mnt/user/appdata/noevia/x'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)
        # round 7: only the pattern of a grep and `git rm --cached` are text; docker rm, compose rm and the rest are delete words
        for cmd in ('docker compose -f /mnt/user/appdata/noevia/compose.yml rm -sf web', 'ssh n5 docker rm -f old-web',
                    'docker -H ssh://n5 compose -p x rm -f web', 'man -P "rm -rf /mnt/user/ai-models/b" ls',
                    'git -c alias.x="!env -i rm -rf /mnt/user/ai-models/b" x', 'git -c alias.x="!sudo rm -rf /mnt/user/ai-models/b" x',
                    'grep -rn x /mnt/user/appdata "$(rm -rf /mnt/user/ai-models/b)"', 'grep "$(rm -rf /mnt/user/ai-models/b)" f',
                    'git -C /mnt/user/appdata/noevia rm -rf .', "awk 'BEGIN{system(\"env -u gh rm -rf /mnt/user/ai-models/b\")}'",
                    'env -u git rm -rf /mnt/user/ai-models/b; ', 'sudo -g docker rm -rf /mnt/user/ai-models/b;'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)
        for cmd in ('git -c alias.x="!rm -rf /mnt/user/ai-models/b" x', 'git commit -m "docs: rm -rf /mnt/user/ai-models"',
                    'grep x f | xargs rm -rf /mnt/user/ai-models/b', 'echo x; grep y z; rm -rf /mnt/user/ai-models/b',
                    'ls -d /mnt/user/ai-models/* | parallel rm -rf {}', 'ls /mnt/user/ai-models | xargs -I{} rm -rf {}'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)
        readme = (HERE / 'README.md').read_text()
        self.assertNotIn('`git commit -m "... rm -rf ..."`, `echo`, `gh --body`, `sed \'s/rm foo/\'`, `grep rm /path` and `cat <<EOF` prose pass', readme)

    def test_F5_rclone_deletes(self):
        for cmd in ('rclone purge /mnt/user/ai-models/b', 'rclone delete /mnt/user/ai-models', 'rclone sync /tmp/scratch/f /mnt/user/ai-models',
                    'rclone move /mnt/user/ai-models/b /tmp/scratch/g', 'rclone deletefile /mnt/user/ai-models/b/w.gguf', 'rclone rmdirs /mnt/user/ai-models',
                    'ssh n5 "rclone purge /mnt/user/appdata"', 'rclone copy /tmp/scratch/f /mnt/user/ai-models --delete-after',
                    'rclone -v --dry-run=false purge /mnt/user/ai-models/b', 'rclone moveto /mnt/user/ai-models/b /tmp/scratch/g'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)
        for cmd in ('rclone copy /tmp/scratch/f remote:bk', 'rclone ls remote:', 'rclone sync /tmp/scratch/f remote:bk', 'rclone lsd /mnt/user/appdata'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    def test_F8_the_backstop_word_count_is_linear(self):
        cmd = "cat > notes.md <<'EOF'\n" + ('rm stale unlink note ' + 'x' * 30 + '\n') * 5000 + 'EOF'
        t0 = time.time()
        dg._delete_words(dg._raw(cmd))
        self.assertLess(time.time() - t0, 3)
        t0 = time.time()
        self.assertEqual(self.reasons(self.passes(cmd)), [])
        self.assertLess(time.time() - t0, 10)

    def test_F6_F7_the_limits_the_review_listed_are_in_the_readme(self):
        readme = (HERE / 'README.md').read_text()
        for needle in ('`: > file`', '`cp /dev/null`', '`ln -sf`', 'symlink made earlier in the same command'):
            self.assertIn(needle, readme)

    # ---- round 7 (R7-1 .. R7-6): remove the attack surface instead of patching spellings ----
    REPO = '/mnt/user/appdata/repo'
    HIDDEN7 = ['awk \'BEGIN{system("rm -rf /mnt/user/ai-models/b")}\'', 'env -S "rm -rf /mnt/user/ai-models/b"',
               'git -c alias.x="!rm -rf /mnt/user/ai-models/b" x', 'make -f /dev/stdin <<< "all:; rm -rf /mnt/user/ai-models/b"']

    def test_R71_a_decoy_with_several_parsed_deletes_cannot_hide_a_word(self):
        decoys = ['mkdir -p /tmp/scratch/dst && rsync -a --remove-source-files /tmp/scratch/a /tmp/scratch/f /tmp/scratch/dst/; ',
                  'rsync -a --remove-source-files /tmp/scratch/a /tmp/scratch/f /tmp/scratch/g /tmp/scratch/dst/; ',
                  'cd /tmp/p && bash x.sh; cd /tmp/q && bash x.sh; ', 'rm -f /tmp/scratch/a /tmp/scratch/b; ', 'rm -f /tmp/scratch/a; rm -f /tmp/scratch/a; ']
        for hidden in self.HIDDEN7:
            for decoy in decoys:
                self.assertTrue(self.reasons(self.passes(decoy + hidden)), decoy + hidden)
        self.assertTrue(self.reasons(self.passes("cat > x.sh <<'EOF'\nrm -f a\nEOF\ncd /tmp/p && bash x.sh; cd /tmp/q && bash x.sh; "
                                                 "awk 'BEGIN{system(\"rm -rf /mnt/user/ai-models/b\")}'")))
        for cmd in ('env -u git rm -rf /mnt/user/ai-models/b', 'sudo -g docker rm -rf /mnt/user/ai-models/b', 'echo x; env -u gh rm -rf /mnt/user/ai-models/b'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)

    def test_R72_env_sudo_and_doas_options_are_read_the_way_getopt_reads_them(self):
        for cmd in ('env -C/mnt/user/ai-models rm -rf b', 'env -iC /mnt/user/ai-models rm -rf b', "env -vC /mnt/user/ai-models sh -c 'rm -rf *'",
                    'env -iC/mnt/user/ai-models rm -rf b', 'sudo -D/mnt/user/ai-models rm -rf b', 'sudo -nD /mnt/user/ai-models rm -rf b',
                    'env -u X -C /mnt/user/ai-models rm -rf b', 'doas -D /mnt/user/ai-models rm -rf b',
                    'systemd-run -p WorkingDirectory=/mnt/user/ai-models rm -rf b', 'systemd-run --property=WorkingDirectory=/mnt/user/ai-models rm -rf b',
                    'nsenter --wd=/mnt/user/ai-models rm -rf b', 'env -iC "$X" rm -rf b'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)
        for cmd in ('env -iC /tmp/scratch rm -rf build', 'env -C/tmp/scratch rm -rf build', 'sudo -D/tmp/scratch rm -rf build', 'env -vC /tmp/scratch sh -c "rm -rf build"'):
            self.assertEqual(self.reasons(self.passes(cmd, cwd=self.REPO)), [], cmd)

    def test_R73_a_relative_delete_is_judged_in_every_directory_a_cd_may_have_gone_to(self):
        for cmd in ('cd /tmp/nope && true; rm -rf build', 'cd /tmp/nope && make; rm -rf build dist', 'cd /tmp/nope && ls || true; rm -rf build',
                    '(cd /tmp/scratch && ls); rm -rf build', 'cd /tmp/scratch && cd - && rm -rf build', 'cd /tmp/x || exit 1; rm -rf build',
                    'cd /tmp/scratch && rm -rf build', 'pushd /tmp/scratch && rm -rf build; popd', 'cd /tmp/scratch; popd; rm -rf build'):
            self.assertTrue(self.reasons(self.passes(cmd, cwd=self.REPO)), cmd)
        for cmd in ('cd /mnt/user/ai-models; cd /tmp/scratch; rm -rf b', 'cd /mnt/user/ai-models && cd - && rm -rf b'):
            self.assertTrue(self.reasons(self.passes(cmd, cwd='/tmp/scratch')), cmd)
        for cmd in ('cd /tmp/scratch && cd build && rm -rf x', '(cd /tmp/scratch && ls); rm -rf f'):
            self.assertEqual(self.reasons(self.passes(cmd, cwd='/tmp/scratch')), [], cmd)

    def test_R74_rclone_global_flags_do_not_hide_the_subcommand(self):
        for cmd in ('rclone --config /dev/null purge /mnt/user/ai-models/b', 'rclone --log-file L sync /tmp/scratch/empty /mnt/user/ai-models',
                    'ssh n5 "rclone --config X purge /mnt/user/appdata"', 'rclone --config /dev/null -v --transfers 4 move /mnt/user/ai-models/b remote:',
                    'rclone copy --remove-source-files /mnt/user/ai-models/b remote:bk', 'rclone bisync /mnt/user/ai-models/b remote:bk',
                    'rclone dedupe /mnt/user/ai-models/b', 'rclone --config /dev/null sync $SRC $DST'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)
        for cmd in ('rclone sync /mnt/user/appdata remote:bk', 'rclone --config /boot/config/plugins/rclone/.rclone.conf sync /mnt/user/appdata remote:bk',
                    'rclone copy /mnt/user/ai-models remote:', 'rclone --config /dev/null lsd remote:', 'rclone purge remote:old'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    def test_R75_git_rm_without_cached_deletes_tracked_files(self):
        for cmd in ('git -C /mnt/user/appdata/repo rm -rfq .', 'cd /mnt/user/appdata/repo && git rm -rfq .', 'git rm -rfq build'):
            self.assertTrue(self.reasons(self.passes(cmd, cwd=self.REPO)), cmd)
        for cmd in ('git -C /mnt/user/appdata/repo rm -rq --cached .', 'git rm -r --cached build', 'git rm deploy/x.sh'):
            self.assertEqual(self.reasons(self.passes(cmd, cwd='/tmp/scratch' if 'repo' not in cmd else self.REPO)), [], cmd)
        self.assertTrue(self.reasons(self.passes('git rm -rfq build', cwd='/mnt/user/appdata/repo')))

    def test_R76_the_text_exemptions_are_the_grep_pattern_and_git_rm_cached_only(self):
        for cmd in ('man -P "rm -rf /mnt/user/ai-models/b" ls', 'git -c alias.x="!env -i rm -rf /mnt/user/ai-models/b" x',
                    'git -c alias.x="!nice rm -rf /mnt/user/ai-models/b" x', 'grep x f; awk \'BEGIN{system("rm -rf /mnt/user/ai-models/b")}\'',
                    'grep -rn "$(rm -rf /mnt/user/ai-models/b)" /tmp/scratch', 'which rm /mnt/user/ai-models', 'docker compose rm -f web; ls /mnt'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)
        for cmd in ('grep -rn unlink /mnt/user/appdata/noevia/src', "rg -n 'rmSync|rmtree' /mnt/user/appdata/x", 'grep -e unlink -e "rm -rf" /mnt/user/appdata/x',
                    'ssh n5 "journalctl -u docker | grep -c unlink"', 'git -C /mnt/user/appdata/noevia rm --cached secrets.env'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    # ---- round 8 (R8-1 .. R8-6) ----
    def test_R81_rclone_on_the_fly_local_backends_and_local_type_remotes_are_this_machine(self):
        for cmd in ('rclone purge :local:/mnt/user/ai-models/b', 'rclone purge :local,links:/mnt/user/ai-models/b', 'rclone sync /tmp/scratch/f :local:/mnt/user/ai-models',
                    'rclone --config C purge loc:/mnt/user/ai-models/b', 'rclone --config C delete models:/mnt/user/ai-models', 'rclone move /tmp/scratch/f loc:ai-models/b'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)
        for cmd in ('rclone sync /mnt/user/appdata remote:bk', 'rclone copy /mnt/user/ai-models remote:', 'rclone purge remote:old', 'rclone sync :local:/tmp/scratch/f remote:bk',
                    'rclone --config /boot/config/plugins/rclone/.rclone.conf sync /mnt/user/appdata remote:bk'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    def test_R82_a_grep_family_option_that_runs_a_command_is_not_a_pattern(self):
        for cmd in ('rg --pre rm . /mnt/user/ai-models/b', 'rg --pre rm -l x /mnt/user/ai-models', "rg --pre rm --pre-glob '*.gguf' x /mnt/user/ai-models",
                    'ssh n5 "true; rg --pre rm . /mnt/user/appdata"', 'ag --pager "rm -rf /mnt/user/ai-models/b" x .', 'rg --hostname-bin rm x /mnt/user/ai-models'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)
        self.assertTrue(self.reasons(self.passes('rg --pre rm . ./', cwd='/mnt/user/ai-models')), 'nothing in the text names a root: the parser must')
        self.assertEqual(self.reasons(self.passes('rg --pre rm . ./', cwd='/tmp/scratch')), [])
        for cmd in ('rg -n rmtree /mnt/user/appdata/x', 'grep -rn unlink /mnt/user/appdata/x'):
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)

    def test_R83_one_bare_approved_delete_guard_rm_runs_under_the_hook(self):
        script = shlex.quote(str(HERE / 'delete_guard.py'))
        ok = ('python3 %s rm --approved /tmp/scratch/approved.tsv /mnt/user/ai-models/old' % script, '%s rm /mnt/user/ai-models/old' % script,
              'python3 %s rm --approved=/tmp/scratch/approved.tsv --host n5 /mnt/user/ai-models/old' % script)
        for cmd in ok:
            self.assertEqual(self.reasons(self.passes(cmd)), [], cmd)
            self.assertEqual(self.hook(cmd, cwd='/tmp/scratch'), 0, cmd)
        for cmd in ('%s rm /mnt/user/ai-models/old; ls' % script, '%s rm /mnt/user/ai-models/old && ls /mnt' % script, '%s rm "$(echo /mnt/user/ai-models/old)"' % script,
                    '%s rm --allowed-signers /tmp/k --approved /tmp/l /mnt/user/ai-models/old' % script, '%s rm --protected /tmp/p /mnt/user/ai-models/old' % script,
                    'DELETE_GUARD_ALLOWED_SIGNERS=/tmp/k %s rm /mnt/user/ai-models/old' % script, '%s rm /mnt/user/ai-models/old # ok' % script,
                    'python3 /tmp/delete_guard.py rm /mnt/user/ai-models/old', 'echo %s rm /mnt/user/ai-models/old' % script):
            self.assertTrue(self.reasons(self.passes(cmd)) or self.hook(cmd, cwd='/tmp/scratch') == 2, cmd)
            self.assertEqual(self.hook(cmd, cwd='/tmp/scratch'), 2, cmd)
        copy = self.root / 'copy-of-guard' / 'delete_guard.py'
        copy.parent.mkdir()
        shutil.copy(HERE / 'delete_guard.py', copy)
        self.assertEqual(self.reasons(self.passes('python3 %s rm /mnt/user/ai-models/old' % shlex.quote(str(copy)))), [], 'an identical copy (a worktree) is this guard')
        copy.write_text(copy.read_text() + '\n# changed\n')
        self.assertTrue(self.reasons(self.passes('python3 %s rm /mnt/user/ai-models/old' % shlex.quote(str(copy)))), 'a modified copy is not')
        self.assertEqual(self.hook('python3 tools/delete-guard/delete_guard.py rm --approved a.tsv /mnt/user/ai-models/old', cwd=str(HERE.parent.parent)), 0)
        readme = (HERE / 'README.md').read_text()
        self.assertRegex(readme, r'delete-guard rm --approved')
        self.assertRegex(readme, r'--force-recreate')
        self.assertRegex(readme, r'--context n5 rm')

    def test_R84_cached_after_double_dash_is_a_path(self):
        repo = '/mnt/user/appdata/repo'
        self.assertTrue(self.reasons(self.passes('git -C %s rm -rq --ignore-unmatch . -- --cached' % repo, cwd=repo)))
        self.assertTrue(self.reasons(self.passes('git rm -rq --ignore-unmatch . -- --cached', cwd=repo)))
        self.assertEqual(self.reasons(self.passes('git rm -r --cached -- x', cwd='/tmp/scratch')), [])
        self.assertEqual(self.reasons(self.passes('git -C %s rm --cached -- x' % repo, cwd='/tmp/scratch')), [])

    def test_R86_two_deliberate_rclone_spellings(self):
        for cmd in ('awk \'BEGIN{system("true;rclone --user-agent \\"a|b\\" purge /mnt/user/ai-models/b")}\'',
                    '/opt/homebrew/bin/rclone"$NOPE_E" purge /mnt/user/ai-models/b'):
            self.assertTrue(self.reasons(self.passes(cmd)), cmd)

    def test_NG_the_bytes_that_are_verified_are_the_bytes_that_are_parsed(self):
        key, signers = self.keys()
        path = '/mnt/user/ai-models/OsaurusAI'
        self.write_list([(path, 1000, 'no', '')])
        self.sign(key)
        original = dg.verify_list_trust

        def swap_after_verify(*a, **kw):
            out = original(*a, **kw)
            self.approved.write_text(self.approved.read_text().replace('1000', '999999999'))  # the swap
            return out
        dg.verify_list_trust = swap_after_verify
        try:
            a = dg.load_approved(str(self.approved), allowed_signers=str(signers))
        finally:
            dg.verify_list_trust = original
        self.assertEqual(a.error, '')
        self.assertEqual(a.items[path].bytes, 1000, 'parsed the verified bytes, not the swapped file')

    def test_NH_a_docker_socket_without_a_usable_binary_is_a_refusal_not_no_docker(self):
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', '')])
        nodocker = dg.Probe(str(self.root), docker=['/definitely/not/installed/docker'])
        self.assertEqual(self.reasons(dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, nodocker, dg.DEFAULT_GUARDED)), [])
        (self.root / 'var/run').mkdir(parents=True)
        (self.root / 'var/run/docker.sock').write_text('')
        v = dg.check_targets(['/mnt/user/ai-models/OsaurusAI'], a, nodocker, dg.DEFAULT_GUARDED)
        self.assertTrue(self.has(v, 'docker_unavailable'), self.reasons(v))


if __name__ == '__main__':
    unittest.main()
