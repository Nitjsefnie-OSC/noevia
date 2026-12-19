#!/bin/bash
# Tests deploy/release-kit/prep-web-nonroot.sh (#4317 H2).
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
KIT=$(cd -- "$HERE/.." && pwd)
PREP="$KIT/prep-web-nonroot.sh"

T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT

A="$T/appdata"
C="$T/compose"
O="$T/offsite"
mkdir -p "$A/config" "$A/state/web" "$A/state/diary" "$A/secrets" "$C" "$O"

# Use current user's uid/gid as the simulated target uid/gid so unprivileged test runs can test chmod/stat cleanly
MY_UID=$(id -u)
MY_GID=$(id -g)

printf 'NOEVIA_FEATURE_CODE_HARNESS=false\n' > "$A/config/.env"
printf 'services:\n  web:\n    tmpfs:\n      - /srv/noevia-home:size=67108864,uid=%s,gid=%s,mode=0700\n' "$MY_UID" "$MY_GID" > "$C/docker-compose.yml"

touch "$A/secrets/offsite-backup.key" "$A/secrets/hermes-dashboard.token" "$A/secrets/n8n-owner-login.json"
chmod 0400 "$A/secrets/offsite-backup.key" "$A/secrets/hermes-dashboard.token" "$A/secrets/n8n-owner-login.json"
chmod 0700 "$A/state/web" "$O"
chmod 0750 "$A/state/diary"

PASS=0; FAIL=0
run_p() {
  local desc="$1" want_rc="$2"; shift 2
  local out rc=0
  out=$("$@" 2>&1) || rc=$?
  if [ "$rc" = "$want_rc" ]; then
    echo "ok - $desc"
    PASS=$((PASS + 1))
  else
    echo "FAIL - $desc (got rc=$rc, want $want_rc): $out" >&2
    FAIL=$((FAIL + 1))
  fi
}

# 1. Clean layout passes
run_p "clean layout passes check" 0 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"

# 2. World-readable secret fails
chmod 0644 "$A/secrets/hermes-dashboard.token"
run_p "world-readable hermes token fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
chmod 0400 "$A/secrets/hermes-dashboard.token"

# 3. Missing /srv/noevia-home tmpfs uid/gid fails
printf 'services:\n  web:\n    read_only: true\n' > "$C/docker-compose.yml"
run_p "missing /srv/noevia-home tmpfs fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
printf 'services:\n  web:\n    tmpfs:\n      - /srv/noevia-home:size=67108864,uid=%s,gid=%s,mode=0700\n' "$MY_UID" "$MY_GID" > "$C/docker-compose.yml"

# 4. Code mode enabled without web-code-root.override.yml (--root) fails, with --root passes
printf 'NOEVIA_FEATURE_CODE_HARNESS=true\n' > "$A/config/.env"
run_p "Code mode without web-code-root override fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
printf 'services:\n  web:\n    user: "0:0"\n    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]\n' > "$C/docker-compose.override.yml"
run_p "Code mode with web-code-root override passes" 0 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
rm -f "$C/docker-compose.override.yml"
printf 'NOEVIA_FEATURE_CODE_HARNESS=false\n' > "$A/config/.env"

# 5. Missing explicit --conf fails closed (64)
run_p "missing explicit --conf fails closed" 64 bash "$PREP" check --conf "$T/missing.conf"

echo "test-prep-web-nonroot: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
