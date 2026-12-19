"""deploy/tools/candidate-boot.sh boots a web candidate the way the runbook says, with a stubbed docker.

#1416: a read-only candidate exits at startup unless UI_DATA_DIR points at a writable tmpfs. These
tests check the argv the script gives docker (the data dir must sit under a --tmpfs mount), the
readiness decision (the sha must match, and the container is removed either way), the bounded wait,
and that the throwaway tokens are never printed. No real docker, image or network is used.
"""
import os
import pathlib
import shlex
import stat
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'deploy/tools/candidate-boot.sh'
SHA = 'abcdef123456'

STUB = r'''#!/usr/bin/env bash
# Records every docker call; answers from files in $STUB_DIR.
echo "$*" >> "$STUB_DIR/calls"
case "$1" in
  run)
    if [[ "$*" == *" -i "* ]]; then
      cat > "$STUB_DIR/stdin"
    fi
    echo "stubcontainer"
    exit 0
    ;;
  image)
    if [ "${2:-}" = "inspect" ]; then
      printf '%s\n' "${STUB_IMAGE_USER-10001:10001}"
      exit "${STUB_IMAGE_INSPECT_RC:-0}"
    fi
    exit 1
    ;;
  volume) exit 0 ;;
  inspect)
    if [[ "$*" == *"-worktree-helper"* ]]; then
      case "$*" in
        *'Config.User'*) printf '%s\n' "${STUB_HELPER_USER-0:10001}" ;;
        *'Config.Env'*) printf '%b' "${STUB_HELPER_ENV-WORKTREE_HELPER_PEER_UID=10001\n}" ;;
        *'NetworkMode'*) printf '%s\n' "${STUB_HELPER_NET-none}" ;;
        *'ReadonlyRootfs'*) printf '%s\n' "${STUB_HELPER_RO-true}" ;;
        *'CapDrop'*) printf '%s\n' "${STUB_HELPER_CAP_DROP-ALL }" ;;
        *'CapAdd'*) printf '%s\n' "${STUB_HELPER_CAP_ADD-CHOWN DAC_OVERRIDE FOWNER }" ;;
        *'SecurityOpt'*) printf '%s\n' "${STUB_HELPER_SEC_OPT-no-new-privileges:true }" ;;
        *'PortBindings'*) printf '%s\n' "${STUB_HELPER_PORTS-}" ;;
        *'.Mounts'*) printf '%b' "${STUB_HELPER_MOUNTS-volume|/workspaces|true|/vol/ws\nvolume|/run/code-worktree-helper|true|/vol/sock\nbind|/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\n}" ;;
        *) echo "${STUB_HELPER_RUNNING:-true}" ;;
      esac
      exit 0
    fi
    if [[ "$*" == *"HostConfig.CapDrop"* ]]; then printf '%s\n' "${STUB_CAP_DROP-ALL }"
    elif [[ "$*" == *"HostConfig.CapAdd"* ]]; then printf '%s\n' "${STUB_CAP_ADD-CHOWN DAC_OVERRIDE FOWNER }"
    elif [[ "$*" == *"HostConfig.SecurityOpt"* ]]; then printf '%s\n' "${STUB_SEC_OPT-no-new-privileges:true }"
    elif [[ "$*" == *"Config.Cmd"* ]]; then printf '%s\n' "${STUB_CMD-bash /app/web-supervisor.sh --require-hardened --root b }"
    elif [[ "$*" == *"Config.User"* ]]; then printf '%s\n' "${STUB_CTR_USER-10001:10001}"
    else echo "${STUB_RUNNING:-true}"
    fi
    exit 0
    ;;
  exec)
    if [[ "$*" == *"cat /proc/1/status"* ]]; then
      printf '%b' "${STUB_PROC1-CapPrm:\t000000000000000b\nCapEff:\t000000000000000b\nCapBnd:\t000000000000000b\nCapAmb:\t0000000000000000\nNoNewPrivs:\t1\n}"
      exit 0
    fi
    if [[ "$*" == *" ps "* ]]; then
      if [ -f "$STUB_DIR/ps" ]; then
        cat "$STUB_DIR/ps"
      else
        printf '1 0 0 0 0 docker-init\n10 10001 10001 10001 10001 noevia-server\n11 10001 10001 10001 10001 node\n'
      fi
      exit "${STUB_PS_RC:-0}"
    fi
    cat "$STUB_DIR/ready" 2>/dev/null
    exit "${STUB_EXEC_RC:-0}"
    ;;
  logs) cat "$STUB_DIR/logs" 2>/dev/null; exit 0 ;;
  rm|network) exit 0 ;;
  *) exit 1 ;;
esac
'''


class CandidateBootTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = pathlib.Path(self.tmp.name)
        (self.dir / 'bin').mkdir()
        stub = self.dir / 'bin' / 'docker'
        stub.write_text(STUB)
        stub.chmod(stub.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        inst = self.dir / 'bin' / 'install'
        inst.write_text('#!/usr/bin/env bash\necho "$*" >> "$STUB_DIR/install"\nfor last; do :; done\nmkdir -p "$last"\n')
        inst.chmod(0o755)
        (self.dir / 'calls').write_text('')
        (self.dir / 'logs').write_text('')

    def tearDown(self):
        self.tmp.cleanup()

    def answer(self, body):
        (self.dir / 'ready').write_text(body)

    def run_script(self, *args, **env):
        full_env = dict(os.environ)
        full_env['PATH'] = f"{self.dir / 'bin'}{os.pathsep}{os.environ.get('PATH', '')}"
        full_env['STUB_DIR'] = str(self.dir)
        full_env.pop('CANDIDATE_FRONT', None)
        full_env.pop('CANDIDATE_WAIT_SECONDS', None)
        full_env.pop('CANDIDATE_EGRESS_IMAGE', None)
        full_env.pop('CANDIDATE_WORKTREE_HELPER_IMAGE', None)
        full_env['CANDIDATE_EGRESS'] = 'off'
        full_env.update(env)
        return subprocess.run(['bash', str(SCRIPT), *args], capture_output=True, text=True, env=full_env, timeout=60)

    def calls(self):
        return (self.dir / 'calls').read_text().splitlines()

    def run_argv(self):
        runs = [c for c in self.calls() if c.startswith('run -d ')]
        self.assertEqual(len(runs), 1, f'expected one docker run, got {runs}')
        return shlex.split(runs[0])

    def env_value(self, argv, key):
        pairs = [argv[i + 1] for i, a in enumerate(argv) if a == '-e' and i + 1 < len(argv)]
        found = [p.split('=', 1)[1] for p in pairs if p.startswith(key + '=')]
        self.assertEqual(len(found), 1, f'{key} passed {len(found)} times')
        return found[0]

    def test_refuses_without_an_explicit_egress_choice(self):
        result = self.run_script(SHA, CANDIDATE_EGRESS='')
        self.assertEqual(result.returncode, 2)
        self.assertIn('#2226', result.stderr)
        self.assertEqual(self.calls(), [])

    def test_off_says_the_egress_path_was_not_qualified(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        result = self.run_script(SHA)
        self.assertEqual(result.returncode, 0)
        self.assertIn('egress NOT qualified', result.stdout)

    def test_egress_image_boots_the_candidate_beside_a_native_listener(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        (self.dir / 'logs').write_text('[egress] {"event":"egress.control_ready","recovered":false}\n')
        result = self.run_script(SHA, CANDIDATE_EGRESS='', CANDIDATE_EGRESS_IMAGE='egress:test')
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.calls()
        self.assertTrue(any(c.startswith('network create --internal ') for c in calls))
        all_runs = [shlex.split(c) for c in calls if c.startswith('run ')]
        runs = [r for r in all_runs if len(r) > 1 and r[1] == '-d']
        setup_runs = [r for r in all_runs if '--rm' in r]
        self.assertEqual(len(runs), 2)
        native, web = runs
        self.assertIn('egress:test', native)
        self.assertEqual(native[native.index('--network-alias') + 1], 'egress-rs-code')
        self.assertNotIn('-p', native)
        self.assertEqual(self.env_value(web, 'CODE_EGRESS_PORT'), '8040')
        self.assertEqual(self.env_value(web, 'CODE_EGRESS_RUST_HOST'), 'egress-rs-code')
        self.assertEqual(self.env_value(web, 'CODE_EGRESS_KEY_GID'), '1006')
        self.assertNotEqual(web[web.index('--network') + 1], 'none')
        self.assertNotIn('--cap-add', web)
        self.assertEqual(web[web.index('--group-add') + 1], '1006')
        self.assertEqual(self.env_value(web, 'CODE_EGRESS_KEY_UID'), '10001')
        self.assertEqual(self.env_value(native, 'CODE_EGRESS_CONTROL_KEY_UID'), '10001')
        if os.geteuid() == 0:
            self.assertIn('-m 0750 -o 10001 -g 1006', (self.dir / 'install').read_text())
        else:
            self.assertEqual(len(setup_runs), 1, f'expected one throwaway install container, got {setup_runs}')
            inst_cmd = ' '.join(setup_runs[0])
            self.assertIn('--user 0:0', inst_cmd)
            self.assertIn('--entrypoint install', inst_cmd)
            self.assertIn('-d -m 0750 -o 10001 -g 1006 /d/key', inst_cmd)
            self.assertFalse((self.dir / 'install').exists(), 'non-root must not call host install')
        mount = next(a for a in native if a.endswith(':ro'))
        self.assertFalse(pathlib.Path(mount.split(':')[0]).parent.exists(), 'the key directory is removed afterwards')
        self.assertTrue(any(c.startswith('network rm ') for c in calls))
        self.assertEqual(len([c for c in calls if c.startswith('rm -f')]), 2)

    def test_egress_image_requires_an_authenticated_ready_in_the_log(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        result = self.run_script(SHA, CANDIDATE_EGRESS='', CANDIDATE_EGRESS_IMAGE='egress:test', CANDIDATE_WAIT_SECONDS='0')
        self.assertEqual(result.returncode, 1)
        self.assertIn('no authenticated egress Ready', result.stderr)
        self.assertTrue(any(c.startswith('rm -f ') for c in self.calls()), 'candidate not removed')
        (self.dir / 'logs').write_text('[egress] {"event":"egress.control_ready","recovered":false}\n')
        result = self.run_script(SHA, CANDIDATE_EGRESS='', CANDIDATE_EGRESS_IMAGE='egress:test', CANDIDATE_WAIT_SECONDS='0')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('qualified beside egress:test', result.stdout)

    def test_refuses_a_non_sha_without_touching_docker(self):
        result = self.run_script('not-a-sha')
        self.assertEqual(result.returncode, 2)
        self.assertEqual(self.calls(), [])

    def test_refuses_a_bad_front_and_a_bad_wait_without_touching_docker(self):
        self.assertEqual(self.run_script(SHA, CANDIDATE_FRONT='python').returncode, 2)
        # #1071: the node front is gone; the web supervisor would refuse it, so this does too.
        node = self.run_script(SHA, CANDIDATE_FRONT='node')
        self.assertEqual(node.returncode, 2)
        self.assertIn('#1071', node.stderr)
        self.assertEqual(self.run_script(SHA, CANDIDATE_WAIT_SECONDS='soon').returncode, 2)
        self.assertEqual(self.calls(), [])

    def test_data_dir_is_writable_tmpfs_on_a_read_only_root(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        self.run_script(SHA)
        argv = self.run_argv()
        self.assertIn('--read-only', argv)
        self.assertIn('--network', argv)
        self.assertEqual(argv[argv.index('--network') + 1], 'none')
        data_dir = self.env_value(argv, 'UI_DATA_DIR')
        tmpfs_mounts = [argv[i + 1] for i, a in enumerate(argv) if a == '--tmpfs']
        covering = [m for m in tmpfs_mounts if data_dir == m.split(':', 1)[0] or data_dir.startswith(m.split(':', 1)[0] + '/')]
        self.assertTrue(covering, f'UI_DATA_DIR={data_dir} is not under any --tmpfs mount: {tmpfs_mounts}')
        self.assertNotIn('/app/server/ui-data', data_dir, 'the image default sits on the read-only root')

    def test_drops_capabilities_and_disables_the_network_for_the_candidate(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        self.run_script(SHA)
        argv = self.run_argv()
        self.assertEqual(argv[argv.index('--cap-drop') + 1], 'ALL')
        self.assertIn('no-new-privileges', argv)
        # The only bootable configuration since #1071: the Rust front with projects; sign-in is the
        # front's with no switch, so the retired NOEVIA_RUST_AUTH is not passed.
        self.assertEqual(self.env_value(argv, 'NOEVIA_FRONT'), 'rust')
        self.assertFalse(any(a.startswith('NOEVIA_RUST_AUTH') for a in argv), 'the retired sign-in switch is not passed (#1071)')
        self.assertFalse(any(a.startswith('NOEVIA_RUST_PROJECTS') for a in argv), 'the retired projects switch is not passed (#1071)')

    def test_ready_at_the_sha_exits_zero_and_removes_the_container(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        result = self.run_script(SHA)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f'ready at {SHA}', result.stdout)
        self.assertTrue(any(c.startswith('rm -f ') for c in self.calls()), 'candidate not removed')

    def test_ready_at_another_sha_fails_and_still_removes_the_container(self):
        self.answer('{"ready":true,"version":"0000000"}')
        result = self.run_script(SHA, CANDIDATE_WAIT_SECONDS='0')
        self.assertEqual(result.returncode, 1)
        self.assertIn('not ready', result.stderr)
        self.assertTrue(any(c.startswith('rm -f ') for c in self.calls()), 'candidate not removed')

    def test_a_container_that_stopped_fails_without_waiting(self):
        self.answer('')
        result = self.run_script(SHA, STUB_RUNNING='false', CANDIDATE_WAIT_SECONDS='120')
        self.assertEqual(result.returncode, 1)
        self.assertFalse(any(c.startswith('exec ') for c in self.calls()), 'probed a stopped container')

    def test_a_wait_with_a_leading_zero_is_decimal_and_a_huge_one_is_refused(self):
        # #2926: bash reads 08 as octal inside $(( )) and stopped with "value too great for base" after the
        # containers were started; 010 waited 8 seconds. The value is read as base 10, and one that cannot be
        # a sane wait (more than six digits, which would overflow the arithmetic) is refused before docker.
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        for wait in ('08', '010', '0120'):
            result = self.run_script(SHA, CANDIDATE_WAIT_SECONDS=wait)
            self.assertEqual(result.returncode, 0, f'{wait}: {result.stderr}')
            self.assertNotIn('too great', result.stderr)
        self.calls_before = len(self.calls())
        huge = self.run_script(SHA, CANDIDATE_WAIT_SECONDS='9' * 20)
        self.assertEqual(huge.returncode, 2)
        self.assertIn('whole number of seconds', huge.stderr)
        self.assertEqual(len(self.calls()), self.calls_before, 'docker was reached for a refused wait')

    def test_wait_is_bounded(self):
        self.answer('')
        result = self.run_script(SHA, CANDIDATE_WAIT_SECONDS='0')
        self.assertEqual(result.returncode, 1)
        self.assertIn('within 0s', result.stderr)

    def test_throwaway_tokens_are_never_printed(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        result = self.run_script(SHA)
        argv = self.run_argv()
        for key in ('DIARY_AUTH_TOKEN', 'UI_AUTH_TOKEN'):
            value = self.env_value(argv, key)
            self.assertGreaterEqual(len(value), 32)
            self.assertNotIn(value, result.stdout + result.stderr)


    def test_refuses_empty_or_root_config_user(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        for bad_user in ('', '0', '0:0', 'root', 'Root', '+0', ':10001', '10001:0', '10001:root', '100 01:10001', '10001:10001:extra'):
            res_img = self.run_script(SHA, STUB_IMAGE_USER=bad_user)
            self.assertEqual(res_img.returncode, 1, f'image user {bad_user!r} should fail')
            self.assertIn('web_nonroot_fail=', res_img.stderr)
            res_ctr = self.run_script(SHA, STUB_CTR_USER=bad_user)
            self.assertEqual(res_ctr.returncode, 1, f'container user {bad_user!r} should fail')
            self.assertIn('web_nonroot_fail=', res_ctr.stderr)

    def test_refuses_root_process_other_than_docker_init(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        # Root node process rejected
        (self.dir / 'ps').write_text('1 0 0 0 0 docker-init\n10 0 0 0 0 node\n11 10001 10001 10001 10001 noevia-server\n')
        res = self.run_script(SHA)
        self.assertEqual(res.returncode, 1)
        self.assertIn('disallowed_process', res.stderr)
        # Spoofed docker-init at PID != 1 rejected (M1)
        (self.dir / 'ps').write_text('42 0 0 0 0 docker-init\n11 10001 10001 10001 10001 noevia-server\n')
        res_spoof = self.run_script(SHA)
        self.assertEqual(res_spoof.returncode, 1)
        self.assertIn('disallowed_process', res_spoof.stderr)
        # GID 0 process rejected (M1)
        (self.dir / 'ps').write_text('1 0 0 0 0 docker-init\n11 10001 10001 10001 0 noevia-server\n')
        res_gid0 = self.run_script(SHA)
        self.assertEqual(res_gid0.returncode, 1)
        # Only docker-init at pid 1 + expected 10001:10001 procs passes
        (self.dir / 'ps').write_text('1 0 0 0 0 docker-init\n10 10001 10001 10001 10001 noevia-server\n11 10001 10001 10001 10001 node\n')
        res_ok = self.run_script(SHA)
        self.assertEqual(res_ok.returncode, 0, res_ok.stderr)

    def test_reduced_root_code_mode_candidate_boot_and_egress(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        (self.dir / 'logs').write_text('[egress] {"event":"egress.control_ready","recovered":false}\n')
        res = self.run_script(
            SHA,
            CANDIDATE_EGRESS='',
            CANDIDATE_EGRESS_IMAGE='egress:test',
            CANDIDATE_HARDENING_MODE='reduced-root',
            STUB_CTR_USER='0:0',
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn('mode=reduced-root', res.stdout)
        runs = [shlex.split(c) for c in self.calls() if c.startswith('run -d ')]
        self.assertEqual(len(runs), 2)
        native, web = runs
        self.assertEqual(self.env_value(native, 'CODE_EGRESS_CONTROL_KEY_UID'), '0')
        self.assertEqual(self.env_value(web, 'CODE_EGRESS_KEY_UID'), '0')
        self.assertEqual(self.env_value(web, 'NOEVIA_FEATURE_CODE_HARNESS'), 'true')
        self.assertEqual(self.env_value(web, 'CODE_EXECUTOR'), 'rust')
        self.assertIn('--require-hardened', web)
        self.assertIn('CHOWN', web)
        self.assertIn('DAC_OVERRIDE', web)
        self.assertIn('FOWNER', web)
        self.assertIn('/srv/noevia-home:size=64m,uid=0,gid=0,mode=0700', web)

    def test_invalid_hardening_mode_fails_closed(self):
        res = self.run_script(SHA, CANDIDATE_HARDENING_MODE='bogus-mode')
        self.assertEqual(res.returncode, 2)
        self.assertIn('CANDIDATE_HARDENING_MODE must be unprivileged or reduced-root', res.stderr)

    def test_reduced_root_fails_when_proc1_caps_exceed_0x0b(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        res = self.run_script(
            SHA,
            CANDIDATE_HARDENING_MODE='reduced-root',
            STUB_CTR_USER='0:0',
            STUB_PROC1=r'CapPrm:\t000000000000000b\nCapEff:\t000000000000008b\nCapBnd:\t000000000000000b\nCapAmb:\t0000000000000000\nNoNewPrivs:\t1\n',
        )
        self.assertEqual(res.returncode, 1)
        self.assertIn('reduced_root_proc1_status_mismatch', res.stderr)

    def test_egress_image_root_uses_host_install_and_nonroot_uses_container(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        (self.dir / 'logs').write_text('[egress] {"event":"egress.control_ready","recovered":false}\n')
        fake_id = self.dir / 'bin' / 'id'
        fake_id.write_text('#!/usr/bin/env bash\necho "${STUB_ID_UID:-0}"\n')
        fake_id.chmod(0o755)
        res_root = self.run_script(SHA, CANDIDATE_EGRESS='', CANDIDATE_EGRESS_IMAGE='egress:test', STUB_ID_UID='0')
        self.assertEqual(res_root.returncode, 0, res_root.stderr)
        self.assertIn('-m 0750 -o 10001 -g 1006', (self.dir / 'install').read_text())
        self.assertFalse(any('--entrypoint install' in c for c in self.calls()))
        (self.dir / 'calls').write_text('')
        (self.dir / 'install').unlink()
        res_nonroot = self.run_script(SHA, CANDIDATE_EGRESS='', CANDIDATE_EGRESS_IMAGE='egress:test', STUB_ID_UID='1000')
        self.assertEqual(res_nonroot.returncode, 0, res_nonroot.stderr)
        self.assertFalse((self.dir / 'install').exists())
        self.assertTrue(any('--entrypoint install' in c and '-d -m 0750 -o 10001 -g 1006 /d/key' in c for c in self.calls()))

    def test_worktree_helper_image_boots_sealed_sidecar_and_cleans_up(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        res = self.run_script(SHA, CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test')
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn('helper qualified beside helper:test', res.stdout)
        calls = self.calls()
        self.assertEqual(len([c for c in calls if c.startswith('volume create ')]), 2)
        self.assertTrue(any(c.startswith('volume rm ') for c in calls))
        detached = [shlex.split(c) for c in calls if c.startswith('run -d ')]
        self.assertEqual(len(detached), 2)
        helper, web = detached
        self.assertIn('helper:test', helper)
        self.assertEqual(helper[helper.index('--user') + 1], '0:10001')
        self.assertEqual(helper[helper.index('--network') + 1], 'none')
        self.assertIn('--read-only', helper)
        self.assertIn('CHOWN', helper)
        self.assertIn('DAC_OVERRIDE', helper)
        self.assertIn('FOWNER', helper)
        self.assertEqual(self.env_value(helper, 'WORKTREE_HELPER_PEER_UID'), '10001')
        self.assertEqual(self.env_value(web, 'NOEVIA_CODE_WORKTREE_HELPER_SOCKET'), '/run/code-worktree-helper/helper.sock')
        self.assertEqual(self.env_value(web, 'NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE'), '/run/code-worktree-helper-secrets/token')
        self.assertTrue(any(a.endswith(':/run/code-worktree-helper:ro') for a in web))
        self.assertTrue(any(a.endswith(':/run/code-worktree-helper-secrets/token:ro') for a in web))
        if (self.dir / 'stdin').exists():
            tok = (self.dir / 'stdin').read_text().strip()
            self.assertGreaterEqual(len(tok), 32)
            self.assertNotIn(tok, res.stdout + res.stderr)
            self.assertNotIn(tok, '\n'.join(calls))
        tok_mount = next(a for a in helper if a.endswith(':/run/code-worktree-helper-secrets/token:ro'))
        self.assertFalse(pathlib.Path(tok_mount.split(':')[0]).parent.exists(), 'helper temp dir removed afterwards')
        self.assertEqual(len([c for c in calls if c.startswith('rm -f ')]), 2)

    def test_worktree_helper_image_rejects_reduced_root_before_docker(self):
        res = self.run_script(SHA, CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test', CANDIDATE_HARDENING_MODE='reduced-root')
        self.assertEqual(res.returncode, 2)
        self.assertIn('CANDIDATE_WORKTREE_HELPER_IMAGE requires CANDIDATE_HARDENING_MODE=unprivileged', res.stderr)
        self.assertEqual(self.calls(), [])

    def test_worktree_helper_image_fails_when_helper_stopped(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        res = self.run_script(SHA, CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test', STUB_HELPER_RUNNING='false')
        self.assertEqual(res.returncode, 1)
        self.assertIn('not running', res.stderr)
        self.assertTrue(any(c.startswith('volume rm ') for c in self.calls()))
        self.assertEqual(len([c for c in self.calls() if c.startswith('rm -f ')]), 2)

if __name__ == '__main__':
    unittest.main()
