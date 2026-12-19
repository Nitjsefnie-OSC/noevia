#!/bin/bash
# Tests deploy/release-kit/prep-web-nonroot.sh (#4317 Phase 1 + Phase 2 r2) using a synthetic temp tree only.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
PREP="$HERE/../prep-web-nonroot.sh"

PASS=0; FAIL=0
run_t() {
  local desc="$1" want_rc="$2"; shift 2
  local out rc=0
  out="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -eq "$want_rc" ]; then
    PASS=$((PASS + 1))
  else
    echo "FAIL - $desc (got rc=$rc, want $want_rc): $out" >&2
    FAIL=$((FAIL + 1))
  fi
}

T="$(mktemp -d)"
trap 'chmod -R u+rwx "$T" 2>/dev/null || true; rm -rf "$T"' EXIT

MY_UID="$(id -u)"
MY_GID="$(id -g)"

# Helper to create a clean synthetic fixture matching real compose structure
make_fixture() {
  local base="$1"
  rm -rf "$base"
  mkdir -p "$base/appdata/config" "$base/appdata/state/web/sub" "$base/appdata/state/diary" \
           "$base/offsite/snapshots" "$base/compose" "$base/egress/issuer"
  printf 'NOEVIA_FEATURE_CODE_HARNESS=false\nCOWORK_STATE_DIR=%s/appdata/state\nCODE_EGRESS_CONTROL_KEY_DIR=%s/egress\nCODE_EGRESS_KEY_GID=%s\n' \
    "$base" "$base" "$MY_GID" > "$base/appdata/config/.env"
  printf 'ok\n' > "$base/appdata/state/web/sub/item.json"
  printf 'SYNTHETIC_DIARY_SENTINEL\n' > "$base/appdata/state/diary/entry.txt"
  printf 'config-data\n' > "$base/offsite/config"
  printf 'snap-data\n' > "$base/offsite/snapshots/s1.json"
  printf 'mirror-meta\n' > "$base/offsite/.mirror-status.json"
  printf 'tmp-meta\n' > "$base/offsite/.tmp-upload"
  printf 'key-data\n' > "$base/appdata/config/offsite-backup.key"
  printf 'tok-data\n' > "$base/appdata/config/hermes-dashboard.token"
  printf 'login-data\n' > "$base/appdata/config/n8n-owner-login.json"
  printf 'egress-key\n' > "$base/egress/current.key"
  printf 'issuer-data\n' > "$base/egress/issuer/state.json"
  chmod 0700 "$base/appdata/state/web" "$base/appdata/state/web/sub" "$base/offsite" "$base/offsite/snapshots" "$base/egress/issuer"
  chmod 0750 "$base/egress"
  chmod 0640 "$base/appdata/config/offsite-backup.key" "$base/appdata/config/hermes-dashboard.token" "$base/appdata/config/n8n-owner-login.json"
  chmod 0440 "$base/egress/current.key"
  chmod 0755 "$base/appdata/state/diary"

  # Base compose using real nested ${COWORK_WEB_STORAGE:-${COWORK_STATE_DIR:-./state}/web} syntax (H1)
  cat > "$base/compose/docker-compose.yml" <<YAML
services:
  web-init:
    image: busybox
  web:
    image: cowork-web:test
    tmpfs:
      - /srv/noevia-home:size=64m,uid=${MY_UID},gid=${MY_GID},mode=0700
    volumes:
      - \${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}:/app/server/ui-data
      - ${base}/offsite:/offsite
      - ${base}/appdata/config/offsite-backup.key:/run/offsite/backup.key:ro
      - ${base}/appdata/config/hermes-dashboard.token:/run/hermes/dashboard.token:ro
      - ${base}/appdata/config/n8n-owner-login.json:/run/n8n/owner-login.json:ro
      - ${base}/appdata/state/diary:/backup-src/diary:ro
      - ${base}/egress:/run/noevia-egress-control
YAML
}

# ==============================================================================
# PART 1: Restored #4318 regression tests (H4)
# ==============================================================================
F1="$T/f1"
make_fixture "$F1"

