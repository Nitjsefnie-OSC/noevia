#!/usr/bin/env bash
# Verify that a built web image ships the hardened release-built Rust web supervisor
# (/usr/local/bin/noevia-web-supervisor, #4205) and optionally verify a live container
# supervised by it (AT-47 parent check, RLIMIT_CORE=0/0, non-dumpable /proc check, --health).
#
# Usage:
#   verify-web-supervisor.sh [--container NAME] [--expect-active {0,1,auto}] <IMAGE>
#
# Checks against <IMAGE> (hardened disposable container: read-only, non-root 10001:10001,
# --cap-drop ALL, --security-opt no-new-privileges, --network none):
#   1. WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 /usr/local/bin/noevia-web-supervisor --check
#      exits 0 (proving the test-only `tests` feature hook is absent from the shipped binary)
#      and prints `web-supervisor: pair ok` and `RLIMIT_CORE=0/0 dumpable=0`.
#   2. NOEVIA_WEB_SUPERVISOR_RUST=1 bash /app/web-supervisor.sh --check exits 0 and prints
#      `RLIMIT_CORE=0/0 dumpable=0`.
#   3. A malformed NOEVIA_WEB_SUPERVISOR_RUST exits 2 without echoing the value.
#   4. Image Config.Env does not set NOEVIA_WEB_SUPERVISOR_BIN or
#      NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE, and runtime override attempts exit 2 without
#      echoing the path.
#
# Optional live checks when --container NAME is provided:
#   - Parses NOEVIA_WEB_SUPERVISOR_RUST from container Config.Env without printing values.
#   - When --expect-active 1 (or auto and switch=1):
#       * Confirms a non-PID-1 `noevia-web-supervisor` process is running.
#       * Confirms both `noevia-server` and Core (`node` running `server/index.cjs`) have that
#         supervisor PID as their PPid (AT-47).
#       * Confirms supervisor `/proc/<pid>/limits` reports `Max core file size` soft=0 hard=0.
#       * For non-root supervisor uids, confirms same-uid O_RDONLY opens of `/proc/<pid>/environ`
#         and `/proc/<pid>/mem` fail and both entries are owned by uid 0 (PR_SET_DUMPABLE=0).
#       * Confirms `/usr/local/bin/noevia-web-supervisor --health` exits 0.
set -euo pipefail

usage() {
  sed -n "2,30p" "$0" | sed "s/^# \{0,1\}//"
}

# Pure helper (also sourced/invoked directly by tests): validates that /proc/<pid>/{environ,mem}
# exist, cannot be opened O_RDONLY by the calling process (no read at unmapped offset 0, which
# would falsely fail with EIO on dumpable processes), and are owned by root (PR_SET_DUMPABLE=0).
check_proc_nondumpable() {
  local target_pid="$1"
  local proc_root="${2:-/proc}"
  [[ "$target_pid" =~ ^[0-9]+$ ]] || {
    echo "err:invalid_pid" >&2
    return 1
  }
  local env_path="${proc_root}/${target_pid}/environ"
  local mem_path="${proc_root}/${target_pid}/mem"
  [ -e "$env_path" ] && [ -e "$mem_path" ] || {
    echo "err:proc_entry_missing" >&2
    return 1
  }
  if ( exec <"$env_path" ) 2>/dev/null; then
    echo "err:environ_readable" >&2
    return 1
  fi
  if ( exec <"$mem_path" ) 2>/dev/null; then
    echo "err:mem_readable" >&2
    return 1
  fi
  local env_owner mem_owner
  env_owner="$(stat -c '%u' "$env_path" 2>/dev/null || echo unknown)"
  mem_owner="$(stat -c '%u' "$mem_path" 2>/dev/null || echo unknown)"
  if [ "$env_owner" != "0" ] || [ "$mem_owner" != "0" ]; then
    echo "err:proc_owner_not_root env=${env_owner} mem=${mem_owner}" >&2
    return 1
  fi
  return 0
}

# When sourced for unit testing, expose check_proc_nondumpable without running the CLI.
if [[ "${BASH_SOURCE[0]}" != "$0" ]]; then
  return 0
