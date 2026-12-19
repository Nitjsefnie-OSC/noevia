"""deploy/tools/candidate-boot.sh boots a web candidate the way the runbook says, with a stubbed docker.

#1416: a read-only candidate exits at startup unless UI_DATA_DIR points at a writable tmpfs. These
tests check the argv the script gives docker (the data dir must sit under a --tmpfs mount), the
readiness decision (the sha must match, and the container is removed either way), the bounded wait,
and that the throwaway tokens are never printed. No real docker, image or network is used.
"""
import os
import pathlib
import shlex
import shutil
import signal
import stat
import subprocess
import tempfile
import time
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'deploy/tools/candidate-boot.sh'
SHA = 'abcdef123456'
REAL_RM = shutil.which('rm') or '/bin/rm'

STUB = r'''#!/usr/bin/env bash
# Records every docker call; answers from files in $STUB_DIR.
echo "$*" >> "$STUB_DIR/calls"
case "$1" in
  create)
    cname=""
    prev=""
    for arg in "$@"; do
      if [ "$prev" = "--name" ]; then
        cname="$arg"
        break
      fi
      prev="$arg"
    done
    if [ "${STUB_FAIL_WEB_RUN:-0}" = "1" ] && [ -n "$cname" ] \
      && [[ "$cname" != *-egress ]] && [[ "$cname" != *-worktree-helper ]] && [[ "$cname" != *-cli-runner ]] && [[ "$cname" != *-tick-executor ]]; then
      echo "simulated web run failure" >&2
      exit 1
    fi
    if [ -n "$cname" ]; then
      cid="cid-${cname}"
      if [ -n "${STUB_STATE_DIR:-}" ]; then
        mkdir -p "$STUB_STATE_DIR/ctr"
        : > "$STUB_STATE_DIR/ctr/$cid"
      fi
      echo "$cid"
    else
      echo "stubcontainer"
    fi
    exit 0 ;;
  start)
    if [ "${STUB_FAIL_WEB_START:-0}" = "1" ] && [ -n "${2:-}" ] \
      && [[ "$2" != *-egress ]] && [[ "$2" != *-worktree-helper ]] && [[ "$2" != *-cli-runner ]] && [[ "$2" != *-tick-executor ]]; then
      echo "simulated web start failure" >&2
      exit 1
    fi
    exit 0 ;;
  run)
    if [[ "$*" == *" -i "* ]]; then
      cat > "$STUB_DIR/stdin"
    fi
    if [[ "$*" == *"--entrypoint rm"* ]]; then
      if [ "${STUB_DOCKER_RM_FAIL:-0}" = "1" ]; then
        exit 1
      fi
      if [ "${STUB_DOCKER_RM_ACTUALLY_DELETE:-0}" = "1" ]; then
        src=""
        targets=()
        prev=""
        for arg in "$@"; do
          if [ "$prev" = "--mount" ]; then
            IFS=, read -ra kvs <<<"$arg"
            for kv in "${kvs[@]}"; do
              case "$kv" in source=*) src="${kv#source=}" ;; esac
            done
          fi
          case "$arg" in
            /d/*) targets+=("${arg#/d/}") ;;
          esac
          prev="$arg"
        done
        if [ -n "$src" ] && [ "${#targets[@]}" -gt 0 ]; then
          for target in "${targets[@]}"; do
            "${STUB_REAL_RM:-/bin/rm}" -rf -- "$src/$target"
          done
        fi
      fi
      echo "stubrm"
      exit 0
    fi
    if [[ "$*" == *"/run/noevia-cli/runner.sock"* ]] && { [[ "$*" == *"--entrypoint node"* ]] || [[ "$*" == *"--entrypoint python3"* ]]; }; then
      exit "${STUB_CLI_SOCK_PROBE_RC:-0}"
    fi
    if [[ "$*" == *"/run/tick-executor/tick.sock"* ]] && [[ "$*" == *"--entrypoint python3"* ]]; then
      exit "${STUB_TICK_SOCK_PROBE_RC:-0}"
    fi
    if [ "${STUB_CAPTURE_SECRETS:-0}" = "1" ] && [[ "$*" == *"prep-web-nonroot-apply.py apply"* ]]; then
      prev=""
      allow_root=""
      for arg in "$@"; do
        if [ "$prev" = "--allow-root" ]; then allow_root="$arg"; fi
        prev="$arg"
      done
      if [ -n "$allow_root" ] && [ -d "$allow_root" ]; then
        python3 - "$allow_root" "$STUB_DIR/captured_secrets" <<'PYCAP'
import json, pathlib, sys
root = pathlib.Path(sys.argv[1])
out = []
for rel in ("config/offsite-backup.key", "config/hermes-dashboard.token", "secrets/tick-executor.token", "secrets/code-worktree-helper.token"):
    fp = root / rel
    if fp.is_file():
        val = fp.read_text().strip()
        if val:
            out.append(val)
n8n = root / "config/n8n-owner-login.json"
if n8n.is_file():
    data = json.loads(n8n.read_text())
    if data.get("password"):
        out.append(data["password"])
with open(sys.argv[2], "a", encoding="utf-8") as fh:
    for v in out:
        fh.write(v + chr(10))
PYCAP
      fi
    fi
    cname=""
    prev=""
    for arg in "$@"; do
      if [ "$prev" = "--name" ]; then
        cname="$arg"
        break
      fi
      prev="$arg"
    done
    if [ "${STUB_FAIL_WEB_RUN:-0}" = "1" ] && [ -n "$cname" ] \
      && [[ "$cname" != *-egress ]] && [[ "$cname" != *-worktree-helper ]] && [[ "$cname" != *-cli-runner ]] && [[ "$cname" != *-tick-executor ]]; then
      echo "simulated web run failure" >&2
      exit 1
    fi
    if [ -n "$cname" ]; then
      cid="cid-${cname}"
      if [ -n "${STUB_STATE_DIR:-}" ]; then
        mkdir -p "$STUB_STATE_DIR/ctr"
        : > "$STUB_STATE_DIR/ctr/$cid"
      fi
      echo "$cid"
    else
      echo "stubcontainer"
    fi
    exit 0
    ;;
  image)
    if [ "${2:-}" = "inspect" ]; then
      printf '%s\n' "${STUB_IMAGE_USER-10001:10001}"
      exit "${STUB_IMAGE_INSPECT_RC:-0}"
    fi
    exit 1
    ;;
  volume)
    case "${2:-}" in
      create)
        vname="${3:-}"
        if [ -n "${STUB_STATE_DIR:-}" ] && [ -n "$vname" ]; then
          mkdir -p "$STUB_STATE_DIR/vol"
          : > "$STUB_STATE_DIR/vol/$vname"
        fi
        printf '%s\n' "$vname"
        exit 0
        ;;
      rm)
        shift 2
        if [ -n "${STUB_STATE_DIR:-}" ]; then
          for v in "$@"; do
            "${STUB_REAL_RM:-/bin/rm}" -f -- "$STUB_STATE_DIR/vol/$v"
          done
        fi
        exit 0
        ;;
      *) exit 0 ;;
    esac
    ;;
  network)
    case "${2:-}" in
      create)
        for last; do :; done
        nid="net-${last}"
        if [ -n "${STUB_STATE_DIR:-}" ]; then
          mkdir -p "$STUB_STATE_DIR/net"
          : > "$STUB_STATE_DIR/net/$nid"
        fi
        printf '%s\n' "$nid"
        exit 0
        ;;
      rm)
        shift 2
        if [ -n "${STUB_STATE_DIR:-}" ]; then
          for n in "$@"; do
            "${STUB_REAL_RM:-/bin/rm}" -f -- "$STUB_STATE_DIR/net/$n"
          done
        fi
        exit 0
        ;;
      *) exit 0 ;;
    esac
    ;;
  compose)
    if [[ "$*" == *"--profiles"* ]]; then
      exit 0
    fi
    if [[ "$*" == *"--format json"* ]]; then
      cf=""
      prev=""
      for arg in "$@"; do
        if [ "$prev" = "-f" ]; then cf="$arg"; fi
        prev="$arg"
      done
      python3 - "$cf" <<'PYCFG'
import json, re, sys
vols = []
for line in open(sys.argv[1]):
    m = re.match(r"^\s*-\s+(/[^:\s]+):(/[^:\s]+)(?::(ro|rw))?\s*$", line)
    if m:
        vols.append({"type": "bind", "source": m.group(1), "target": m.group(2), "read_only": m.group(3) == "ro"})
print(json.dumps({
    "services": {
        "web-init": {"image": "busybox"},
        "web": {
            "image": "cowork-web:test",
            "tmpfs": ["/srv/noevia-home:size=64m,uid=10001,gid=10001,mode=0700"],
            "volumes": vols,
        },
    }
}))
PYCFG
      exit 0
    fi
    exit 1
    ;;
  inspect)
    if [[ "$*" == *"-cli-runner"* ]]; then
      case "$*" in
        *'RestartCount'*) echo "${STUB_CLI_RESTART:-0}" ;;
        *) echo "${STUB_CLI_RUNNING:-true}" ;;
      esac
      exit 0
    fi
    if [[ "$*" == *"-tick-executor"* ]]; then
      case "$*" in
        *'RestartCount'*) echo "${STUB_TICK_RESTART:-0}" ;;
        *) echo "${STUB_TICK_RUNNING:-true}" ;;
      esac
      exit 0
    fi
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
    if [[ "$*" == *"/run/noevia-cli/cap.key"* ]]; then
      exit "${STUB_CLI_ACCESS_RC:-0}"
    fi
    if [[ "$*" == *"/run/tick-executor-secrets/token"* ]]; then
      exit "${STUB_TICK_ACCESS_RC:-0}"
    fi
    cat "$STUB_DIR/ready" 2>/dev/null
    exit "${STUB_EXEC_RC:-0}"
    ;;
  logs)
    if [[ "$*" == *"-cli-runner"* ]] && [ -f "$STUB_DIR/cli_logs" ]; then
      cat "$STUB_DIR/cli_logs"
    elif [[ "$*" == *"-tick-executor"* ]] && [ -f "$STUB_DIR/tick_logs" ]; then
      cat "$STUB_DIR/tick_logs"
    else
      cat "$STUB_DIR/logs" 2>/dev/null
    fi
    exit 0
    ;;
  rm)
    shift
    if [ -n "${STUB_STATE_DIR:-}" ]; then
      for arg in "$@"; do
        case "$arg" in
          -*) ;;
          *) "${STUB_REAL_RM:-/bin/rm}" -f -- "$STUB_STATE_DIR/ctr/$arg" ;;
        esac
      done
    fi
    exit 0
    ;;
  *) exit 1 ;;
esac
'''