# 1. Clean unprivileged layout passes
run_t "4318#1: clean unprivileged check passes" 0 \
  bash "$PREP" check --appdata "$F1/appdata" --compose-dir "$F1/compose" --uid "$MY_UID" --gid "$MY_GID"

# 2. Valid --conf honors APPDATA, COMPOSE_DIR, and NOEVIA_WEB_UID
cat > "$F1/kit.conf" <<CONF
APPDATA=$F1/appdata
COMPOSE_DIR=$F1/compose
NOEVIA_WEB_UID=$MY_UID
CONF
run_t "4318#2: valid --conf honors APPDATA, COMPOSE_DIR, NOEVIA_WEB_UID" 0 \
  env NOEVIA_WEB_GID="$MY_GID" bash "$PREP" check --conf "$F1/kit.conf"

# 3. Missing explicit --conf fails closed (64)
run_t "4318#3: missing explicit --conf fails closed (64)" 64 \
  bash "$PREP" check --conf "$F1/does-not-exist.conf"

# 4. Missing appdata/compose-dir fails closed (64)
run_t "4318#4: missing appdata/compose-dir fails closed (64)" 64 \
  bash "$PREP" check --appdata "$F1/appdata"

# 5. Missing compose files fails closed (1)
mkdir -p "$T/empty-compose"
run_t "4318#5: missing compose files fails closed" 1 \
  bash "$PREP" check --appdata "$F1/appdata" --compose-dir "$T/empty-compose" --uid "$MY_UID" --gid "$MY_GID"

# 6. Missing web-init service fails
F_NOINIT="$T/f_noinit"; make_fixture "$F_NOINIT"
sed -i '/web-init:/,+1d' "$F_NOINIT/compose/docker-compose.yml"
run_t "4318#6: missing web-init service fails" 1 \
  bash "$PREP" check --appdata "$F_NOINIT/appdata" --compose-dir "$F_NOINIT/compose" --uid "$MY_UID" --gid "$MY_GID"

# 7. Commented tmpfs fails
F_CTMP="$T/f_ctmp"; make_fixture "$F_CTMP"
sed -i 's|- /srv/noevia-home|# - /srv/noevia-home|' "$F_CTMP/compose/docker-compose.yml"
run_t "4318#7: commented /srv/noevia-home tmpfs fails" 1 \
  bash "$PREP" check --appdata "$F_CTMP/appdata" --compose-dir "$F_CTMP/compose" --uid "$MY_UID" --gid "$MY_GID"

# 8. Prefix-mismatched tmpfs uid (uid=${MY_UID}0) fails
F_PTMP="$T/f_ptmp"; make_fixture "$F_PTMP"
sed -i "s|uid=${MY_UID},|uid=${MY_UID}0,|" "$F_PTMP/compose/docker-compose.yml"
run_t "4318#8: prefix-mismatched tmpfs uid fails" 1 \
  bash "$PREP" check --appdata "$F_PTMP/appdata" --compose-dir "$F_PTMP/compose" --uid "$MY_UID" --gid "$MY_GID"

# 9-12. Code mode detection (on via .env, export "On", CODE_HARNESS_ENDPOINT, unknown when unset)
F_CM="$T/f_cm"; make_fixture "$F_CM"
sed -i 's/NOEVIA_FEATURE_CODE_HARNESS=false/NOEVIA_FEATURE_CODE_HARNESS=true/' "$F_CM/appdata/config/.env"
run_t "4318#9: code_mode=on via .env fails in unprivileged mode" 1 \
  bash "$PREP" check --appdata "$F_CM/appdata" --compose-dir "$F_CM/compose" --uid "$MY_UID" --gid "$MY_GID"

sed -i 's/NOEVIA_FEATURE_CODE_HARNESS=true/export NOEVIA_FEATURE_CODE_HARNESS="On"/' "$F_CM/appdata/config/.env"
run_t "4318#10: code_mode=on via export quoted On fails" 1 \
  bash "$PREP" check --appdata "$F_CM/appdata" --compose-dir "$F_CM/compose" --uid "$MY_UID" --gid "$MY_GID"

sed -i '/NOEVIA_FEATURE_CODE_HARNESS/d' "$F_CM/appdata/config/.env"
run_t "4318#11: code_mode=unknown (unset) fails closed" 1 \
  bash "$PREP" check --appdata "$F_CM/appdata" --compose-dir "$F_CM/compose" --uid "$MY_UID" --gid "$MY_GID"