fi

CONTAINER=""
EXPECT_ACTIVE="auto"
IMAGE=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --container)
      CONTAINER="${2:?missing value for --container}"
      shift 2
      ;;
    --expect-active)
      EXPECT_ACTIVE="${2:?missing value for --expect-active}"
      shift 2
      ;;
    --)
      shift
      break
      ;;
    -*)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
    *)
      if [ -z "$IMAGE" ]; then
        IMAGE="$1"
        shift
      else
        echo "error: unexpected positional argument: $1" >&2
        usage >&2
        exit 2
      fi
      ;;
  esac
done

if [ -z "$IMAGE" ] && [ "$#" -gt 0 ]; then
  IMAGE="$1"
  shift
fi
if [ "$#" -gt 0 ]; then
  echo "error: unexpected positional argument: $1" >&2
  usage >&2
  exit 2
fi
if [ -z "$IMAGE" ]; then
  echo "error: missing required IMAGE argument" >&2
  usage >&2
  exit 2
fi
case "$EXPECT_ACTIVE" in
  0|1|auto) ;;
  *)
    echo "error: --expect-active must be 0, 1, or auto" >&2
    exit 2
    ;;
esac

run_base=(
  docker run --rm --pull never --network none --read-only
  --cap-drop ALL --security-opt no-new-privileges
  --user 10001:10001
)

# 1. Direct binary check with test-only hook variable set.
out="$(
  "${run_base[@]}" \
    -e WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 \
    --entrypoint /usr/local/bin/noevia-web-supervisor \
    "$IMAGE" --check
)" || {
  echo "error: $IMAGE: WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 noevia-web-supervisor --check failed" >&2
  exit 1
}
if ! grep -qF "web-supervisor: pair ok" <<<"$out"; then
  echo "error: $IMAGE: noevia-web-supervisor --check missing 'web-supervisor: pair ok'" >&2
  exit 1
fi
if ! grep -qF "RLIMIT_CORE=0/0 dumpable=0" <<<"$out"; then
  echo "error: $IMAGE: noevia-web-supervisor --check missing 'RLIMIT_CORE=0/0 dumpable=0'" >&2
  exit 1
fi
echo "ok: image_binary_check RLIMIT_CORE=0/0 dumpable=0 test_hook=absent"

# 2. Switch exec path check.
sw_out="$(
  "${run_base[@]}" \
    -e NOEVIA_WEB_SUPERVISOR_RUST=1 \
    -e WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 \
    --entrypoint bash \
    "$IMAGE" /app/web-supervisor.sh --check
)" || {
  echo "error: $IMAGE: NOEVIA_WEB_SUPERVISOR_RUST=1 /app/web-supervisor.sh --check failed" >&2
  exit 1
}
if ! grep -qF "RLIMIT_CORE=0/0 dumpable=0" <<<"$sw_out"; then
  echo "error: $IMAGE: switch --check missing 'RLIMIT_CORE=0/0 dumpable=0'" >&2
  exit 1
fi
echo "ok: image_switch_exec_check"

# 3. Malformed switch value fails closed (exit 2) without echoing.
set +e
bad_err="$(
  "${run_base[@]}" \
    -e NOEVIA_WEB_SUPERVISOR_RUST=SECRET_INVALID_SENTINEL \
    --entrypoint bash \
    "$IMAGE" /app/web-supervisor.sh 2>&1
)"
bad_rc=$?
set -e
if [ "$bad_rc" -ne 2 ]; then
  echo "error: $IMAGE: malformed NOEVIA_WEB_SUPERVISOR_RUST expected exit 2, got $bad_rc" >&2
  exit 1
fi
if grep -qF "SECRET_INVALID_SENTINEL" <<<"$bad_err"; then
  echo "error: $IMAGE: malformed NOEVIA_WEB_SUPERVISOR_RUST echoed its value" >&2
  exit 1
fi
echo "ok: image_malformed_switch_refused"

