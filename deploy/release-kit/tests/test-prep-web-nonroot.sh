#!/bin/bash
# Tests deploy/release-kit/prep-web-nonroot.sh (#4317 H1/H2/M1/L2) using a synthetic temp tree only.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
KIT=$(cd -- "$HERE/.." && pwd)
PREP="$KIT/prep-web-nonroot.sh"

T=$(mktemp -d)
trap 'chmod -R u+rwx "$T" 2>/dev/null || true; rm -rf "$T"' EXIT

A="$T/appdata"
C="$T/compose"
O="$T/offsite"
mkdir -p "$A/config" "$A/state/web" "$A/state/diary" "$A/secrets" "$C" "$O"

MY_UID=$(id -u)
MY_GID=$(id -g)

write_good_compose() {
  cat > "$C/docker-compose.yml" <<YAML
services:
  web:
    tmpfs:
      - /srv/noevia-home:size=67108864,uid=${MY_UID},gid=${MY_GID},mode=0700
  web-init:
    user: "0:0"
YAML
}

printf 'NOEVIA_FEATURE_CODE_HARNESS=false\n' > "$A/config/.env"
write_good_compose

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

# 2. H1: valid --conf honors APPDATA, COMPOSE_DIR, and NOEVIA_WEB_UID
cat > "$T/valid.conf" <<CONF
APPDATA=$A
COMPOSE_DIR=$C
NOEVIA_WEB_UID=$MY_UID
CONF
run_p "H1: --conf honors APPDATA/COMPOSE_DIR/NOEVIA_WEB_UID" 0 bash "$PREP" check --conf "$T/valid.conf" --offsite "$O" --gid "$MY_GID"

# 3. M1: missing compose files fails closed
EMPTY_C="$T/empty-compose"
mkdir -p "$EMPTY_C"
run_p "M1: missing compose files fails closed" 1 bash "$PREP" check --appdata "$A" --compose-dir "$EMPTY_C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"

# 4. M1: missing web-init service fails
printf 'services:\n  web:\n    tmpfs:\n      - /srv/noevia-home:size=67108864,uid=%s,gid=%s,mode=0700\n' "$MY_UID" "$MY_GID" > "$C/docker-compose.yml"
run_p "M1: missing web-init service fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"

# 5. M1: commented tmpfs or prefix-mismatched uid (uid=100010) fails
printf 'services:\n  web:\n    tmpfs:\n      # - /srv/noevia-home:size=67108864,uid=%s,gid=%s,mode=0700\n      - /srv/noevia-home:size=67108864,uid=%s0,gid=%s,mode=0700\n  web-init:\n    user: "0:0"\n' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" > "$C/docker-compose.yml"
run_p "M1: commented or prefix-mismatched tmpfs uid fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
write_good_compose

# 6. M1: Code mode detection matches web-supervisor.sh (on via .env/endpoint/compose, unknown when unset)
printf '' > "$A/config/.env"
run_p "M1: unset Code mode without override fails (unknown)" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
printf 'CODE_HARNESS_ENDPOINT=code-sandbox:8030\n' > "$A/config/.env"
run_p "M1: CODE_HARNESS_ENDPOINT without override fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
printf 'export NOEVIA_FEATURE_CODE_HARNESS="On"\n' > "$A/config/.env"
run_p "M1: export NOEVIA_FEATURE_CODE_HARNESS=On without override fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
printf 'services:\n  web:\n    user: "0:0"\n    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]\n' > "$C/docker-compose.override.yml"
run_p "M1: Code mode with web-code-root override passes" 0 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
rm -f "$C/docker-compose.override.yml"
printf 'NOEVIA_FEATURE_CODE_HARNESS=false\n' > "$A/config/.env"

# 7. M1 & L2: world-readable secret, POSIX owner-bit precedence (0070), symlink refusal, tick-executor.token, untraversable state/diary
chmod 0644 "$A/secrets/hermes-dashboard.token"
run_p "world-readable hermes token fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
chmod 0070 "$A/secrets/hermes-dashboard.token"
run_p "L2: owner-bit precedence rejects 0070 owned by target uid" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
chmod 0400 "$A/secrets/hermes-dashboard.token"

# Symlink secret refused
mv "$A/secrets/n8n-owner-login.json" "$T/real-n8n.json"
ln -s "$T/real-n8n.json" "$A/secrets/n8n-owner-login.json"
run_p "M1: symlink secret refused" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
rm -f "$A/secrets/n8n-owner-login.json"
mv "$T/real-n8n.json" "$A/secrets/n8n-owner-login.json"

# tick-executor.token requires owner 0 + group want_gid + non-world-readable
touch "$A/secrets/tick-executor.token"
chmod 0640 "$A/secrets/tick-executor.token"
if [ "$MY_UID" -ne 0 ]; then
  run_p "M1: tick-executor.token owned by non-zero uid fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
fi
chmod 0644 "$A/secrets/tick-executor.token"
run_p "M1: world-readable tick-executor.token fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
rm -f "$A/secrets/tick-executor.token"

# Untraversable state/diary fails (metadata-only stat)
chmod 0000 "$A/state/diary"
run_p "M1: untraversable state/diary fails" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
chmod 0750 "$A/state/diary"

# 8. M1: apply mode fixes mode on a clean synthetic tree (using a stubbed chown if unprivileged)
mkdir -p "$T/bin"
cat > "$T/bin/chown" <<'CHOWNSTUB'
#!/bin/bash
# Unprivileged test stub: allow chown -h when target is inside $T without needing CAP_CHOWN
exit 0
CHOWNSTUB
chmod +x "$T/bin/chown"
chmod 0644 "$A/secrets/hermes-dashboard.token"
run_p "M1: apply fixes world-readable secret mode" 0 env PATH="$T/bin:$PATH" bash "$PREP" apply --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"
run_p "M1: check passes after apply" 0 bash "$PREP" check --appdata "$A" --compose-dir "$C" --offsite "$O" --uid "$MY_UID" --gid "$MY_GID"

# 9. Missing explicit --conf fails closed (64)
run_p "missing explicit --conf fails closed" 64 bash "$PREP" check --conf "$T/missing.conf"

echo "test-prep-web-nonroot: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