printf 'CODE_HARNESS_ENDPOINT=http://127.0.0.1:9999\n' >> "$F_CM/appdata/config/.env"
run_t "4318#12: code_mode=on via CODE_HARNESS_ENDPOINT fails" 1 \
  bash "$PREP" check --appdata "$F_CM/appdata" --compose-dir "$F_CM/compose" --uid "$MY_UID" --gid "$MY_GID"

# 13-17. Secret & Diary checks (world-readable, POSIX 0070 owner-bit, symlink secret, tick-executor.token, untraversable diary)
F_SEC="$T/f_sec"; make_fixture "$F_SEC"
chmod 0644 "$F_SEC/appdata/config/offsite-backup.key"
run_t "4318#13: world-readable secret (0644) fails" 1 \
  bash "$PREP" check --appdata "$F_SEC/appdata" --compose-dir "$F_SEC/compose" --uid "$MY_UID" --gid "$MY_GID"

chmod 0070 "$F_SEC/appdata/config/offsite-backup.key"
run_t "4318#14: POSIX owner-bit precedence (0070 owned by want_uid) fails" 1 \
  bash "$PREP" check --appdata "$F_SEC/appdata" --compose-dir "$F_SEC/compose" --uid "$MY_UID" --gid "$MY_GID"
chmod 0640 "$F_SEC/appdata/config/offsite-backup.key"

rm -f "$F_SEC/appdata/config/hermes-dashboard.token"
ln -s "$F_SEC/appdata/config/offsite-backup.key" "$F_SEC/appdata/config/hermes-dashboard.token"
run_t "4318#15: symlink secret refused" 1 \
  bash "$PREP" check --appdata "$F_SEC/appdata" --compose-dir "$F_SEC/compose" --uid "$MY_UID" --gid "$MY_GID"
rm -f "$F_SEC/appdata/config/hermes-dashboard.token"
printf 'tok\n' > "$F_SEC/appdata/config/hermes-dashboard.token"; chmod 0640 "$F_SEC/appdata/config/hermes-dashboard.token"

# tick-executor.token requires owner=0 + group=want_gid (so non-0 owner fails)
printf 'tick-tok\n' > "$F_SEC/appdata/config/tick-executor.token"; chmod 0640 "$F_SEC/appdata/config/tick-executor.token"
printf '      - %s/appdata/config/tick-executor.token:/run/tick-executor-secrets/token:ro\n' "$F_SEC" >> "$F_SEC/compose/docker-compose.yml"
if [ "$MY_UID" -ne 0 ]; then
  run_t "4318#16: tick-executor.token requires owner=0 (non-root owner fails)" 1 \
    bash "$PREP" check --appdata "$F_SEC/appdata" --compose-dir "$F_SEC/compose" --uid "$MY_UID" --gid "$MY_GID"
else
  PASS=$((PASS + 1))
fi
sed -i '/tick-executor-secrets/d' "$F_SEC/compose/docker-compose.yml"

chmod 0000 "$F_SEC/appdata/state/diary"
run_t "4318#17: untraversable state/diary fails (metadata-only stat)" 1 \
  bash "$PREP" check --appdata "$F_SEC/appdata" --compose-dir "$F_SEC/compose" --uid "$MY_UID" --gid "$MY_GID"
chmod 0755 "$F_SEC/appdata/state/diary"

# ==============================================================================
# PART 2: H1 — Nested compose interpolation & Diary-seal hard guard
# ==============================================================================
F_H1="$T/f_h1"; make_fixture "$F_H1"
plan_h1="$T/plan_h1.tsv"
restore_h1="$T/restore_h1.tsv"
run_t "H1: plan with nested \${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web} succeeds" 0 \
  bash "$PREP" plan --appdata "$F_H1/appdata" --compose-dir "$F_H1/compose" --uid 10001 --gid 10001 --plan-out "$plan_h1" --restore-out "$restore_h1"

