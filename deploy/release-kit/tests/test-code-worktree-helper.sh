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
    '{{.HostConfig.NetworkMode}}') printf '%s\n' "${STUB_NET:-none}" ;;
    '{{.HostConfig.ReadonlyRootfs}}') printf '%s\n' "${STUB_RO:-true}" ;;
    '{{range .HostConfig.CapDrop}}{{.}} {{end}}') printf '%s\n' "${STUB_CAP_DROP-ALL }" ;;
    '{{range .HostConfig.CapAdd}}{{.}} {{end}}') printf '%s\n' "${STUB_CAP_ADD-CHOWN DAC_OVERRIDE FOWNER }" ;;
    '{{range .HostConfig.SecurityOpt}}{{.}} {{end}}') printf '%s\n' "${STUB_SEC_OPT-no-new-privileges:true }" ;;
    '{{range $k,$v := .HostConfig.PortBindings}}{{$k}} {{end}}') printf '%s\n' "${STUB_PORTS-}" ;;
    '{{range .Mounts}}'*)
      printf '%b' "${STUB_MOUNTS-/workspaces|true|/vol/ws\n/run/code-worktree-helper|true|/vol/sock\n/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\n}" ;;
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
run_chk "custom --expected-gid 10002 passes" 0 env STUB_USER="0:10002" bash "$CHK" --expected-gid 10002 code-worktree-helper-1
run_chk "user 0:0 fails" 1 env STUB_USER="0:0" bash "$CHK" code-worktree-helper-1
run_chk "network host fails" 1 env STUB_NET="host" bash "$CHK" code-worktree-helper-1
run_chk "writable rootfs fails" 1 env STUB_RO="false" bash "$CHK" code-worktree-helper-1
run_chk "missing CapDrop ALL fails" 1 env STUB_CAP_DROP="" bash "$CHK" code-worktree-helper-1
run_chk "extra CapAdd SETUID fails" 1 env STUB_CAP_ADD="CHOWN DAC_OVERRIDE FOWNER SETUID" bash "$CHK" code-worktree-helper-1
run_chk "missing no-new-privileges fails" 1 env STUB_SEC_OPT="" bash "$CHK" code-worktree-helper-1
run_chk "published port fails" 1 env STUB_PORTS="8080/tcp " bash "$CHK" code-worktree-helper-1
run_chk "docker.sock mount fails" 1 env STUB_MOUNTS="/workspaces|true|/vol/ws\n/run/code-worktree-helper|true|/vol/sock\n/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\n/var/run/docker.sock|true|/var/run/docker.sock\n" bash "$CHK" code-worktree-helper-1
run_chk "diary mount fails" 1 env STUB_MOUNTS="/workspaces|true|/var/lib/noevia-diary\n/run/code-worktree-helper|true|/vol/sock\n/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\n" bash "$CHK" code-worktree-helper-1
run_chk "writable token mount fails" 1 env STUB_MOUNTS="/workspaces|true|/vol/ws\n/run/code-worktree-helper|true|/vol/sock\n/run/code-worktree-helper-secrets/token|true|/secrets/helper.token\n" bash "$CHK" code-worktree-helper-1
run_chk "unexpected mount dest fails" 1 env STUB_MOUNTS="/workspaces|true|/vol/ws\n/run/code-worktree-helper|true|/vol/sock\n/run/code-worktree-helper-secrets/token|false|/secrets/helper.token\n/app/server/ui-data|true|/data\n" bash "$CHK" code-worktree-helper-1
run_chk "CapEff != 0x0b fails" 1 env STUB_PROC1='CapPrm:\t000000000000000b\nCapEff:\t000000000000008b\nCapBnd:\t000000000000000b\nCapAmb:\t0000000000000000\nNoNewPrivs:\t1\n' bash "$CHK" code-worktree-helper-1
run_chk "CapAmb != 0 fails" 1 env STUB_PROC1='CapPrm:\t000000000000000b\nCapEff:\t000000000000000b\nCapBnd:\t000000000000000b\nCapAmb:\t0000000000000001\nNoNewPrivs:\t1\n' bash "$CHK" code-worktree-helper-1
run_chk "expected-gid 0 rejected (64)" 64 bash "$CHK" --expected-gid 0 code-worktree-helper-1

echo "test-code-worktree-helper: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
