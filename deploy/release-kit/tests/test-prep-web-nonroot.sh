#!/bin/bash
# Tests deploy/release-kit/prep-web-nonroot.sh (#4317 Phase 2: check, plan, apply, reduced-root)
# using a synthetic temp tree only (zero hardcoded host paths, zero prod touches).
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
KIT=$(cd -- "$HERE/.." && pwd)
PREP="$KIT/prep-web-nonroot.sh"

T=$(mktemp -d)
trap 'chmod -R u+rwx "$T" 2>/dev/null || true; rm -rf "$T"' EXIT

A="$T/appdata"
C="$T/compose"
O="$T/custom-offsite"
EG="$T/egress-control"
mkdir -p "$A/config" "$A/state/web/users/u1" "$A/state/diary" "$C" "$O" "$EG/issuer"

MY_UID=$(id -u)
MY_GID=$(id -g)

# Live-style layout: secrets under config/, custom offsite dir, egress control dir, stat-only state/diary
touch "$A/state/web/app.db" "$A/state/web/users/u1/data.json"
touch "$A/config/offsite-backup.key" "$A/config/hermes-dashboard.token" "$A/config/n8n-owner-login.json" "$A/config/tick-executor.token"
touch "$EG/current.key" "$EG/issuer/state.json"
chmod 0600 "$A/config/offsite-backup.key" "$A/config/hermes-dashboard.token" "$A/config/n8n-owner-login.json"
chmod 0640 "$A/config/tick-executor.token"
chmod 0700 "$A/state/web" "$A/state/web/users" "$A/state/web/users/u1" "$O" "$EG/issuer"
chmod 0750 "$A/state/diary" "$EG"
chmod 0440 "$EG/current.key"

cat > "$A/config/.env" <<ENV
NOEVIA_FEATURE_CODE_HARNESS=false
CODE_EGRESS_KEY_UID=0
CODE_EGRESS_KEY_GID=1006
CLI_RUNNER_PEER_UID=0
NOEVIA_WEB_UID=0
OFFSITE_HOST_DIR=$O
ENV

write_compose_unpriv() {
  cat > "$C/docker-compose.yml" <<YAML
services:
  web:
    volumes:
      - $A/state/web:/app/server/ui-data
      - \${OFFSITE_HOST_DIR}:/offsite
      - $A/config/offsite-backup.key:/run/offsite/backup.key:ro
      - $A/state/diary:/backup-src/diary:ro
      - $A/config/hermes-dashboard.token:/run/hermes/dashboard.token:ro
      - $A/config/n8n-owner-login.json:/run/n8n/owner-login.json:ro
      - $A/config/tick-executor.token:/run/tick-executor-secrets/token:ro
      - type: bind
        source: $EG
        target: /run/noevia-egress-control
    tmpfs:
      - /srv/noevia-home:size=67108864,uid=${MY_UID},gid=${MY_GID},mode=0700
  web-init:
    user: "0:0"
YAML
}
write_compose_unpriv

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

# 1. Requires APPDATA + COMPOSE_DIR (no hardcoded defaults)
run_p "refuses without kit.conf or --appdata/--compose-dir" 64 bash "$PREP" check