def mount_specs(argv):
    return [argv[i + 1] for i, a in enumerate(argv) if a == '--mount' and i + 1 < len(argv)]


def parse_mount_spec(spec):
    out = {}
    for part in spec.split(','):
        if '=' in part:
            k, v = part.split('=', 1)
            out[k] = v
        else:
            out[part] = True
    return out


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

    def make_env(self, stub_dir=None, bin_dir=None, **env):
        sdir = pathlib.Path(stub_dir) if stub_dir else self.dir
        bdir = pathlib.Path(bin_dir) if bin_dir else (self.dir / 'bin')
        full_env = dict(os.environ)
        full_env['PATH'] = f"{bdir}{os.pathsep}{os.environ.get('PATH', '')}"
        full_env['STUB_DIR'] = str(sdir)
        full_env['STUB_REAL_RM'] = REAL_RM
        full_env.pop('CANDIDATE_FRONT', None)
        full_env.pop('CANDIDATE_WAIT_SECONDS', None)
        full_env.pop('CANDIDATE_EGRESS_IMAGE', None)
        full_env.pop('CANDIDATE_WORKTREE_HELPER_IMAGE', None)
        full_env.pop('CANDIDATE_HARDENING_MODE', None)
        full_env['CANDIDATE_EGRESS'] = 'off'
        full_env.update(env)
        return full_env

    def run_script(self, *args, **env):
        full_env = self.make_env(**env)
        return subprocess.run(['bash', str(SCRIPT), *args], capture_output=True, text=True, env=full_env, timeout=60)

    def calls(self, stub_dir=None):
        sdir = pathlib.Path(stub_dir) if stub_dir else self.dir
        return (sdir / 'calls').read_text().splitlines()

    def run_argv(self):
        runs = [c for c in self.calls() if c.startswith('create ')]
        self.assertEqual(len(runs), 1, f'expected one docker run, got {runs}')
        return shlex.split(runs[0])

    def env_value(self, argv, key):
        pairs = [argv[i + 1] for i, a in enumerate(argv) if a == '-e' and i + 1 < len(argv)]
        found = [p.split('=', 1)[1] for p in pairs if p.startswith(key + '=')]
        self.assertEqual(len(found), 1, f'{key} passed {len(found)} times')
        return found[0]

    def assert_throwaway_hardened(self, argv):
        self.assertIn('--rm', argv)
        self.assertIn('--pull=never', argv)
        self.assertIn('--read-only', argv)
        self.assertEqual(argv[argv.index('--network') + 1], 'none')
        self.assertEqual(argv[argv.index('--user') + 1], '0:0')
        self.assertEqual(argv[argv.index('--cap-drop') + 1], 'ALL')
        cap_adds = {argv[i + 1] for i, a in enumerate(argv) if a == '--cap-add' and i + 1 < len(argv)}
        self.assertEqual(cap_adds, {'CHOWN', 'FOWNER', 'DAC_OVERRIDE'})
        self.assertIn('--security-opt', argv)
        self.assertIn('no-new-privileges:true', argv)
        self.assertEqual(argv[argv.index('--pids-limit') + 1], '64')
        self.assertEqual(argv[argv.index('--memory') + 1], '64m')

    def install_fake_id(self):
        fake_id = self.dir / 'bin' / 'id'
        fake_id.write_text('#!/usr/bin/env bash\necho "${STUB_ID_UID:-1000}"\n')
        fake_id.chmod(0o755)

    def install_fake_chown(self):
        fake_chown = self.dir / 'bin' / 'chown'
        fake_chown.write_text('#!/usr/bin/env bash\necho "$*" >> "$STUB_DIR/chown"\n')
        fake_chown.chmod(0o755)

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
        runs = [shlex.split(c) for c in calls if c.startswith('create ')]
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
            self.assert_throwaway_hardened(setup_runs[0])
            inst_cmd = ' '.join(setup_runs[0])
            self.assertIn('--entrypoint install', inst_cmd)
            self.assertIn('-d -m 0750 -o 10001 -g 1006 /d/key', inst_cmd)
            self.assertFalse((self.dir / 'install').exists(), 'non-root must not call host install')
        mount = next(a for a in native if a.endswith(':ro'))
        key_dir = pathlib.Path(mount.split(':')[0]).parent
        self.assertFalse(key_dir.exists(), 'the key directory is removed afterwards')
        self.assertFalse(key_dir.parent.exists(), 'the candidate temp dir is removed afterwards')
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
        runs = [shlex.split(c) for c in self.calls() if c.startswith('create ')]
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
        self.install_fake_id()
        res_root = self.run_script(SHA, CANDIDATE_EGRESS='', CANDIDATE_EGRESS_IMAGE='egress:test', STUB_ID_UID='0')
        self.assertEqual(res_root.returncode, 0, res_root.stderr)
        self.assertIn('-m 0750 -o 10001 -g 1006', (self.dir / 'install').read_text())
        self.assertFalse(any('--entrypoint install' in c for c in self.calls()))
        (self.dir / 'calls').write_text('')
        (self.dir / 'install').unlink()
        res_nonroot = self.run_script(SHA, CANDIDATE_EGRESS='', CANDIDATE_EGRESS_IMAGE='egress:test', STUB_ID_UID='1000')
        self.assertEqual(res_nonroot.returncode, 0, res_nonroot.stderr)
        self.assertFalse((self.dir / 'install').exists())
        inst_runs = [shlex.split(c) for c in self.calls() if '--entrypoint install' in c]
        self.assertEqual(len(inst_runs), 1)
        self.assert_throwaway_hardened(inst_runs[0])
        self.assertIn('-d -m 0750 -o 10001 -g 1006 /d/key', ' '.join(inst_runs[0]))

    def test_worktree_helper_image_boots_sealed_sidecar_and_cleans_up_root_and_nonroot(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        self.install_fake_id()
        self.install_fake_chown()

        # Non-root path: throwaway hardened container receives token over stdin, never leaks.
        res = self.run_script(SHA, CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test', STUB_ID_UID='1000')
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn('helper qualified beside helper:test', res.stdout)
        calls = self.calls()
        self.assertFalse((self.dir / 'chown').exists(), 'non-root must not call host chown')

        created_vols = [c.split()[2] for c in calls if c.startswith('volume create ')]
        self.assertEqual(len(created_vols), 2)
        for vol in created_vols:
            self.assertRegex(vol, rf'^cowork-candidate-{SHA}-\d+-[0-9a-f]{{12}}-helper-(ws|sock)$')
        vol_rm_calls = [shlex.split(c)[2:] for c in calls if c.startswith('volume rm ')]
        removed_vols = [v for batch in vol_rm_calls for v in batch]
        self.assertEqual(set(removed_vols), set(created_vols))
        self.assertEqual(len(removed_vols), 2)

        detached = [shlex.split(c) for c in calls if c.startswith('create ')]
        self.assertEqual(len(detached), 2)
        helper, web = detached
        self.assertIn('--pull=never', helper)
        self.assertIn('--pull=never', web)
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

        helper_tok_mounts = [
            parse_mount_spec(m) for m in mount_specs(helper)
            if parse_mount_spec(m).get('target') == '/run/code-worktree-helper-secrets/token'
        ]
        web_tok_mounts = [
            parse_mount_spec(m) for m in mount_specs(web)
            if parse_mount_spec(m).get('target') == '/run/code-worktree-helper-secrets/token'
        ]
        self.assertEqual(len(helper_tok_mounts), 1)
        self.assertEqual(len(web_tok_mounts), 1)
        for m in (helper_tok_mounts[0], web_tok_mounts[0]):
            self.assertEqual(m.get('type'), 'bind')
            self.assertTrue(m.get('readonly'))
            self.assertTrue(m['source'].endswith('/helper/token'))
        helper_dir = pathlib.Path(helper_tok_mounts[0]['source']).parent
        self.assertFalse(helper_dir.exists(), 'helper temp dir removed afterwards')
        self.assertFalse(helper_dir.parent.exists(), 'candidate temp dir removed afterwards')

        # Unconditional check that token went over stdin to hardened sh container and never leaked.
        self.assertTrue((self.dir / 'stdin').exists(), 'non-root helper token must be passed over stdin')
        tok = (self.dir / 'stdin').read_text().strip()
        self.assertGreaterEqual(len(tok), 32)
        self.assertRegex(tok, r'^[0-9a-f]{48}$')
        self.assertNotIn(tok, res.stdout + res.stderr)
        self.assertNotIn(tok, '\n'.join(calls))
        sh_runs = [shlex.split(c) for c in calls if '--entrypoint sh' in c]
        self.assertEqual(len(sh_runs), 1)
        self.assert_throwaway_hardened(sh_runs[0])
        self.assertIn('-i', sh_runs[0])
        self.assertIn('-c set -C && umask 0337 && cat > /d/token && chown 0:10001 /d/token && chmod 0440 /d/token', ' '.join(sh_runs[0]))

        rm_calls = [c.split()[2] for c in calls if c.startswith('rm -f ')]
        expected_cids = {f"cid-{argv[argv.index('--name') + 1]}" for argv in detached}
        self.assertEqual(set(rm_calls), expected_cids)

        # Root path: host writes token directly without throwaway sh container and chowns 0:10001.
        (self.dir / 'calls').write_text('')
        (self.dir / 'stdin').unlink()
        res_root = self.run_script(SHA, CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test', STUB_ID_UID='0')
        self.assertEqual(res_root.returncode, 0, res_root.stderr)
        root_calls = self.calls()
        self.assertFalse((self.dir / 'stdin').exists(), 'root path must not use throwaway stdin container')
        self.assertFalse(any('--entrypoint sh' in c for c in root_calls))
        chown_log = (self.dir / 'chown').read_text()
        self.assertIn('0:10001 ', chown_log)
        self.assertIn('/helper/token', chown_log)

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
        calls = self.calls()
        created_vols = [c.split()[2] for c in calls if c.startswith('volume create ')]
        removed_vols = [v for c in calls if c.startswith('volume rm ') for v in shlex.split(c)[2:]]
        self.assertEqual(len(created_vols), 2)
        self.assertEqual(set(removed_vols), set(created_vols))
        self.assertEqual(len([c for c in calls if c.startswith('rm -f ')]), 2)

    def test_worktree_helper_fails_when_helper_checker_fails_and_cleans_up_exact_resources(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        res = self.run_script(
            SHA,
            CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
            STUB_HELPER_RUNNING='true',
            STUB_HELPER_USER='0:0',
        )
        self.assertEqual(res.returncode, 1)
        self.assertIn('helper_check_fail=user_mismatch', res.stderr)
        calls = self.calls()
        detached = [shlex.split(c) for c in calls if c.startswith('create ')]
        self.assertEqual(len(detached), 2)
        helper_mounts = [
            parse_mount_spec(m) for m in mount_specs(detached[0])
            if parse_mount_spec(m).get('target') == '/run/code-worktree-helper-secrets/token'
        ]
        helper_dir = pathlib.Path(helper_mounts[0]['source']).parent
        self.assertFalse(helper_dir.exists(), 'helper dir cleaned up on checker failure')
        self.assertFalse(helper_dir.parent.exists(), 'candidate temp dir cleaned up on checker failure')
        created_vols = [c.split()[2] for c in calls if c.startswith('volume create ')]
        removed_vols = [v for c in calls if c.startswith('volume rm ') for v in shlex.split(c)[2:]]
        self.assertEqual(len(created_vols), 2)
        self.assertEqual(set(removed_vols), set(created_vols))
        rm_cids = [c.split()[2] for c in calls if c.startswith('rm -f ')]
        expected_cids = {f"cid-{argv[argv.index('--name') + 1]}" for argv in detached}
        self.assertEqual(set(rm_cids), expected_cids)

    def test_rm_host_dir_fallback_executes_hardened_container_and_cleans_up(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        (self.dir / 'logs').write_text('[egress] {"event":"egress.control_ready","recovered":false}\n')
        fake_rm = self.dir / 'bin' / 'rm'
        fake_rm.write_text(
            '#!/usr/bin/env bash\n'
            'for arg in "$@"; do\n'
            '  case "$arg" in\n'
            '    */cowork-candidate-*/egress)\n'
            '      if [ ! -f "$STUB_DIR/rm_egress_failed" ]; then\n'
            '        : > "$STUB_DIR/rm_egress_failed"\n'
            '        exit 1\n'
            '      fi ;;\n'
            '    */cowork-candidate-*/helper)\n'
            '      if [ ! -f "$STUB_DIR/rm_helper_failed" ]; then\n'
            '        : > "$STUB_DIR/rm_helper_failed"\n'
            '        exit 1\n'
            '      fi ;;\n'
            '  esac\n'
            'done\n'
            f'exec {shlex.quote(REAL_RM)} "$@"\n'
        )
        fake_rm.chmod(0o755)

        res = self.run_script(
            SHA,
            CANDIDATE_EGRESS='',
            CANDIDATE_EGRESS_IMAGE='egress:test',
            CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
            STUB_DOCKER_RM_ACTUALLY_DELETE='1',
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        calls = self.calls()
        rm_runs = [shlex.split(c) for c in calls if '--entrypoint rm' in c]
        self.assertEqual(len(rm_runs), 2, f'expected two rm_host_dir fallback runs, got {rm_runs}')
        for run in rm_runs:
            self.assert_throwaway_hardened(run)
            self.assertIn('--', run)
            mounts = [parse_mount_spec(m) for m in mount_specs(run)]
            self.assertEqual(len(mounts), 1)
            self.assertEqual(mounts[0]['type'], 'bind')
            self.assertEqual(mounts[0]['target'], '/d')
            src = pathlib.Path(mounts[0]['source'])
            self.assertFalse(src.exists(), f'{src} must be removed after fallback')
            self.assertFalse(src.parent.exists(), f'{src.parent} must be removed after fallback')
        joined = [' '.join(r) for r in rm_runs]
        self.assertTrue(any('-rf -- /d/key' in j for j in joined))
        self.assertTrue(any('-rf -- /d/token' in j for j in joined))

    def test_rm_host_dir_failure_warns_loudly_and_exits_nonzero_when_token_may_remain(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        fake_rm = self.dir / 'bin' / 'rm'
        fake_rm.write_text(
            '#!/usr/bin/env bash\n'
            'for arg in "$@"; do\n'
            '  case "$arg" in\n'
            '    */cowork-candidate-*/helper)\n'
            '      echo "$arg" > "$STUB_DIR/leftover_helper_dir"\n'
            '      exit 1 ;;\n'
            '  esac\n'
            'done\n'
            f'exec {shlex.quote(REAL_RM)} "$@"\n'
        )
        fake_rm.chmod(0o755)
        try:
            res = self.run_script(
                SHA,
                CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
                STUB_DOCKER_RM_FAIL='1',
            )
            self.assertEqual(res.returncode, 1, f'expected non-zero exit when token dir remains; stdout={res.stdout!r} stderr={res.stderr!r}')
            self.assertIn('WARNING: failed to remove temp dir', res.stderr)
            self.assertIn('helper token file may remain', res.stderr)
        finally:
            if (self.dir / 'leftover_helper_dir').exists():
                leftover = pathlib.Path((self.dir / 'leftover_helper_dir').read_text().strip())
                if leftover.parent.exists() and leftover.parent.name.startswith('cowork-candidate-'):
                    shutil.rmtree(leftover.parent, ignore_errors=True)

    def test_ignores_hostile_tmpdir_bad_symlink_and_prod_paths(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        (self.dir / 'logs').write_text('[egress] {"event":"egress.control_ready","recovered":false}\n')
        real_target = self.dir / 'sym_target'
        real_target.mkdir()
        sym_tmpdir = self.dir / 'sym_tmpdir'
        sym_tmpdir.symlink_to(real_target)
        canonical_tmp = str(pathlib.Path('/tmp').resolve())

        for hostile in ('relative:bad/path', str(sym_tmpdir), '/mnt/docker/appdata/cowork', '/var/lib/noevia-diary'):
            (self.dir / 'calls').write_text('')
            res = self.run_script(
                SHA,
                CANDIDATE_EGRESS='',
                CANDIDATE_EGRESS_IMAGE='egress:test',
                CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
                TMPDIR=hostile,
            )
            self.assertEqual(res.returncode, 0, f'hostile TMPDIR={hostile!r}: {res.stderr}')
            calls = self.calls()
            for c in calls:
                self.assertNotIn(hostile, c, f'hostile TMPDIR {hostile!r} leaked into docker call: {c}')
                self.assertNotIn(str(real_target), c)
            setup_runs = [shlex.split(c) for c in calls if '--rm' in shlex.split(c)]
            for run in setup_runs:
                for spec in mount_specs(run):
                    src = parse_mount_spec(spec)['source']
                    self.assertTrue(src.startswith(f'{canonical_tmp}/cowork-candidate-'), f'unexpected bind source: {src}')
                    self.assertNotIn(':', src)
        self.assertEqual(list(real_target.iterdir()), [], 'symlinked TMPDIR target must remain untouched')

    def test_refuses_bad_symlink_prod_and_wrong_mode_candidate_temp_dir(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        real_target = self.dir / 'real_dir'
        real_target.mkdir(mode=0o700)
        sym_dir = self.dir / 'cowork-candidate-sym'
        sym_dir.symlink_to(real_target)
        bad_mode_dir = pathlib.Path(tempfile.mkdtemp(prefix='cowork-candidate-badmode-', dir='/tmp'))
        bad_mode_dir.chmod(0o755)
        fake_mktemp = self.dir / 'bin' / 'mktemp'
        fake_mktemp.write_text('#!/usr/bin/env bash\nprintf "%s\\n" "$STUB_MKTEMP_OUT"\n')
        fake_mktemp.chmod(0o755)

        bad_cases = [
            'relative/cowork-candidate-1234',
            '/tmp/cowork-candidate-bad:colon',
            str(sym_dir),
            '/mnt/docker/cowork-candidate-1234',
            '/mnt/user/cowork-candidate-1234',
            '/mnt/disk1/cowork-candidate-1234',
            '/var/lib/noevia-diary/cowork-candidate-1234',
            str(bad_mode_dir),
        ]
        try:
            for bad_dir in bad_cases:
                (self.dir / 'calls').write_text('')
                res = self.run_script(
                    SHA,
                    CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
                    STUB_MKTEMP_OUT=bad_dir,
                )
                self.assertEqual(res.returncode, 2, f'expected exit 2 for mktemp={bad_dir!r}, got {res.returncode}: {res.stderr}')
                self.assertFalse(any(c.startswith('run ') for c in self.calls()), f'docker run called for bad dir {bad_dir!r}: {self.calls()}')
            self.assertTrue(real_target.exists(), 'symlink target must not be deleted')
            self.assertTrue(bad_mode_dir.exists(), 'rejected dir must not be deleted')
        finally:
            shutil.rmtree(bad_mode_dir, ignore_errors=True)

    def test_refuses_bad_image_refs_and_missing_local_image(self):
        bad_refs = [
            '--privileged',
            '-v=/:/d',
            'bad image:latest',
            'img;rm',
            '../evil:1',
            ':notag',
            'repo//double:1',
            'repo/',
            'repo/:tag',
            'repo.',
            'repo@sha256:' + 'A' * 64,
        ]
        for ref in bad_refs:
            (self.dir / 'calls').write_text('')
            r1 = self.run_script(SHA, ref)
            self.assertEqual(r1.returncode, 2, f'candidate ref {ref!r}: {r1.stderr}')
            self.assertEqual(self.calls(), [])
            r2 = self.run_script(SHA, CANDIDATE_EGRESS='', CANDIDATE_EGRESS_IMAGE=ref)
            self.assertEqual(r2.returncode, 2, f'egress ref {ref!r}: {r2.stderr}')
            self.assertEqual(self.calls(), [])
            r3 = self.run_script(SHA, CANDIDATE_WORKTREE_HELPER_IMAGE=ref)
            self.assertEqual(r3.returncode, 2, f'helper ref {ref!r}: {r3.stderr}')
            self.assertEqual(self.calls(), [])

        # Missing local image fails before creating containers, volumes, networks, or temp dirs.
        (self.dir / 'calls').write_text('')
        r_missing = self.run_script(
            SHA,
            CANDIDATE_EGRESS='',
            CANDIDATE_EGRESS_IMAGE='egress:missing',
            CANDIDATE_WORKTREE_HELPER_IMAGE='helper:missing',
            STUB_IMAGE_INSPECT_RC='1',
        )
        self.assertEqual(r_missing.returncode, 1)
        self.assertIn('not present locally', r_missing.stderr)
        self.assertFalse(any(c.startswith(('run ', 'create ', 'start ', 'volume ', 'network ')) for c in self.calls()))

        # Valid digest-pinned ref is accepted and passes validate_image_ref.
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        (self.dir / 'calls').write_text('')
        valid_digest = 'cowork-web@sha256:' + 'a' * 64
        r_digest = self.run_script(SHA, valid_digest)
        self.assertEqual(r_digest.returncode, 0, f'valid digest ref {valid_digest!r}: {r_digest.stderr}')

    def test_start_failure_after_create_still_removes_container(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        res = self.run_script(SHA, STUB_FAIL_WEB_START='1')
        self.assertNotEqual(res.returncode, 0)
        calls = self.calls()
        created = [shlex.split(c) for c in calls if c.startswith('create ')]
        self.assertEqual(len(created), 1, f'expected 1 docker create, got {created}')
        cname = created[0][created[0].index('--name') + 1]
        expected_cid = f'cid-{cname}'
        self.assertTrue(
            any(c == f'rm -f {expected_cid}' for c in calls),
            f'expected cleanup of {expected_cid} after docker start failure; calls={calls}',
        )

    def test_concurrent_runs_do_not_delete_each_others_resources(self):
        state_dir = self.dir / 'shared_state'
        state_dir.mkdir()
        dir1 = self.dir / 'run1'
        dir2 = self.dir / 'run2'
        dir3 = self.dir / 'run3'
        for d in (dir1, dir2, dir3):
            d.mkdir()
            (d / 'calls').write_text('')
            (d / 'logs').write_text('[egress] {"event":"egress.control_ready","recovered":false}\n')

        # Run 1 starts and waits for readiness while Run 2 (succeeds) and Run 3 (fails mid-start) run concurrently.
        (dir1 / 'ready').write_text('')
        p1 = subprocess.Popen(
            ['bash', str(SCRIPT), SHA],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=self.make_env(
                stub_dir=dir1,
                CANDIDATE_EGRESS='',
                CANDIDATE_EGRESS_IMAGE='egress:test',
                CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
                CANDIDATE_WAIT_SECONDS='30',
                STUB_STATE_DIR=str(state_dir),
            ),
        )
        try:
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if any(c.startswith('exec ') for c in self.calls(dir1)):
                    break
                time.sleep(0.05)
            self.assertTrue(any(c.startswith('exec ') for c in self.calls(dir1)), 'run1 never reached readiness loop')

            r1_ctrs = {p.name for p in (state_dir / 'ctr').iterdir()}
            r1_nets = {p.name for p in (state_dir / 'net').iterdir()}
            r1_vols = {p.name for p in (state_dir / 'vol').iterdir()}
            self.assertEqual(len(r1_ctrs), 3)
            self.assertEqual(len(r1_nets), 1)
            self.assertEqual(len(r1_vols), 2)

            # Run 2 runs to completion while Run 1 is live.
            (dir2 / 'ready').write_text('{"ready":true,"version":"%s"}' % SHA)
            r2 = subprocess.run(
                ['bash', str(SCRIPT), SHA],
                capture_output=True,
                text=True,
                timeout=30,
                env=self.make_env(
                    stub_dir=dir2,
                    CANDIDATE_EGRESS='',
                    CANDIDATE_EGRESS_IMAGE='egress:test',
                    CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
                    STUB_STATE_DIR=str(state_dir),
                ),
            )
            self.assertEqual(r2.returncode, 0, r2.stderr)
            # Run 1's resources must still be intact.
            self.assertEqual({p.name for p in (state_dir / 'ctr').iterdir()}, r1_ctrs)
            self.assertEqual({p.name for p in (state_dir / 'net').iterdir()}, r1_nets)
            self.assertEqual({p.name for p in (state_dir / 'vol').iterdir()}, r1_vols)

            # Run 3 fails when starting web container; must clean up only its own created egress/helper/net/vols.
            r3 = subprocess.run(
                ['bash', str(SCRIPT), SHA],
                capture_output=True,
                text=True,
                timeout=30,
                env=self.make_env(
                    stub_dir=dir3,
                    CANDIDATE_EGRESS='',
                    CANDIDATE_EGRESS_IMAGE='egress:test',
                    CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
                    STUB_FAIL_WEB_RUN='1',
                    STUB_STATE_DIR=str(state_dir),
                ),
            )
            self.assertNotEqual(r3.returncode, 0)
            r3_rm_cids = [c.split()[2] for c in self.calls(dir3) if c.startswith('rm -f ')]
            self.assertEqual(len(r3_rm_cids), 2, f'run3 should only remove its 2 created containers, got {r3_rm_cids}')
            self.assertTrue(set(r3_rm_cids).isdisjoint(r1_ctrs))
            # Run 1's resources must STILL be intact.
            self.assertEqual({p.name for p in (state_dir / 'ctr').iterdir()}, r1_ctrs)
            self.assertEqual({p.name for p in (state_dir / 'net').iterdir()}, r1_nets)
            self.assertEqual({p.name for p in (state_dir / 'vol').iterdir()}, r1_vols)

            # Now let Run 1 finish and verify full cleanup.
            (dir1 / 'ready').write_text('{"ready":true,"version":"%s"}' % SHA)
            out1, err1 = p1.communicate(timeout=15)
            self.assertEqual(p1.returncode, 0, err1)
            self.assertEqual(list((state_dir / 'ctr').iterdir()), [])
            self.assertEqual(list((state_dir / 'net').iterdir()), [])
            self.assertEqual(list((state_dir / 'vol').iterdir()), [])
        finally:
            if p1.poll() is None:
                p1.kill()
                p1.wait()

    def test_sigint_and_sigterm_trigger_cleanup_during_sleep(self):
        for sig, expected_rc in ((signal.SIGINT, 130), (signal.SIGTERM, 143)):
            sdir = self.dir / f'sig_{sig.name}'
            sdir.mkdir()
            (sdir / 'calls').write_text('')
            (sdir / 'logs').write_text('')
            (sdir / 'ready').write_text('')
            p = subprocess.Popen(
                ['bash', str(SCRIPT), SHA],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                env=self.make_env(
                    stub_dir=sdir,
                    CANDIDATE_EGRESS='',
                    CANDIDATE_EGRESS_IMAGE='egress:test',
                    CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
                    CANDIDATE_WAIT_SECONDS='30',
                ),
            )
            try:
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    if any(c.startswith('exec ') for c in self.calls(sdir)):
                        break
                    time.sleep(0.05)
                self.assertTrue(any(c.startswith('exec ') for c in self.calls(sdir)), f'{sig.name}: never entered wait loop')
                time.sleep(0.1)
                t0 = time.monotonic()
                p.send_signal(sig)
                out, err = p.communicate(timeout=10)
                dt = time.monotonic() - t0
                self.assertEqual(p.returncode, expected_rc, f'{sig.name}: rc={p.returncode} err={err!r}')
                self.assertLess(dt, 5.0, f'{sig.name} took too long ({dt:.2f}s)')
                calls = self.calls(sdir)
                detached = [shlex.split(c) for c in calls if c.startswith('create ')]
                self.assertEqual(len(detached), 3)
                rm_cids = [c.split()[2] for c in calls if c.startswith('rm -f ')]
                expected_cids = {f"cid-{argv[argv.index('--name') + 1]}" for argv in detached}
                self.assertEqual(set(rm_cids), expected_cids)
                self.assertTrue(any(c.startswith('network rm ') for c in calls))
                created_vols = [c.split()[2] for c in calls if c.startswith('volume create ')]
                removed_vols = [v for c in calls if c.startswith('volume rm ') for v in shlex.split(c)[2:]]
                self.assertEqual(set(removed_vols), set(created_vols))
                helper_mounts = [
                    parse_mount_spec(m) for m in mount_specs(detached[1])
                    if parse_mount_spec(m).get('target') == '/run/code-worktree-helper-secrets/token'
                ]
                helper_dir = pathlib.Path(helper_mounts[0]['source']).parent
                self.assertFalse(helper_dir.exists(), f'{sig.name}: helper dir not cleaned up')
                self.assertFalse(helper_dir.parent.exists(), f'{sig.name}: cand temp dir not cleaned up')
            finally:
                if p.poll() is None:
                    p.kill()
                    p.wait()


    def test_stage3_cli_runner_and_tick_executor_and_kit_secrets(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        (self.dir / 'logs').write_text('{"event":"egress.control_ready"}\n')
        r = subprocess.run(
            ['bash', str(SCRIPT), SHA],
            capture_output=True,
            text=True,
            timeout=30,
            env=self.make_env(
                CANDIDATE_EGRESS='',
                CANDIDATE_EGRESS_IMAGE='egress:test',
                CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
                CANDIDATE_CLI_RUNNER_IMAGE='cli-runner:test',
                CANDIDATE_TICK_EXECUTOR_IMAGE='tick-exec:test',
                CANDIDATE_KIT_SECRETS='1',
                CANDIDATE_KIT_PYTHON_IMAGE='tick-exec:test',
            ),
        )
        self.assertEqual(r.returncode, 0, f'stdout={r.stdout!r}\nstderr={r.stderr!r}')
        self.assertIn('cli-runner qualified beside cli-runner:test', r.stdout)
        self.assertIn('tick-executor qualified beside tick-exec:test', r.stdout)
        self.assertIn('kit-secrets applied', r.stdout)

        calls = self.calls()
        detached = [shlex.split(c) for c in calls if c.startswith('create ')]
        by_name = {argv[argv.index('--name') + 1]: argv for argv in detached}
        self.assertEqual(len(by_name), 5, f'expected 5 containers, got {list(by_name)}')

        cli_argv = next(v for k, v in by_name.items() if k.endswith('-cli-runner'))
        cap_adds = [cli_argv[i + 1] for i, a in enumerate(cli_argv) if a == '--cap-add']
        self.assertEqual(set(cap_adds), {'SETUID', 'SETGID', 'CHOWN', 'DAC_OVERRIDE', 'KILL'})
        self.assertNotIn('FOWNER', cap_adds)
        self.assertIn('CLI_RUNNER_PEER_UID=10001', cli_argv)
        self.assertIn('CLI_RUNNER_HOMES_MARKER=.noevia-cli-homes', cli_argv)

        tick_argv = next(v for k, v in by_name.items() if k.endswith('-tick-executor'))
        self.assertIn('0:10001', tick_argv)
        self.assertIn('TICK_EXECUTOR_PEER_UID=10001', tick_argv)
        self.assertNotIn('--cap-add', tick_argv)

        web_argv = next(
            v for k, v in by_name.items()
            if not k.endswith(('-egress', '-worktree-helper', '-cli-runner', '-tick-executor'))
        )
        for env_kv in (
            'OFFSITE_BACKUP_KEY_FILE=/run/offsite/backup.key',
            'NOEVIA_WORKSPACE_HERMES_UPSTREAM=http://127.0.0.1:8642',
            'NOEVIA_WORKSPACE_HERMES_TOKEN_FILE=/run/hermes/dashboard.token',
            'NOEVIA_WORKSPACE_N8N_UPSTREAM=http://127.0.0.1:5678',
            'NOEVIA_WORKSPACE_N8N_LOGIN_FILE=/run/n8n/owner-login.json',
            'NOEVIA_CLI_RUNNER_SOCKET=/run/noevia-cli/runner.sock',
            'NOEVIA_RHYTHM_TICK_EXECUTOR_SOCKET=/run/tick-executor/tick.sock',
            'NOEVIA_RHYTHM_TICK_EXECUTOR_TOKEN_FILE=/run/tick-executor-secrets/token',
        ):
            self.assertIn(env_kv, web_argv)

        # Verify kit's own apply.py was invoked from staged 0700 kit-stage :ro (never raw KIT_DIR)
        apply_runs = [shlex.split(c) for c in calls if 'prep-web-nonroot-apply.py apply' in c]
        self.assertEqual(len(apply_runs), 1, f'expected 1 apply call, got {apply_runs!r}')
        kit_mounts = [parse_mount_spec(m) for m in mount_specs(apply_runs[0]) if parse_mount_spec(m).get('target') == '/kit']
        self.assertEqual(len(kit_mounts), 1)
        self.assertIn('readonly', kit_mounts[0])
        self.assertTrue(
            kit_mounts[0]['source'].endswith('/kit-stage'),
            f'expected staged /kit-stage mount, got {kit_mounts[0]!r}',
        )

        # Verify real throwaway UID 10001:10001 socket connect probes ran for both runner.sock and tick.sock
        cli_probes = [
            shlex.split(c) for c in calls
            if c.startswith('run ') and '--entrypoint node' in c and '/run/noevia-cli/runner.sock' in c
        ]
        tick_probes = [
            shlex.split(c) for c in calls
            if c.startswith('run ') and '--entrypoint python3' in c and '/run/tick-executor/tick.sock' in c
        ]
        self.assertEqual(len(cli_probes), 1, f'expected 1 cli socket connect probe, got {cli_probes!r}')
        self.assertEqual(len(tick_probes), 1, f'expected 1 tick socket connect probe, got {tick_probes!r}')
        for probe in (cli_probes[0], tick_probes[0]):
            self.assertIn('--rm', probe)
            self.assertIn('--read-only', probe)
            self.assertIn('none', probe)
            self.assertEqual(probe[probe.index('--user') + 1], '10001:10001')
            self.assertIn('--cap-drop', probe)
            self.assertEqual(probe[probe.index('--cap-drop') + 1], 'ALL')
            self.assertNotIn('--cap-add', probe)
            self.assertIn('no-new-privileges:true', probe)
            self.assertIn('1006', probe)

    def test_cli_runner_eperm_log_fails_candidate(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        (self.dir / 'cli_logs').write_text('cli-runner: could not start: Operation not permitted (os error 1)\n')
        r = subprocess.run(
            ['bash', str(SCRIPT), SHA],
            capture_output=True,
            text=True,
            timeout=30,
            env=self.make_env(
                CANDIDATE_EGRESS='off',
                CANDIDATE_CLI_RUNNER_IMAGE='cli-runner:test',
            ),
        )
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('permission/startup error', r.stderr)

    def test_invalid_sidecar_image_refs_rejected(self):
        for var in ('CANDIDATE_CLI_RUNNER_IMAGE', 'CANDIDATE_TICK_EXECUTOR_IMAGE'):
            r = subprocess.run(
                ['bash', str(SCRIPT), SHA],
                capture_output=True,
                text=True,
                timeout=15,
                env=self.make_env(CANDIDATE_EGRESS='off', **{var: '../bad:img'}),
            )
            self.assertEqual(r.returncode, 2, f'{var}: expected exit 2, got {r.returncode}: {r.stderr}')


    def test_tick_executor_refused_in_reduced_root_mode(self):
        r = self.run_script(
            SHA,
            CANDIDATE_HARDENING_MODE='reduced-root',
            CANDIDATE_TICK_EXECUTOR_IMAGE='tick-exec:test',
        )
        self.assertEqual(r.returncode, 2, f'expected exit 2, got {r.returncode}: {r.stderr}')
        self.assertIn('unprivileged', r.stderr)

    def test_invalid_kit_secrets_and_python_image_rejected(self):
        r1 = self.run_script(SHA, CANDIDATE_KIT_SECRETS='yes')
        self.assertEqual(r1.returncode, 2, r1.stderr)
        r2 = self.run_script(
            SHA,
            CANDIDATE_KIT_SECRETS='1',
            CANDIDATE_KIT_PYTHON_IMAGE='../evil:tag',
        )
        self.assertEqual(r2.returncode, 2, r2.stderr)

    def test_candidate_kit_dir_validation_blocks_injection_symlink_world_writable_and_prod(self):
        # Comma injection in --mount CSV syntax
        r_comma = self.run_script(SHA, CANDIDATE_KIT_DIR='/tmp/kit,readonly=false')
        self.assertEqual(r_comma.returncode, 2, r_comma.stderr)

        # Colon / relative segment
        r_rel = self.run_script(SHA, CANDIDATE_KIT_DIR='/tmp/../etc')
        self.assertEqual(r_rel.returncode, 2, r_rel.stderr)

        # Forbidden prod prefix
        r_prod = self.run_script(SHA, CANDIDATE_KIT_DIR='/etc')
        self.assertEqual(r_prod.returncode, 2, r_prod.stderr)

        # Symlinked kit dir
        real_kit = self.dir / 'real_kit'
        real_kit.mkdir(mode=0o755)
        sym_kit = self.dir / 'sym_kit'
        sym_kit.symlink_to(real_kit)
        r_sym = self.run_script(SHA, CANDIDATE_KIT_DIR=str(sym_kit))
        self.assertEqual(r_sym.returncode, 2, r_sym.stderr)

        # World-writable kit dir
        ww_kit = self.dir / 'ww_kit'
        ww_kit.mkdir()
        ww_kit.chmod(0o777)
        try:
            r_ww = self.run_script(SHA, CANDIDATE_KIT_DIR=str(ww_kit))
            self.assertEqual(r_ww.returncode, 2, r_ww.stderr)
            self.assertIn('world-writable', r_ww.stderr)
        finally:
            ww_kit.chmod(0o700)

    def test_cli_runner_failure_paths(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        cases = [
            ({'STUB_CLI_RUNNING': 'false'}, 'not running'),
            ({'STUB_CLI_RESTART': '2'}, 'restarted'),
            ({'STUB_CLI_ACCESS_RC': '1'}, 'cannot read /run/noevia-cli/cap.key'),
            ({'STUB_CLI_SOCK_PROBE_RC': '13'}, 'cannot connect to /run/noevia-cli/runner.sock'),
        ]
        for extra, expect_msg in cases:
            with self.subTest(extra=extra):
                r = self.run_script(
                    SHA,
                    CANDIDATE_CLI_RUNNER_IMAGE='cli-runner:test',
                    **extra,
                )
                self.assertEqual(r.returncode, 1, f'stdout={r.stdout!r} stderr={r.stderr!r}')
                self.assertIn(expect_msg, r.stderr)

    def test_tick_executor_failure_paths(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        cases = [
            ({'STUB_TICK_RUNNING': 'false'}, 'not running'),
            ({'STUB_TICK_RESTART': '1'}, 'restarted'),
            ({'STUB_TICK_ACCESS_RC': '1'}, 'cannot read /run/tick-executor-secrets/token'),
            ({'STUB_TICK_SOCK_PROBE_RC': '13'}, 'cannot connect to /run/tick-executor/tick.sock'),
        ]
        for extra, expect_msg in cases:
            with self.subTest(extra=extra):
                r = self.run_script(
                    SHA,
                    CANDIDATE_TICK_EXECUTOR_IMAGE='tick-exec:test',
                    **extra,
                )
                self.assertEqual(r.returncode, 1, f'stdout={r.stdout!r} stderr={r.stderr!r}')
                self.assertIn(expect_msg, r.stderr)

        # Error logs in tick-executor fail candidate
        (self.dir / 'tick_logs').write_text('tick-executor: startup refused: Permission denied\n')
        r_log = self.run_script(SHA, CANDIDATE_TICK_EXECUTOR_IMAGE='tick-exec:test')
        self.assertEqual(r_log.returncode, 1, r_log.stderr)
        self.assertIn('permission/startup error', r_log.stderr)

    def test_new_feature_secrets_never_leak_to_argv_stdout_or_stderr(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        # Case 1: standalone tick_token via stdin (no kit_secrets)
        r1 = self.run_script(
            SHA,
            CANDIDATE_TICK_EXECUTOR_IMAGE='tick-exec:test',
        )
        self.assertEqual(r1.returncode, 0, r1.stderr)
        tick_tok = (self.dir / 'stdin').read_text().strip()
        self.assertGreaterEqual(len(tick_tok), 32)
        calls_text_1 = "\n".join(self.calls())
        for blob in (calls_text_1, r1.stdout, r1.stderr):
            self.assertNotIn(tick_tok, blob)

        # Case 2: kit-secrets (offsite, hermes, n8n password, tick, helper)
        (self.dir / 'calls').unlink(missing_ok=True)
        (self.dir / 'captured_secrets').unlink(missing_ok=True)
        r2 = self.run_script(
            SHA,
            CANDIDATE_WORKTREE_HELPER_IMAGE='helper:test',
            CANDIDATE_CLI_RUNNER_IMAGE='cli-runner:test',
            CANDIDATE_TICK_EXECUTOR_IMAGE='tick-exec:test',
            CANDIDATE_KIT_SECRETS='1',
            CANDIDATE_KIT_PYTHON_IMAGE='tick-exec:test',
            STUB_CAPTURE_SECRETS='1',
        )
        self.assertEqual(r2.returncode, 0, r2.stderr)
        captured = [
            line.strip()
            for line in (self.dir / 'captured_secrets').read_text().splitlines()
            if line.strip()
        ]
        self.assertEqual(len(captured), 5, f'expected 5 captured kit secrets, got {len(captured)}')
        calls_text_2 = "\n".join(self.calls())
        for sec in captured:
            self.assertNotIn(sec, calls_text_2)
            self.assertNotIn(sec, r2.stdout)
            self.assertNotIn(sec, r2.stderr)

    def test_kit_secrets_and_sidecar_multi_subdir_cleanup_fallback_succeeds(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        fake_rm = self.dir / 'bin' / 'rm'
        fake_rm.write_text(
            '#!/usr/bin/env bash\n'
            'for arg in "$@"; do\n'
            '  case "$arg" in\n'
            '    */cowork-candidate-*/kit-secrets)\n'
            '      if [ ! -f "$STUB_DIR/rm_kit_failed" ]; then\n'
            '        : > "$STUB_DIR/rm_kit_failed"\n'
            '        exit 1\n'
            '      fi ;;\n'
            '    */cowork-candidate-*/cli-homes)\n'
            '      if [ ! -f "$STUB_DIR/rm_cli_failed" ]; then\n'
            '        : > "$STUB_DIR/rm_cli_failed"\n'
            '        exit 1\n'
            '      fi ;;\n'
            '    */cowork-candidate-*/tick)\n'
            '      if [ ! -f "$STUB_DIR/rm_tick_failed" ]; then\n'
            '        : > "$STUB_DIR/rm_tick_failed"\n'
            '        exit 1\n'
            '      fi ;;\n'
            '  esac\n'
            'done\n'
            f'exec {shlex.quote(REAL_RM)} "$@"\n'
        )
        fake_rm.chmod(0o755)

        # Test kit-secrets + cli-homes multi-subdir cleanup in one fallback call (must exit 0, NOT false cleanup_failed=1)
        res = self.run_script(
            SHA,
            CANDIDATE_CLI_RUNNER_IMAGE='cli-runner:test',
            CANDIDATE_TICK_EXECUTOR_IMAGE='tick-exec:test',
            CANDIDATE_KIT_SECRETS='1',
            CANDIDATE_KIT_PYTHON_IMAGE='tick-exec:test',
            STUB_DOCKER_RM_ACTUALLY_DELETE='1',
        )
        self.assertEqual(res.returncode, 0, f'expected exit 0 after multi-subdir fallback; stdout={res.stdout!r} stderr={res.stderr!r}')
        calls = self.calls()
        rm_runs = [shlex.split(c) for c in calls if '--entrypoint rm' in c]
        self.assertEqual(len(rm_runs), 2, f'expected 2 fallback runs (cli-homes + single kit-secrets), got {rm_runs!r}')
        joined = [' '.join(r) for r in rm_runs]
        self.assertTrue(any('-rf -- /d/appdata /d/out /d/compose' in j for j in joined), f'missing single multi-subdir rm: {joined!r}')
        self.assertTrue(any('-rf -- /d/homes' in j for j in joined), f'missing cli-homes rm: {joined!r}')
        for run in rm_runs:
            self.assert_throwaway_hardened(run)
            src = pathlib.Path(parse_mount_spec(mount_specs(run)[0])['source'])
            self.assertFalse(src.exists(), f'{src} must be cleaned up')
            self.assertFalse(src.parent.exists(), f'{src.parent} must be cleaned up')

        # Standalone tick_dir cleanup fallback
        (self.dir / 'calls').unlink(missing_ok=True)
        res_t = self.run_script(
            SHA,
            CANDIDATE_TICK_EXECUTOR_IMAGE='tick-exec:test',
            STUB_DOCKER_RM_ACTUALLY_DELETE='1',
        )
        self.assertEqual(res_t.returncode, 0, res_t.stderr)
        tick_rm = [' '.join(shlex.split(c)) for c in self.calls() if '--entrypoint rm' in c]
        self.assertTrue(any('-rf -- /d/token' in j for j in tick_rm), f'missing tick token rm: {tick_rm!r}')

    def test_kit_secrets_cleanup_failure_latches_exit_nonzero(self):
        self.answer('{"ready":true,"version":"%s"}' % SHA)
        fake_rm = self.dir / 'bin' / 'rm'
        fake_rm.write_text(
            '#!/usr/bin/env bash\n'
            'for arg in "$@"; do\n'
            '  case "$arg" in\n'
            '    */cowork-candidate-*/kit-secrets)\n'
            '      echo "$arg" > "$STUB_DIR/leftover_kit_dir"\n'
            '      exit 1 ;;\n'
            '  esac\n'
            'done\n'
            f'exec {shlex.quote(REAL_RM)} "$@"\n'
        )
        fake_rm.chmod(0o755)
        try:
            res = self.run_script(
                SHA,
                CANDIDATE_KIT_SECRETS='1',
                CANDIDATE_KIT_PYTHON_IMAGE='tick-exec:test',
                STUB_DOCKER_RM_FAIL='1',
            )
            self.assertEqual(res.returncode, 1, f'expected exit 1 when kit_sec_dir remains; stdout={res.stdout!r} stderr={res.stderr!r}')
            self.assertIn('WARNING: failed to remove temp dir', res.stderr)
            self.assertIn('may remain', res.stderr)
        finally:
            if (self.dir / 'leftover_kit_dir').exists():
                leftover = pathlib.Path((self.dir / 'leftover_kit_dir').read_text().strip())
                if leftover.parent.exists() and leftover.parent.name.startswith('cowork-candidate-'):
                    shutil.rmtree(leftover.parent, ignore_errors=True)


if __name__ == '__main__':
    unittest.main()
