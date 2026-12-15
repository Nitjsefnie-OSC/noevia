"""release-hooks.sh start (T2 #3944 F2): cli-egress is recreated only after THIS runner's start has finished (a socket
newer than the runner container's start, plus the grants), never on a grants file left by the previous runner.

Runs the real hook with fake `docker compose` and `docker` (synthetic only; no container): `exec -T cli-runner sh -c …`
runs the hook's own check script locally, with /run/ mapped into a temporary directory, against a real unix socket.
"""
import os
import pathlib
import socket
import subprocess
import tempfile
import time
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
HOOKS = ROOT / 'deploy/cli-runner/release-hooks.sh'

FAKE_COMPOSE = r'''#!/usr/bin/env bash
echo "$*" >>"$T/compose.log"
args=("$@")
[ "${args[0]}" = --profile ] && args=("${args[@]:2}")
case "${args[0]}" in
  ps) echo fakecid ;;
  exec) script=${args[5]}; sh -c "${script//\/run\//$T/run/}" "${args[@]:6}" ;;
  up|stop) ;;
esac
'''
FAKE_DOCKER = '#!/usr/bin/env bash\necho "$STARTED_AT"\n'


class FreshStart(unittest.TestCase):
    def setUp(self):
        self.t = tempfile.mkdtemp()
        t = pathlib.Path(self.t)
        (t / 'run/noevia-cli').mkdir(parents=True)
        (t / 'run/cli-egress').mkdir(parents=True)
        (t / 'mnt').mkdir()
        (t / 'mnt/.noevia-cli-homes').write_text('')
        (t / 'img').write_text('x')
        (t / 'key').write_text('k')
        os.chmod(t / 'key', 0o400)
        os.chmod(t, 0o700)
        for name, body in (('compose', FAKE_COMPOSE), ('docker', FAKE_DOCKER), ('ok', '#!/bin/sh\nexit 0\n')):
            (t / name).write_text(body)
            os.chmod(t / name, 0o755)
        self.started = int(time.time()) - 100
        self.sock = None

    def tearDown(self):
        if self.sock:
            self.sock.close()

    def socket_at(self, mtime):
        path = os.path.join(self.t, 'run/noevia-cli/runner.sock')
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.bind(path)
        os.utime(path, (mtime, mtime))

    def grants(self):
        pathlib.Path(self.t, 'run/cli-egress/grants.json').write_text('[{"token":"x"}]')

    def start(self):
        t = self.t
        env = dict(os.environ, T=t, STARTED_AT=time.strftime('%Y-%m-%dT%H:%M:%S.123456789Z', time.gmtime(self.started)),
                   CLI_RUNNER_COMPOSE=f'{t}/compose', DOCKER=f'{t}/docker', CLI_EGRESS_WAIT_S='2',
                   CLI_HOMES_IMG=f'{t}/img', CLI_HOMES_MNT=f'{t}/mnt', CLI_HOMES_KEY=f'{t}/key',
                   CLI_HOMES_CRYPTSETUP=f'{t}/ok', CLI_HOMES_MOUNT=f'{t}/ok', CLI_HOMES_MOUNTPOINT=f'{t}/ok',
                   CLI_HOMES_NO_APPDATA_BACKUP='1', CLI_HOMES_ROOT_UID=str(os.getuid()), CLI_HOMES_ROOT_GID=str(os.getgid()),
                   TZ='UTC')
        r = subprocess.run(['bash', str(HOOKS), 'start'], env=env, capture_output=True, text=True, timeout=60)
        log = pathlib.Path(t, 'compose.log').read_text() if pathlib.Path(t, 'compose.log').exists() else ''
        return r, log

    def test_a_stale_grants_file_without_a_fresh_socket_starts_no_proxy(self):
        self.grants()  # left on the volume by the previous runner
        r, log = self.start()
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn('no fresh socket', r.stderr)
        self.assertNotIn('force-recreate cli-egress', log)

    def test_a_socket_older_than_this_runner_s_start_is_not_fresh(self):
        self.grants()
        self.socket_at(self.started - 50)  # the previous runner's socket
        r, log = self.start()
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertNotIn('force-recreate cli-egress', log)

    def test_a_fresh_socket_without_grants_starts_no_proxy(self):
        self.socket_at(self.started + 5)
        r, log = self.start()
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertNotIn('force-recreate cli-egress', log)

    def test_a_fresh_file_that_is_not_a_socket_is_not_fresh(self):
        self.grants()
        path = os.path.join(self.t, 'run/noevia-cli/runner.sock')
        pathlib.Path(path).write_text('')  # a plain file at the socket path, however new, is no running runner
        os.utime(path, (self.started + 5, self.started + 5))
        r, log = self.start()
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertNotIn('force-recreate cli-egress', log)

    def test_a_fresh_socket_and_grants_recreate_the_proxy_after_the_runner(self):
        self.grants()
        self.socket_at(self.started + 5)
        r, log = self.start()
        self.assertEqual(r.returncode, 0, r.stderr)
        lines = log.splitlines()
        up = next(i for i, l in enumerate(lines) if 'up -d --no-deps cli-runner' in l)
        rec = next(i for i, l in enumerate(lines) if 'up -d --no-deps --force-recreate cli-egress' in l)
        self.assertLess(up, rec)


if __name__ == '__main__':
    unittest.main()