# 4. Forbidden env overrides absent in Config.Env and refused at runtime.
img_env="$(docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$IMAGE")" || {
  echo "error: $IMAGE: docker image inspect failed" >&2
  exit 1
}
for forbidden_env in NOEVIA_WEB_SUPERVISOR_BIN NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE; do
  if grep -q "^${forbidden_env}=" <<<"$img_env"; then
    echo "error: $IMAGE: Config.Env must not set ${forbidden_env}" >&2
    exit 1
  fi
done
for extra_flag in "" "1"; do
  set +e
  if [ -n "$extra_flag" ]; then
    bin_err="$(
      "${run_base[@]}" \
        -e NOEVIA_WEB_SUPERVISOR_RUST=1 \
        -e NOEVIA_WEB_SUPERVISOR_BIN=/bin/true \
        -e NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE=1 \
        --entrypoint bash \
        "$IMAGE" /app/web-supervisor.sh --check 2>&1
    )"
  else
    bin_err="$(
      "${run_base[@]}" \
        -e NOEVIA_WEB_SUPERVISOR_RUST=1 \
        -e NOEVIA_WEB_SUPERVISOR_BIN=/bin/true \
        --entrypoint bash \
        "$IMAGE" /app/web-supervisor.sh --check 2>&1
    )"
  fi
  bin_rc=$?
  set -e
  if [ "$bin_rc" -ne 2 ]; then
    echo "error: $IMAGE: NOEVIA_WEB_SUPERVISOR_BIN override expected exit 2, got $bin_rc" >&2
    exit 1
  fi
  if grep -qF "/bin/true" <<<"$bin_err"; then
    echo "error: $IMAGE: NOEVIA_WEB_SUPERVISOR_BIN refusal echoed its value" >&2
    exit 1
  fi
done
echo "ok: image_bin_override_refused"

# 5. Optional live container verification.
if [ -n "$CONTAINER" ]; then
  ctr_env="$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$CONTAINER")" || {
    echo "error: $CONTAINER: docker inspect failed" >&2
    exit 1
  }
  sw_state="$(awk '
    BEGIN { found = 0; val = "" }
    /^NOEVIA_WEB_SUPERVISOR_RUST=/ {
      found = 1
      val = substr($0, length("NOEVIA_WEB_SUPERVISOR_RUST=") + 1)
    }
    END {
      if (!found || val == "" || val == "0") print "0"
      else if (val == "1") print "1"
      else print "invalid"
    }
  ' <<<"$ctr_env")"
  if [ "$sw_state" = "invalid" ]; then
    echo "error: $CONTAINER: NOEVIA_WEB_SUPERVISOR_RUST has invalid value" >&2
    exit 1
  fi

  want_active="$EXPECT_ACTIVE"
  if [ "$want_active" = "auto" ]; then
    want_active="$sw_state"
  fi
  if [ "$want_active" = "0" ]; then
    if [ "$sw_state" = "1" ]; then
      echo "error: $CONTAINER: expected NOEVIA_WEB_SUPERVISOR_RUST inactive (0), got active (1)" >&2
      exit 1
    fi
    echo "ok: container_rust_supervisor_active=0 (shipped_image_verified=ok)"
    exit 0
  fi

  if [ "$sw_state" != "1" ]; then
    echo "error: $CONTAINER: expected NOEVIA_WEB_SUPERVISOR_RUST=1, got $sw_state" >&2
    exit 1
  fi

  # Run /proc checks via shell inside the container (works even with PR_SET_DUMPABLE=0 because
  # comm/cmdline/status/limits stay readable while environ/mem/exe become root-owned).
  # Exclude transient `--health` and `--check` probe processes.
  proc_report="$(docker exec -i "$CONTAINER" bash -s <<'INNER'