if grep -q "SYNTHETIC_DIARY" "$plan_h1" "$restore_h1" || grep -v "^#" "$plan_h1" | grep -q "state/diary" || grep -v "^#" "$restore_h1" | grep -q "state/diary"; then
  echo "FAIL - H1: Diary path leaked into plan or restore manifest!" >&2
  FAIL=$((FAIL + 1))
else
  PASS=$((PASS + 1))
fi
if grep -q "state/web/sub/item.json" "$plan_h1"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - H1: nested expression did not resolve to state/web/sub/item.json" >&2
  FAIL=$((FAIL + 1))
fi

# Hard Diary-ancestor guard: if compose mounts state/ (parent of state/diary) as ui-data, refuse!
F_H1_BAD="$T/f_h1_bad"; make_fixture "$F_H1_BAD"
sed -i 's|:/app/server/ui-data||' "$F_H1_BAD/compose/docker-compose.yml"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}|${F_H1_BAD}/appdata/state:/app/server/ui-data|" "$F_H1_BAD/compose/docker-compose.yml"
run_t "H1: plan refuses walking parent of state/diary" 1 \
  bash "$PREP" plan --appdata "$F_H1_BAD/appdata" --compose-dir "$F_H1_BAD/compose" --uid 10001 --gid 10001
run_t "H1: check refuses walking parent of state/diary" 1 \
  bash "$PREP" check --appdata "$F_H1_BAD/appdata" --compose-dir "$F_H1_BAD/compose" --uid "$MY_UID" --gid "$MY_GID"

# Unresolved required var ${MISSING_REQ:?must set} fails closed
F_H1_UNRES="$T/f_h1_unres"; make_fixture "$F_H1_UNRES"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}|\${MISSING_REQ:?must_set}/web|" "$F_H1_UNRES/compose/docker-compose.yml"
run_t "H1: unresolved \${VAR:?msg} fails closed" 1 \
  bash "$PREP" plan --appdata "$F_H1_UNRES/appdata" --compose-dir "$F_H1_UNRES/compose" --uid 10001 --gid 10001

# ==============================================================================
# PART 3: H2 & M1 — Two-phase apply, SHA verification, symlink/path guards, restore subcommand
# ==============================================================================
F_APP="$T/f_app"; make_fixture "$F_APP"
chmod 0644 "$F_APP/appdata/config/offsite-backup.key"
chmod 0644 "$F_APP/appdata/config/hermes-dashboard.token"

# Build a stub chown in PATH so unprivileged tests can exercise real apply + restore end-to-end
STUB_BIN="$T/stub_bin"
mkdir -p "$STUB_BIN"
cat > "$STUB_BIN/chown" <<'SH'
#!/bin/bash
# Unprivileged test stub: allow chown -h inside temp tree without CAP_CHOWN
exit 0
SH
chmod +x "$STUB_BIN/chown"

# Craft a 2-row plan + matching restore manifest for real mode changes (using MY_UID:MY_GID so stat matches!)
P_TWO="$T/two.plan.tsv"
R_TWO="$T/two.restore.tsv"
cat > "$P_TWO" <<TSV
# prep-web-nonroot plan hardening_mode=unprivileged target=${MY_UID}:${MY_GID} code_mode=off total_changes=2
CHOWN_CHMOD	offsite_backup_key	${MY_UID}:${MY_GID}	0644	${MY_UID}:${MY_GID}	0440	${F_APP}/appdata/config/offsite-backup.key
CHOWN_CHMOD	hermes_dashboard_token	${MY_UID}:${MY_GID}	0644	${MY_UID}:${MY_GID}	0440	${F_APP}/appdata/config/hermes-dashboard.token
TSV
P_TWO_SHA="$(sha256sum "$P_TWO" | awk '{print $1}')"
cat > "$R_TWO" <<TSV
# prep-web-nonroot restore manifest plan_sha256=${P_TWO_SHA} total_entries=2
RESTORE	${MY_UID}:${MY_GID}	0644	${MY_UID}:${MY_GID}	0440	${F_APP}/appdata/config/offsite-backup.key
RESTORE	${MY_UID}:${MY_GID}	0644	${MY_UID}:${MY_GID}	0440	${F_APP}/appdata/config/hermes-dashboard.token
TSV
R_TWO_SHA="$(sha256sum "$R_TWO" | awk '{print $1}')"