# 2. plan subcommand discovers all live paths (including config/ secrets, custom offsite, nested state/web, egress) and writes restore manifest
PLAN="$T/plan.tsv"
RESTORE="$T/restore.tsv"
plan_out=$(bash "$PREP" plan --appdata "$A" --compose-dir "$C" --uid 10001 --gid 10001 --plan-out "$PLAN" --restore-out "$RESTORE")
if grep -q "state_web=" <<<"$plan_out" \
   && grep -q "$A/state/web/users/u1/data.json" "$PLAN" \
   && grep -q "$O" "$PLAN" \
   && grep -q "$A/config/offsite-backup.key" "$PLAN" \
   && grep -q "$A/config/hermes-dashboard.token" "$PLAN" \
   && grep -q "$A/config/n8n-owner-login.json" "$PLAN" \
   && grep -q "$EG/current.key" "$PLAN" \
   && grep -q "$EG/issuer/state.json" "$PLAN" \
   && grep -q "^# DIARY_STAT_ONLY path=$A/state/diary" "$PLAN" \
   && ! grep -q "^CHOWN.*$A/state/diary" "$PLAN" \
   && grep -q "CODE_EGRESS_KEY_UID=0->10001" "$PLAN" \
   && grep -q "CLI_RUNNER_PEER_UID=0->10001" "$PLAN" \
   && grep -q "NOEVIA_WEB_UID=0->10001" "$PLAN" \
   && grep -q "^# prep-web-nonroot restore manifest plan_sha256=" "$RESTORE"; then
  echo "ok - plan discovers nested state/web, custom offsite, config/ secrets, egress, env UIDs, restore manifest, and keeps state/diary stat-only"
  PASS=$((PASS + 1))
else
  echo "FAIL - plan output missing expected entries" >&2
  cat "$PLAN" >&2
  FAIL=$((FAIL + 1))
fi

# 3. apply refuses without --plan
run_p "apply refuses without --plan" 64 bash "$PREP" apply

# 4. apply rejects Diary path in a tampered plan
printf 'CHOWN\tstate_web\t0:0\t0700\t10001:10001\t0700\t%s\n' "$A/state/diary" > "$T/bad-diary.plan"
run_p "apply refuses any Diary path in plan" 1 bash "$PREP" apply --plan "$T/bad-diary.plan"

# 5. apply consumes generated plan cleanly (with stubbed chown for unprivileged test user) and detects drift
mkdir -p "$T/bin"
printf '#!/bin/bash\nexit 0\n' > "$T/bin/chown"
chmod +x "$T/bin/chown"
# Generate a plan targeting MY_UID:MY_GID where hermes token mode changes 0600 -> 0440
P2="$T/plan2.tsv"
R2="$T/restore2.tsv"
chmod 0644 "$A/config/hermes-dashboard.token"
bash "$PREP" plan --appdata "$A" --compose-dir "$C" --uid "$MY_UID" --gid "$MY_GID" --plan-out "$P2" --restore-out "$R2" >/dev/null
# Keep only the hermes token row for a focused apply test (avoid tick-executor owner=0 when unprivileged)
grep -E '^(#|CHOWN_CHMOD	hermes_dashboard_token)' "$P2" > "$T/hermes.plan"
run_p "apply executes valid plan row" 0 env PATH="$T/bin:$PATH" bash "$PREP" apply --plan "$T/hermes.plan"
# Re-applying the same plan fails closed on drift (mode is now 0440, not 0644)
run_p "apply fails closed on plan drift" 1 env PATH="$T/bin:$PATH" bash "$PREP" apply --plan "$T/hermes.plan"

# 6. Explicit reduced-root mode check (Code mode on)
printf 'NOEVIA_FEATURE_CODE_HARNESS=true\n' > "$A/config/.env"
run_p "unprivileged check refuses when Code mode is on" 1 bash "$PREP" check --appdata "$A" --compose-dir "$C" --uid "$MY_UID" --gid "$MY_GID"
run_p "reduced-root check fails without web-code-root override" 1 bash "$PREP" check --mode reduced-root --appdata "$A" --compose-dir "$C"
cat > "$C/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
YAML
run_p "reduced-root check passes with full web-code-root override" 0 bash "$PREP" check --mode reduced-root --appdata "$A" --compose-dir "$C"

# 7. --conf honors APPDATA, COMPOSE_DIR, and WEB_HARDENING_MODE=reduced-root
cat > "$T/kit.conf" <<CONF
APPDATA=$A
COMPOSE_DIR=$C
NOEVIA_WEB_UID=10001
WEB_HARDENING_MODE=reduced-root
CONF
run_p "check honors --conf APPDATA/COMPOSE_DIR/WEB_HARDENING_MODE=reduced-root" 0 bash "$PREP" check --conf "$T/kit.conf"

echo "test-prep-web-nonroot: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
