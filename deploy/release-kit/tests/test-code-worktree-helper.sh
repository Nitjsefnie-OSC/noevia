#!/bin/bash
# Unit tests for deploy/release-kit/check-code-worktree-helper.sh (#4317).
set -euo pipefail

HERE="$(cd -- "$(dirname -- "$0")" && pwd)"
CHK="$HERE/../check-code-worktree-helper.sh"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT

mkdir -p "$T/bin"
cat > "$T/bin/docker" <<'STUB'
#!/bin/bash
if [ "$1" = "inspect" ]; then
  fmt="$3"
  case "$fmt" in
    '{{.Config.User}}') printf '%s\n' "${STUB_USER:-0:10001}" ;;
    '{{range .Config.Env}}'*) printf '%b' "${STUB_ENV-WORKTREE_HELPER_PEER_UID=10001\n}" ;;
    '{{.HostConfig.NetworkMode}}') printf '%s\n' "${STUB_NET:-none}" ;;
    '{{.HostConfig.ReadonlyRootfs}}') printf '%s\n' "${STUB_RO:-true}" ;;
    '{{range .HostConfig.CapDrop}}{{.}} {{end}}') printf '%s\n' "${STUB_CAP_DROP-ALL }" ;;
    '{{range .HostConfig.CapAdd}}{{.}} {{end}}') printf '%s\n' "${STUB_CAP_ADD-CHOWN DAC_OVERRIDE FOWNER }" ;;
    '{{range .HostConfig.SecurityOpt}}{{.}} {{end}}') printf '%s\n' "${STUB_SEC_OPT-no-new-privileges:true }" ;;
    '{{range $k,$v := .HostConfig.PortBindings}}{{$k}} {{end}}') printf '%s\n' "${STUB_PORTS-}" ;;
    '{{range .Mounts}}'*)
      printf '%b' "${STUB_MOUNTS-volume|/workspaces|true|/vol/ws\nvolume|/run/code-worktree-helper|true|/vol/sock\nbind|/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\n}" ;;
    *) echo "unexpected format: $fmt" >&2; exit 2 ;;
  esac
  exit 0
fi
if [ "$1" = "exec" ]; then
  printf '%b' "${STUB_PROC1-CapPrm:\t000000000000000b\nCapEff:\t000000000000000b\nCapBnd:\t000000000000000b\nCapAmb:\t0000000000000000\nNoNewPrivs:\t1\n}"
  exit 0
fi
exit 2
STUB
chmod +x "$T/bin/docker"

PASS=0; FAIL=0
run_chk() {
  local desc="$1" want_rc="$2"; shift 2
  local out rc=0
  out=$(PATH="$T/bin:$PATH" "$@" 2>&1) || rc=$?
  if [ "$rc" = "$want_rc" ]; then
    echo "ok - $desc"
    PASS=$((PASS + 1))
  else
    echo "FAIL - $desc (got rc=$rc, want $want_rc): $out" >&2
    FAIL=$((FAIL + 1))
  fi
}