# Missing SHA / restore / allow-root fail with 64
run_t "H2/M1: apply requires --plan-sha256 (64)" 64 \
  bash "$PREP" apply --plan "$P_TWO" --restore "$R_TWO" --allow-root "$F_APP/appdata"
run_t "H2/M1: apply requires --restore (64)" 64 \
  bash "$PREP" apply --plan "$P_TWO" --plan-sha256 "$P_TWO_SHA" --allow-root "$F_APP/appdata"
run_t "H2/M1: apply requires --allow-root (64)" 64 \
  bash "$PREP" apply --plan "$P_TWO" --plan-sha256 "$P_TWO_SHA" --restore "$R_TWO"
run_t "H2: apply rejects wrong --plan-sha256" 1 \
  bash "$PREP" apply --plan "$P_TWO" --plan-sha256 "0000000000000000000000000000000000000000000000000000000000000000" --restore "$R_TWO" --allow-root "$F_APP/appdata"
run_t "H2: apply rejects path outside --allow-root" 1 \
  bash "$PREP" apply --plan "$P_TWO" --plan-sha256 "$P_TWO_SHA" --restore "$R_TWO" --allow-root "$F_APP/offsite"

# Two-phase atomicity: drift on row 2 must NOT mutate row 1!
chmod 0600 "$F_APP/appdata/config/hermes-dashboard.token"
run_t "H2: two-phase apply aborts on row-2 drift" 1 \
  env PATH="$STUB_BIN:$PATH" bash "$PREP" apply --plan "$P_TWO" --plan-sha256 "$P_TWO_SHA" --restore "$R_TWO" --allow-root "$F_APP/appdata"
m1="$(stat -c '%04a' "$F_APP/appdata/config/offsite-backup.key")"
if [ "$m1" = "0644" ]; then PASS=$((PASS + 1)); else echo "FAIL - H2: row 1 mutated on row 2 drift (got $m1)" >&2; FAIL=$((FAIL + 1)); fi

# Restore row 2 mode to 0644 -> apply succeeds -> check passes -> restore rolls back to 0644!
chmod 0644 "$F_APP/appdata/config/hermes-dashboard.token"
run_t "4318#18 & M1: two-phase apply succeeds with valid SHA + restore manifest + allow-root" 0 \
  env PATH="$STUB_BIN:$PATH" bash "$PREP" apply --plan "$P_TWO" --plan-sha256 "$P_TWO_SHA" --restore "$R_TWO" --allow-root "$F_APP/appdata"
m1="$(stat -c '%04a' "$F_APP/appdata/config/offsite-backup.key")"
m2="$(stat -c '%04a' "$F_APP/appdata/config/hermes-dashboard.token")"
if [ "$m1" = "0440" ] && [ "$m2" = "0440" ]; then PASS=$((PASS + 1)); else echo "FAIL - apply did not set 0440 ($m1, $m2)" >&2; FAIL=$((FAIL + 1)); fi

run_t "M1: check passes after apply" 0 \
  bash "$PREP" check --appdata "$F_APP/appdata" --compose-dir "$F_APP/compose" --uid "$MY_UID" --gid "$MY_GID"

run_t "M1: restore rejects wrong --restore-sha256" 1 \
  env PATH="$STUB_BIN:$PATH" bash "$PREP" restore --restore "$R_TWO" --restore-sha256 "1111111111111111111111111111111111111111111111111111111111111111" --allow-root "$F_APP/appdata"

run_t "M1: restore rolls back applied changes to 0644" 0 \
  env PATH="$STUB_BIN:$PATH" bash "$PREP" restore --restore "$R_TWO" --restore-sha256 "$R_TWO_SHA" --allow-root "$F_APP/appdata"
m1="$(stat -c '%04a' "$F_APP/appdata/config/offsite-backup.key")"
m2="$(stat -c '%04a' "$F_APP/appdata/config/hermes-dashboard.token")"
if [ "$m1" = "0644" ] && [ "$m2" = "0644" ]; then PASS=$((PASS + 1)); else echo "FAIL - restore did not restore 0644 ($m1, $m2)" >&2; FAIL=$((FAIL + 1)); fi

