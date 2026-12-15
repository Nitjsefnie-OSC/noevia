"""Tests for delete_guard. The headline test is the exact command from the 2026-12-11 incident, which must be refused.

The second half are regression tests for the findings of the independent T2 review of the first version (B1-B4,
I1-I7, N1-N3): every one fails on the first version (commit d5062476) and passes now.
"""
import json
import os
import shutil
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
                    'docker run --rm img echo hi', 'git rm -r old', 'docker rm web', 'echo rm -rf'):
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
        a = self.approve([('/mnt/user/ai-models/OsaurusAI', 1000, 'no', '')], host='n5')
        v = self.refused('ssh root@n5 "rm -rf /mnt/user/ai-models/OsaurusAI"', a, probe=self.probe(host_label='n5'))
        self.assertEqual(self.reasons(v), [])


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


if __name__ == '__main__':
    unittest.main()