set -euo pipefail
sup_pid="" sup_uid="" sup_gid="" front_ppid="" node_ppid=""
for d in /proc/[0-9]*; do
  pid="${d#/proc/}"
  [ -r "$d/comm" ] || continue
  comm="$(cat "$d/comm" 2>/dev/null || true)"
  cmd="$(tr '\0' ' ' < "$d/cmdline" 2>/dev/null || true)"
  ppid="$(awk '$1=="PPid:"{print $2; exit}' "$d/status" 2>/dev/null || true)"
  if [ "$comm" = "noevia-web-supe" ] \
     && [[ "$cmd" == *noevia-web-supervisor* ]] \
     && [[ "$cmd" != *"--health"* ]] \
     && [[ "$cmd" != *"--check"* ]]; then
    sup_pid="$pid"
    sup_uid="$(awk '$1=="Uid:"{print $2; exit}' "$d/status" 2>/dev/null || true)"
    sup_gid="$(awk '$1=="Gid:"{print $2; exit}' "$d/status" 2>/dev/null || true)"
  elif [ "$comm" = "noevia-server" ]; then
    front_ppid="$ppid"
  elif [ "$comm" = "node" ] && [[ "$cmd" == *server/index.cjs* || "$cmd" == *index.cjs* ]]; then
    node_ppid="$ppid"
  fi
done
[[ "$sup_pid" =~ ^[0-9]+$ ]] || { echo "err:no_supervisor_proc"; exit 1; }
[[ "$sup_uid" =~ ^[0-9]+$ ]] && [[ "$sup_gid" =~ ^[0-9]+$ ]] || { echo "err:invalid_supervisor_ids"; exit 1; }
[ "$sup_pid" != "1" ] || { echo "err:supervisor_is_pid_1"; exit 1; }
[ "$front_ppid" = "$sup_pid" ] || { echo "err:front_ppid=${front_ppid:-none}_want=$sup_pid"; exit 1; }
[ "$node_ppid" = "$sup_pid" ] || { echo "err:node_ppid=${node_ppid:-none}_want=$sup_pid"; exit 1; }
core_lim="$(awk '/^Max core file size/{print $5 "/" $6; exit}' "/proc/$sup_pid/limits" 2>/dev/null || true)"
[ "$core_lim" = "0/0" ] || { echo "err:core_limit=${core_lim:-unknown}"; exit 1; }
echo "ok:sup_pid=$sup_pid uid=$sup_uid gid=$sup_gid core=$core_lim"
INNER
)" || {
    echo "error: $CONTAINER: live supervisor process check failed: $proc_report" >&2
    exit 1
  }
  echo "ok: container_at47_proc_check ($proc_report)"

  sup_pid="$(sed -n 's/.*sup_pid=\([0-9]*\).*/\1/p' <<<"$proc_report")"
  sup_uid="$(sed -n 's/.*uid=\([0-9]*\).*/\1/p' <<<"$proc_report")"
  sup_gid="$(sed -n 's/.*gid=\([0-9]*\).*/\1/p' <<<"$proc_report")"
  if ! [[ "$sup_pid" =~ ^[0-9]+$ ]] || ! [[ "$sup_uid" =~ ^[0-9]+$ ]] || ! [[ "$sup_gid" =~ ^[0-9]+$ ]]; then
    echo "error: $CONTAINER: parsed non-numeric supervisor metadata from '$proc_report'" >&2
    exit 1
  fi
  if [ "$sup_uid" != "0" ]; then
    probe_src="$(declare -f check_proc_nondumpable)"
    if ! docker exec -i --user "${sup_uid}:${sup_gid}" "$CONTAINER" bash -s -- "$sup_pid" <<INNER
set -euo pipefail
$probe_src
check_proc_nondumpable "\$1" /proc
INNER
    then
      echo "error: $CONTAINER: supervisor /proc/${sup_pid}/{environ,mem} non-dumpable check failed for uid ${sup_uid}" >&2
      exit 1
    fi
    echo "ok: container_non_dumpable_same_uid_refused uid=${sup_uid}"
  else
    echo "ok: container_non_dumpable_probe_skipped_root"
  fi

  docker exec "$CONTAINER" /usr/local/bin/noevia-web-supervisor --health || {
    echo "error: $CONTAINER: noevia-web-supervisor --health failed" >&2
    exit 1
  }
  echo "ok: container_rust_supervisor_health"
fi

echo "verify_web_supervisor=ok image=$IMAGE"