# restore refuses post-apply drift (now at 0644, restore expects 0440)
run_t "M1: restore refuses post-apply drift" 1 \
  env PATH="$STUB_BIN:$PATH" bash "$PREP" restore --restore "$R_TWO" --restore-sha256 "$R_TWO_SHA" --allow-root "$F_APP/appdata"

# H2 attack-vector suite: parent-dir symlink, trailing-slash symlink, // Diary bypass, /./ Diary bypass, CLI-homes path
helper_apply_bad_path() {
  local desc="$1" bad_p="$2" root_p="$3"
  local bp="$T/bad.plan.tsv" br="$T/bad.restore.tsv" bsha
  printf '# prep-web-nonroot plan\nCHOWN_CHMOD\ttest\t%s:%s\t0644\t%s:%s\t0440\t%s\n' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$bad_p" > "$bp"
  bsha="$(sha256sum "$bp" | awk '{print $1}')"
  printf '# prep-web-nonroot restore manifest plan_sha256=%s total_entries=1\nRESTORE\t%s:%s\t0644\t%s:%s\t0440\t%s\n' "$bsha" "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$bad_p" > "$br"
  run_t "$desc" 1 env PATH="$STUB_BIN:$PATH" bash "$PREP" apply --plan "$bp" --plan-sha256 "$bsha" --restore "$br" --allow-root "$root_p"
}

mkdir -p "$F_APP/realdir" "$F_APP/noevia-diary"
printf 'x\n' > "$F_APP/noevia-diary/secret.txt"; chmod 0644 "$F_APP/noevia-diary/secret.txt"
ln -s "$F_APP/noevia-diary" "$F_APP/appdata/state/web/linkdir"
ln -s "$F_APP/realdir" "$F_APP/appdata/state/web/dirlink"
chmod 0644 "$F_APP/appdata/state/diary/entry.txt"

helper_apply_bad_path "H2: apply refuses parent-directory symlink into diary" "$F_APP/appdata/state/web/linkdir/secret.txt" "$F_APP/appdata"
helper_apply_bad_path "H2: apply refuses trailing-slash symlink" "$F_APP/appdata/state/web/dirlink/" "$F_APP/appdata"
helper_apply_bad_path "H2: apply refuses // Diary bypass" "$F_APP/appdata/state//diary/entry.txt" "$F_APP/appdata"
helper_apply_bad_path "H2: apply refuses /./ Diary bypass" "$F_APP/appdata/state/./diary/entry.txt" "$F_APP/appdata"
helper_apply_bad_path "H2: apply refuses /../ traversal" "$F_APP/appdata/state/web/../diary/entry.txt" "$F_APP/appdata"

# M1: find error fails closed in plan
F_FINDERR="$T/f_finderr"; make_fixture "$F_FINDERR"
mkdir -p "$F_FINDERR/appdata/state/web/locked"
chmod 0000 "$F_FINDERR/appdata/state/web/locked"
if [ "$MY_UID" -ne 0 ]; then
  run_t "M1: plan fails closed when find encounters unreadable dir" 1 \
    bash "$PREP" plan --appdata "$F_FINDERR/appdata" --compose-dir "$F_FINDERR/compose" --uid 10001 --gid 10001
else
  PASS=$((PASS + 1))
fi
chmod 0700 "$F_FINDERR/appdata/state/web/locked"

# ==============================================================================
# PART 4: H3 — check --mode reduced-root scoped strictly to services.web
# ==============================================================================
F_RR="$T/f_rr"; make_fixture "$F_RR"
cat > "$F_RR/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    cap_drop:
      - ALL
    cap_add:
      - CHOWN
      - DAC_OVERRIDE
      - FOWNER
    security_opt:
      - no-new-privileges:true
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
YAML
run_t "H3: check --mode reduced-root passes on valid services.web override" 0 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# Sibling service has reduced-root settings, services.web does NOT -> must FAIL
cat > "$F_RR/compose/docker-compose.override.yml" <<YAML
services:
  other:
    user: "0:0"
    cap_drop:
      - ALL
    cap_add:
      - CHOWN
      - DAC_OVERRIDE
      - FOWNER
    security_opt:
      - no-new-privileges:true
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
  web:
    user: "0:0"