run_chk "valid sealed helper passes" 0 bash "$CHK" code-worktree-helper-1
run_chk "lowercase cap_chown normalizes cleanly (L2)" 0 env STUB_CAP_ADD="cap_chown cap_dac_override cap_fowner " bash "$CHK" code-worktree-helper-1
run_chk "custom --expected-uid/--expected-gid passes" 0 env STUB_USER="0:10002" STUB_ENV="WORKTREE_HELPER_PEER_UID=10003\n" bash "$CHK" --expected-uid 10003 --expected-gid 10002 code-worktree-helper-1
run_chk "missing WORKTREE_HELPER_PEER_UID fails (M1)" 1 env STUB_ENV="FOO=bar\n" bash "$CHK" code-worktree-helper-1
run_chk "mismatched WORKTREE_HELPER_PEER_UID fails (M1)" 1 env STUB_ENV="WORKTREE_HELPER_PEER_UID=0\n" bash "$CHK" code-worktree-helper-1
run_chk "user 0:0 fails" 1 env STUB_USER="0:0" bash "$CHK" code-worktree-helper-1
run_chk "network host fails" 1 env STUB_NET="host" bash "$CHK" code-worktree-helper-1
run_chk "writable rootfs fails" 1 env STUB_RO="false" bash "$CHK" code-worktree-helper-1
run_chk "missing CapDrop ALL fails" 1 env STUB_CAP_DROP="" bash "$CHK" code-worktree-helper-1
run_chk "extra CapAdd SETUID fails" 1 env STUB_CAP_ADD="CHOWN DAC_OVERRIDE FOWNER SETUID" bash "$CHK" code-worktree-helper-1
run_chk "missing no-new-privileges fails" 1 env STUB_SEC_OPT="" bash "$CHK" code-worktree-helper-1
run_chk "trailing no-new-privileges:false fails (L2)" 1 env STUB_SEC_OPT="no-new-privileges:true no-new-privileges:false " bash "$CHK" code-worktree-helper-1
run_chk "published port fails" 1 env STUB_PORTS="8080/tcp " bash "$CHK" code-worktree-helper-1
run_chk "docker.sock mount fails" 1 env STUB_MOUNTS="volume|/workspaces|true|/vol/ws\nvolume|/run/code-worktree-helper|true|/vol/sock\nbind|/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\nbind|/var/run/docker.sock|true|/var/run/docker.sock\n" bash "$CHK" code-worktree-helper-1
run_chk "diary mount fails" 1 env STUB_MOUNTS="volume|/workspaces|true|/var/lib/noevia-diary\nvolume|/run/code-worktree-helper|true|/vol/sock\nbind|/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\n" bash "$CHK" code-worktree-helper-1
run_chk "underscore noevia_diary mount fails (L2)" 1 env STUB_MOUNTS="volume|/workspaces|true|/mnt/noevia_diary\nvolume|/run/code-worktree-helper|true|/vol/sock\nbind|/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\n" bash "$CHK" code-worktree-helper-1
run_chk "bind mount onto /workspaces fails (L2)" 1 env STUB_MOUNTS="bind|/workspaces|true|/etc\nvolume|/run/code-worktree-helper|true|/vol/sock\nbind|/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\n" bash "$CHK" code-worktree-helper-1
run_chk "writable token mount fails" 1 env STUB_MOUNTS="volume|/workspaces|true|/vol/ws\nvolume|/run/code-worktree-helper|true|/vol/sock\nbind|/run/code-worktree-helper-secrets/token|true|/secrets/helper.token\n" bash "$CHK" code-worktree-helper-1
run_chk "unexpected mount dest fails" 1 env STUB_MOUNTS="volume|/workspaces|true|/vol/ws\nvolume|/run/code-worktree-helper|true|/vol/sock\nbind|/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\nbind|/app/server/ui-data|true|/data\n" bash "$CHK" code-worktree-helper-1
run_chk "CapEff != 0x0b fails" 1 env STUB_PROC1='CapPrm:\t000000000000000b\nCapEff:\t000000000000008b\nCapBnd:\t000000000000000b\nCapAmb:\t0000000000000000\nNoNewPrivs:\t1\n' bash "$CHK" code-worktree-helper-1
run_chk "CapAmb != 0 fails" 1 env STUB_PROC1='CapPrm:\t000000000000000b\nCapEff:\t000000000000000b\nCapBnd:\t000000000000000b\nCapAmb:\t0000000000000001\nNoNewPrivs:\t1\n' bash "$CHK" code-worktree-helper-1
run_chk "expected-gid 0 rejected (64)" 64 bash "$CHK" --expected-gid 0 code-worktree-helper-1
run_chk "expected-uid 0 rejected (64)" 64 bash "$CHK" --expected-uid 0 code-worktree-helper-1

echo "test-code-worktree-helper: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