YAML
run_t "H3: check --mode reduced-root fails when hardening is only on sibling service" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# privileged: true on services.web -> must FAIL
cat > "$F_RR/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    privileged: true
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
YAML
run_t "H3: check --mode reduced-root rejects privileged: true on services.web" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# Extra cap_add (SYS_ADMIN) -> must FAIL
cat > "$F_RR/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER, SYS_ADMIN]
    security_opt: [no-new-privileges:true]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
YAML
run_t "H3: check --mode reduced-root rejects extra cap_add (SYS_ADMIN)" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# Unanchored --root bf -> must FAIL
cat > "$F_RR/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "bf"]
YAML
run_t "H3: check --mode reduced-root rejects --root bf" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# no-new-privileges:false -> must FAIL
cat > "$F_RR/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:false]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
YAML
run_t "H3: check --mode reduced-root rejects no-new-privileges:false" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# ==============================================================================
# PART 5: M2 — plan in reduced-root mode emits 0 changes (never re-owns egress issuer)
# ==============================================================================
plan_rr="$T/plan_rr.tsv"
restore_rr="$T/restore_rr.tsv"
run_t "M2: plan --mode reduced-root succeeds" 0 \
  bash "$PREP" plan --mode reduced-root --appdata "$F_H1/appdata" --compose-dir "$F_H1/compose" --uid 10001 --gid 10001 --plan-out "$plan_rr" --restore-out "$restore_rr"
if grep -q "total_changes=0" "$plan_rr" && ! grep -q "^CHOWN" "$plan_rr" && grep -q "total_entries=0" "$restore_rr"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M2: reduced-root plan emitted non-zero changes" >&2
  FAIL=$((FAIL + 1))
fi

# ==============================================================================
# PART 6: M3 — offsite dotfiles excluded, offsite/config required, egress-control checked, unordered long-syntax mounts
# ==============================================================================
if grep -qE "\.mirror-status|\.tmp-upload" "$plan_h1"; then
  echo "FAIL - M3: offsite mirror/tmp dotfiles leaked into plan" >&2
  FAIL=$((FAIL + 1))
else
  PASS=$((PASS + 1))
fi

F_M3="$T/f_m3"; make_fixture "$F_M3"
rm -f "$F_M3/offsite/config"
run_t "M3: plan fails closed when /offsite/config is missing" 1 \
  bash "$PREP" plan --appdata "$F_M3/appdata" --compose-dir "$F_M3/compose" --uid 10001 --gid 10001
run_t "M3: check fails closed when /offsite/config is missing" 1 \
  bash "$PREP" check --appdata "$F_M3/appdata" --compose-dir "$F_M3/compose" --uid "$MY_UID" --gid "$MY_GID"
printf 'config-data\n' > "$F_M3/offsite/config"

# egress-control world-readable key fails unprivileged check
chmod 0644 "$F_M3/egress/current.key"
run_t "M3: unprivileged check fails on world-readable egress current.key" 1 \
  bash "$PREP" check --appdata "$F_M3/appdata" --compose-dir "$F_M3/compose" --uid "$MY_UID" --gid "$MY_GID"
chmod 0440 "$F_M3/egress/current.key"

# Unordered YAML long-syntax bind mount (source: and target: BEFORE type: bind)
F_LONG="$T/f_long"; make_fixture "$F_LONG"
cat > "$F_LONG/compose/docker-compose.yml" <<YAML
services:
  web-init:
    image: busybox
  web:
    image: cowork-web:test
    tmpfs:
      - /srv/noevia-home:size=64m,uid=${MY_UID},gid=${MY_GID},mode=0700
    volumes:
      - source: ${F_LONG}/appdata/state/web
        target: /app/server/ui-data
        type: bind
      - target: /offsite
        source: ${F_LONG}/offsite
        type: bind
YAML
run_t "M3: unordered YAML long-syntax bind mounts (source/target before type: bind) pass check" 0 \
  bash "$PREP" check --appdata "$F_LONG/appdata" --compose-dir "$F_LONG/compose" --uid "$MY_UID" --gid "$MY_GID"

echo "test-prep-web-nonroot: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
