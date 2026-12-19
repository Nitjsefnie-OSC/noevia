#!/bin/bash
# Tests deploy/release-kit/prep-web-nonroot.sh (#4317 Phase 1 + Phase 2 r3 read-only check/plan) using a synthetic temp tree only.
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

run_t_guard() {
  local desc="$1" want_token="$2"; shift 2
  local out rc=0
  out="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -eq 1 ] && grep -qF "$want_token" <<<"$out" && ! grep -q "STUB_FIND_CALLED" <<<"$out"; then
    PASS=$((PASS + 1))
  else
    echo "FAIL - $desc (got rc=$rc, want 1 + '$want_token' without STUB_FIND_CALLED): $out" >&2
    FAIL=$((FAIL + 1))
  fi
}

T="$(mktemp -d)"
trap 'chmod -R u+rwx "$T" 2>/dev/null || true; rm -rf "$T"' EXIT

MY_UID="$(id -u)"
MY_GID="$(id -g)"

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
# PART 1: Restored #4318 regression tests
# ==============================================================================
F1="$T/f1"
make_fixture "$F1"

run_t "4318#1: clean unprivileged check passes" 0 \
  bash "$PREP" check --appdata "$F1/appdata" --compose-dir "$F1/compose" --uid "$MY_UID" --gid "$MY_GID"

cat > "$F1/kit.conf" <<CONF
APPDATA=$F1/appdata
COMPOSE_DIR=$F1/compose
NOEVIA_WEB_UID=$MY_UID
CONF
run_t "4318#2: valid --conf honors APPDATA, COMPOSE_DIR, NOEVIA_WEB_UID" 0 \
  env NOEVIA_WEB_GID="$MY_GID" bash "$PREP" check --conf "$F1/kit.conf"

run_t "4318#3: missing explicit --conf fails closed (64)" 64 \
  bash "$PREP" check --conf "$F1/does-not-exist.conf"

run_t "4318#4: missing appdata/compose-dir fails closed (64)" 64 \
  bash "$PREP" check --appdata "$F1/appdata"

mkdir -p "$T/empty-compose"
run_t "4318#5: missing compose files fails closed" 1 \
  bash "$PREP" check --appdata "$F1/appdata" --compose-dir "$T/empty-compose" --uid "$MY_UID" --gid "$MY_GID"

F_NOINIT="$T/f_noinit"; make_fixture "$F_NOINIT"
sed -i '/web-init:/,+1d' "$F_NOINIT/compose/docker-compose.yml"
run_t "4318#6: missing web-init service fails" 1 \
  bash "$PREP" check --appdata "$F_NOINIT/appdata" --compose-dir "$F_NOINIT/compose" --uid "$MY_UID" --gid "$MY_GID"

F_CTMP="$T/f_ctmp"; make_fixture "$F_CTMP"
sed -i 's|- /srv/noevia-home|# - /srv/noevia-home|' "$F_CTMP/compose/docker-compose.yml"
run_t "4318#7: commented /srv/noevia-home tmpfs fails" 1 \
  bash "$PREP" check --appdata "$F_CTMP/appdata" --compose-dir "$F_CTMP/compose" --uid "$MY_UID" --gid "$MY_GID"

F_PTMP="$T/f_ptmp"; make_fixture "$F_PTMP"
sed -i "s|uid=${MY_UID},|uid=${MY_UID}0,|" "$F_PTMP/compose/docker-compose.yml"
run_t "4318#8: prefix-mismatched tmpfs uid fails" 1 \
  bash "$PREP" check --appdata "$F_PTMP/appdata" --compose-dir "$F_PTMP/compose" --uid "$MY_UID" --gid "$MY_GID"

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

# apply / restore without required args exit 64 in Phase 3
run_t "Phase 3: apply without required args exits 64" 64 bash "$PREP" apply
run_t "Phase 3: restore without required args exits 64" 64 bash "$PREP" restore

# ==============================================================================
# PART 2: H1 — Nested interpolation, Diary-seal, '/', '/var/lib', sibling Diary mounts, relative '..'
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

# H1: symlink --plan-out and --restore-out refused
ln -s "$T/symlink_target_p" "$T/plan_link.tsv"
ln -s "$T/symlink_target_r" "$T/restore_link.tsv"
run_t "H1/M2: plan refuses symlink --plan-out" 1 \
  bash "$PREP" plan --appdata "$F_H1/appdata" --compose-dir "$F_H1/compose" --uid 10001 --gid 10001 --plan-out "$T/plan_link.tsv"
run_t "H1/M2: plan refuses symlink --restore-out" 1 \
  bash "$PREP" plan --appdata "$F_H1/appdata" --compose-dir "$F_H1/compose" --uid 10001 --gid 10001 --restore-out "$T/restore_link.tsv"

# Safe stub find for H1 root-walk refusal tests so a bug can NEVER traverse host /
SAFE_FIND_BIN="$T/safe_find_bin"
mkdir -p "$SAFE_FIND_BIN"
cat > "$SAFE_FIND_BIN/find" <<'SH'
#!/bin/bash
echo "STUB_FIND_CALLED:$*" >&2
exit 99
SH
chmod +x "$SAFE_FIND_BIN/find"

# H1: walk root '/' refused in plan and check
F_ROOT="$T/f_root"; make_fixture "$F_ROOT"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}:/app/server/ui-data|/:/app/server/ui-data|" "$F_ROOT/compose/docker-compose.yml"
run_t_guard "H1: plan refuses walk root /" "system_root_walk_forbidden:state_web:/" \
  env PATH="$SAFE_FIND_BIN:$PATH" bash "$PREP" plan --appdata "$F_ROOT/appdata" --compose-dir "$F_ROOT/compose" --uid 10001 --gid 10001
run_t_guard "H1: check refuses walk root /" "system_root_walk_forbidden:state_web:/" \
  env PATH="$SAFE_FIND_BIN:$PATH" bash "$PREP" check --appdata "$F_ROOT/appdata" --compose-dir "$F_ROOT/compose" --uid "$MY_UID" --gid "$MY_GID"

# H1: walk root '${UNSET_VAR}/' (canonicalizes to '/') refused
F_UNSET_SLASH="$T/f_unset_slash"; make_fixture "$F_UNSET_SLASH"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}:/app/server/ui-data|\${UNSET_VAR:-}/:/app/server/ui-data|" "$F_UNSET_SLASH/compose/docker-compose.yml"
run_t_guard "H1: plan refuses walk root \${UNSET_VAR:-}/ (canonicalizes to /)" "system_root_walk_forbidden:state_web:/" \
  env PATH="$SAFE_FIND_BIN:$PATH" bash "$PREP" plan --appdata "$F_UNSET_SLASH/appdata" --compose-dir "$F_UNSET_SLASH/compose" --uid 10001 --gid 10001

# H1: walk root '/var/lib' (ancestor of /var/lib/noevia-diary) refused
F_VARLIB="$T/f_varlib"; make_fixture "$F_VARLIB"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}:/app/server/ui-data|/var/lib:/app/server/ui-data|" "$F_VARLIB/compose/docker-compose.yml"
run_t_guard "H1: plan refuses walk root /var/lib (ancestor of /var/lib/noevia-diary)" "system_root_walk_forbidden:state_web:/var/lib" \
  env PATH="$SAFE_FIND_BIN:$PATH" bash "$PREP" plan --appdata "$F_VARLIB/appdata" --compose-dir "$F_VARLIB/compose" --uid 10001 --gid 10001
run_t_guard "H1: check refuses walk root /var/lib (ancestor of /var/lib/noevia-diary)" "system_root_walk_forbidden:state_web:/var/lib" \
  env PATH="$SAFE_FIND_BIN:$PATH" bash "$PREP" check --appdata "$F_VARLIB/appdata" --compose-dir "$F_VARLIB/compose" --uid "$MY_UID" --gid "$MY_GID"

# H1: walk root ancestor of Diary mount on a sibling service refused
F_SIBDIARY="$T/f_sibdiary"; make_fixture "$F_SIBDIARY"
mkdir -p "$F_SIBDIARY/custom_parent/custom_diary_store"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}:/app/server/ui-data|${F_SIBDIARY}/custom_parent:/app/server/ui-data|" "$F_SIBDIARY/compose/docker-compose.yml"
cat >> "$F_SIBDIARY/compose/docker-compose.yml" <<YAML
  diary:
    image: diary:test
    volumes:
      - ${F_SIBDIARY}/custom_parent/custom_diary_store:/data/diary:ro
YAML
run_t_guard "H1: plan refuses walk root that is ancestor of sibling service Diary mount" "diary_ancestor_walk_forbidden:state_web" \
  env PATH="$SAFE_FIND_BIN:$PATH" bash "$PREP" plan --appdata "$F_SIBDIARY/appdata" --compose-dir "$F_SIBDIARY/compose" --uid 10001 --gid 10001

# H1: relative '..' path resolves against compose_dir (even when invoked from /tmp) and refuses ancestor of state/diary
F_REL="$T/f_rel"; make_fixture "$F_REL"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}:/app/server/ui-data|../appdata/state:/app/server/ui-data|" "$F_REL/compose/docker-compose.yml"
run_t "H1: relative .. path resolves against compose_dir from /tmp and refuses Diary ancestor" 1 \
  bash -c 'cd /tmp && exec bash "$@"' _ "$PREP" plan --appdata "$F_REL/appdata" --compose-dir "$F_REL/compose" --uid 10001 --gid 10001

# H1: unresolved required var ${MISSING_REQ:?must_set} fails closed
F_H1_UNRES="$T/f_h1_unres"; make_fixture "$F_H1_UNRES"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}|\${MISSING_REQ:?must_set}/web|" "$F_H1_UNRES/compose/docker-compose.yml"
run_t "H1: unresolved \${VAR:?msg} fails closed" 1 \
  bash "$PREP" plan --appdata "$F_H1_UNRES/appdata" --compose-dir "$F_H1_UNRES/compose" --uid 10001 --gid 10001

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
# PART 3: H2 — check --mode reduced-root via merged docker compose config JSON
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
run_t "H2: check --mode reduced-root passes on valid services.web override" 0 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# H2 repro 1: multi-file cap_add merge (base has SYS_ADMIN/SETUID, override has valid 3) -> MUST FAIL
F_RR_MERGE="$T/f_rr_merge"; make_fixture "$F_RR_MERGE"
cat >> "$F_RR_MERGE/compose/docker-compose.yml" <<YAML
    cap_add:
      - SYS_ADMIN
      - SETUID
YAML
cp "$F_RR/compose/docker-compose.override.yml" "$F_RR_MERGE/compose/docker-compose.override.yml"
run_t "H2: multi-file cap_add merge (base SYS_ADMIN/SETUID + override 3 caps) fails closed" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR_MERGE/appdata" --compose-dir "$F_RR_MERGE/compose"

# H2 repro 2: multi-file security_opt merge (base no-new-privileges:false + override :true) -> MUST FAIL
F_RR_SEC="$T/f_rr_sec"; make_fixture "$F_RR_SEC"
cat >> "$F_RR_SEC/compose/docker-compose.yml" <<YAML
    security_opt:
      - no-new-privileges:false
YAML
cp "$F_RR/compose/docker-compose.override.yml" "$F_RR_SEC/compose/docker-compose.override.yml"
run_t "H2: multi-file security_opt merge (base nnp:false + override nnp:true) fails closed" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR_SEC/appdata" --compose-dir "$F_RR_SEC/compose"

# H2 repro 3: top-level YAML anchor x-decoy: &decoy after services.web -> MUST FAIL
F_RR_ANCHOR="$T/f_rr_anchor"; make_fixture "$F_RR_ANCHOR"
cat > "$F_RR_ANCHOR/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
x-decoy: &decoy
  cap_drop: [ALL]
  cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
  security_opt: [no-new-privileges:true]
  command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
YAML
run_t "H2: top-level YAML anchor x-decoy cannot satisfy services.web" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR_ANCHOR/appdata" --compose-dir "$F_RR_ANCHOR/compose"

# H2 repro 4: privileged: yes (YAML 1.1 boolean) -> MUST FAIL
cat > "$F_RR/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    privileged: yes
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
YAML
run_t "H2: check --mode reduced-root rejects privileged: yes" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# Sibling service isolation
cat > "$F_RR/compose/docker-compose.override.yml" <<YAML
services:
  other:
    image: busybox
    user: "0:0"
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
  web:
    user: "0:0"
YAML
run_t "H2: check --mode reduced-root fails when hardening is only on sibling service" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# Unanchored --root bf -> MUST FAIL
cat > "$F_RR/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "bf"]
YAML
run_t "H2: check --mode reduced-root rejects --root bf" 1 \
  bash "$PREP" check --mode reduced-root --appdata "$F_RR/appdata" --compose-dir "$F_RR/compose"

# ==============================================================================
# PART 4: M2 (reduced-root plan=0) & M3 (offsite dotfiles/config, egress, long mounts)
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

chmod 0644 "$F_M3/egress/current.key"
run_t "M3: unprivileged check fails on world-readable egress current.key" 1 \
  bash "$PREP" check --appdata "$F_M3/appdata" --compose-dir "$F_M3/compose" --uid "$MY_UID" --gid "$MY_GID"
chmod 0440 "$F_M3/egress/current.key"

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
run_t "M3: unordered YAML long-syntax bind mounts pass check" 0 \
  bash "$PREP" check --appdata "$F_LONG/appdata" --compose-dir "$F_LONG/compose" --uid "$MY_UID" --gid "$MY_GID"


# ==============================================================================
# PART 5: #4319 r3 Low findings (L1, L2, L3)
# ==============================================================================
# L1a: Diary detection by service name .key even when source/target omit "diary"
F_L1A="$T/f_l1a"; make_fixture "$F_L1A"
mkdir -p "$F_L1A/custom_parent/journal_store/subdir"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}:/app/server/ui-data|${F_L1A}/custom_parent:/app/server/ui-data|" "$F_L1A/compose/docker-compose.yml"
cat >> "$F_L1A/compose/docker-compose.yml" <<YAML
  diary:
    image: diary:test
    volumes:
      - ${F_L1A}/custom_parent/journal_store:/app/data:ro
YAML
run_t_guard "L1: plan refuses walk root ancestor of service named diary even without diary in path" "diary_ancestor_walk_forbidden:state_web"   env PATH="$SAFE_FIND_BIN:$PATH" bash "$PREP" plan --appdata "$F_L1A/appdata" --compose-dir "$F_L1A/compose" --uid 10001 --gid 10001

# L1b: Diary descendant walk root check (custom-named diary store child)
F_L1B="$T/f_l1b"; make_fixture "$F_L1B"
mkdir -p "$F_L1B/custom_parent/journal_store/subdir"
sed -i "s|\${COWORK_WEB_STORAGE:-\${COWORK_STATE_DIR:-./state}/web}:/app/server/ui-data|${F_L1B}/custom_parent/journal_store/subdir:/app/server/ui-data|" "$F_L1B/compose/docker-compose.yml"
cat >> "$F_L1B/compose/docker-compose.yml" <<YAML
  diary:
    image: diary:test
    volumes:
      - ${F_L1B}/custom_parent/journal_store:/app/data:ro
YAML
run_t_guard "L1: plan refuses walk root that is descendant of custom-named diary mount" "diary_walk_forbidden:state_web"   env PATH="$SAFE_FIND_BIN:$PATH" bash "$PREP" plan --appdata "$F_L1B/appdata" --compose-dir "$F_L1B/compose" --uid 10001 --gid 10001

# L2: case-insensitive no-new-privileges disable values (False, FALSE, 0, f, =0) override base :true -> MUST FAIL
for bad_nnp in "no-new-privileges:False" "no-new-privileges:FALSE" "no-new-privileges:0" "no-new-privileges:f" "no-new-privileges=0"; do
  F_L2="$T/f_l2_$(printf '%s' "$bad_nnp" | tr ':=' '__')"; make_fixture "$F_L2"
  cat >> "$F_L2/compose/docker-compose.yml" <<YAML
    security_opt:
      - no-new-privileges:true
YAML
  cat > "$F_L2/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt:
      - ${bad_nnp}
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
YAML
  run_t "L2: check --mode reduced-root rejects ${bad_nnp} overriding :true" 1     bash "$PREP" check --mode reduced-root --appdata "$F_L2/appdata" --compose-dir "$F_L2/compose"
done

# L2 positive: case-insensitive true values (:TRUE, :1) pass
for good_nnp in "no-new-privileges:TRUE" "no-new-privileges:1"; do
  F_L2G="$T/f_l2g_$(printf '%s' "$good_nnp" | tr ':=' '__')"; make_fixture "$F_L2G"
  cat > "$F_L2G/compose/docker-compose.override.yml" <<YAML
services:
  web:
    user: "0:0"
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt:
      - ${good_nnp}
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
YAML
  run_t "L2: check --mode reduced-root accepts ${good_nnp}" 0     bash "$PREP" check --mode reduced-root --appdata "$F_L2G/appdata" --compose-dir "$F_L2G/compose"
done

# L3: compose config JSON held in memory (no tmp_cfg file created or referenced)
F_L3="$T/f_l3"; make_fixture "$F_L3"
printf 'INFERENCE_API_KEY=SENTINEL_SECRET_L3_99999\n' >> "$F_L3/appdata/config/.env"
cat > "$F_L3/compose/docker-compose.override.yml" <<'YAML'
services:
  web:
    user: "0:0"
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
    environment:
      INFERENCE_API_KEY: "${INFERENCE_API_KEY}"
YAML
L3_TMP="$T/l3_tmp"; mkdir -p "$L3_TMP"
l3_rc=0
l3_out="$(TMPDIR="$L3_TMP" bash "$PREP" check --mode reduced-root --appdata "$F_L3/appdata" --compose-dir "$F_L3/compose" 2>&1)" || l3_rc=$?
if [ "$l3_rc" -eq 0 ] && ! grep -q "SENTINEL_SECRET_L3_99999" <<<"$l3_out" && ! grep -q "tmp_cfg" "$PREP" && [ -z "$(ls -A "$L3_TMP")" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - L3: in-memory compose config check failed (rc=$l3_rc out=$l3_out)" >&2
  FAIL=$((FAIL + 1))
fi


# ==============================================================================
# PART 4: Stage-3 code-worktree-helper parity + peer-UID / egress group_add checks
# ==============================================================================
F_S3="$T/f_stage3_helper"; make_fixture "$F_S3"
sed -i 's/NOEVIA_FEATURE_CODE_HARNESS=false/NOEVIA_FEATURE_CODE_HARNESS=true/' "$F_S3/appdata/config/.env"
mkdir -p "$F_S3/appdata/secrets"
printf 'helper-tok-data\n' > "$F_S3/appdata/secrets/code-worktree-helper.token"
chmod 0440 "$F_S3/appdata/secrets/code-worktree-helper.token"
cat > "$F_S3/compose/docker-compose.override.yml" <<YAML
services:
  code-worktree-helper:
    image: noevia-code-worktree-helper:test
    user: "0:${MY_GID}"
  cli-runner:
    image: cowork-cli-runner:test
    environment:
      CLI_RUNNER_PEER_UID: "0"
  tick-executor:
    image: noevia-tick-executor:test
    environment:
      TICK_EXECUTOR_PEER_UID: "0"
  egress-rs:
    image: cowork-egress-rs:test
    environment:
      CODE_EGRESS_CONTROL_KEY_UID: "0"
  web:
    environment:
      NOEVIA_CODE_WORKTREE_HELPER_SOCKET: /run/code-worktree-helper/helper.sock
      NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: /run/code-worktree-helper-secrets/token
    volumes:
      - ${F_S3}/appdata/secrets/code-worktree-helper.token:/run/code-worktree-helper-secrets/token:ro
YAML

# Plan reads CLI_RUNNER_PEER_UID from cli-runner, TICK_EXECUTOR_PEER_UID from tick-executor, CODE_EGRESS_CONTROL_KEY_UID from egress-rs, and plans helper token
s3_plan="$(bash "$PREP" plan --mode unprivileged --appdata "$F_S3/appdata" --compose-dir "$F_S3/compose" --uid "$MY_UID" --gid "$MY_GID" 2>&1)"
if grep -q "CLI_RUNNER_PEER_UID=0->${MY_UID}" <<<"$s3_plan" \
  && grep -q "TICK_EXECUTOR_PEER_UID=0->${MY_UID}" <<<"$s3_plan" \
  && grep -q "CODE_EGRESS_CONTROL_KEY_UID=0->${MY_UID}" <<<"$s3_plan" \
  && grep -q "code_worktree_helper_token=" <<<"$s3_plan"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 plan peer-UID / helper token headers missing: $s3_plan" >&2
  FAIL=$((FAIL + 1))
fi

# Unprivileged + code_mode=on with helper configured passes code_mode gate (token check expects uid 0 owner, so check error is NOT code_mode)
s3_chk_out="$(bash "$PREP" check --mode unprivileged --appdata "$F_S3/appdata" --compose-dir "$F_S3/compose" --uid "$MY_UID" --gid "$MY_GID" 2>&1 || true)"
if ! grep -q "code_mode:on_requires_explicit_WEB_HARDENING_MODE_reduced_root" <<<"$s3_chk_out"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 check still rejected code_mode=on when worktree helper configured: $s3_chk_out" >&2
  FAIL=$((FAIL + 1))
fi

# Missing code-worktree-helper service still fails closed on code_mode=on
F_S3_NOSVC="$T/f_stage3_nosvc"; make_fixture "$F_S3_NOSVC"
sed -i 's/NOEVIA_FEATURE_CODE_HARNESS=false/NOEVIA_FEATURE_CODE_HARNESS=true/' "$F_S3_NOSVC/appdata/config/.env"
cat > "$F_S3_NOSVC/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      NOEVIA_CODE_WORKTREE_HELPER_SOCKET: /run/code-worktree-helper/helper.sock
      NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: /run/code-worktree-helper-secrets/token
YAML
run_t "Stage-3: env vars without code-worktree-helper service still fail closed" 1 \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_NOSVC/appdata" --compose-dir "$F_S3_NOSVC/compose" --uid "$MY_UID" --gid "$MY_GID"

# Missing helper token mount when helper is configured fails closed
F_S3_NOTOK="$T/f_stage3_notok"; make_fixture "$F_S3_NOTOK"
sed -i 's/NOEVIA_FEATURE_CODE_HARNESS=false/NOEVIA_FEATURE_CODE_HARNESS=true/' "$F_S3_NOTOK/appdata/config/.env"
cat > "$F_S3_NOTOK/compose/docker-compose.override.yml" <<YAML
services:
  code-worktree-helper:
    image: noevia-code-worktree-helper:test
  web:
    environment:
      NOEVIA_CODE_WORKTREE_HELPER_SOCKET: /run/code-worktree-helper/helper.sock
      NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: /run/code-worktree-helper-secrets/token
YAML
s3_notok_out="$(bash "$PREP" check --mode unprivileged --appdata "$F_S3_NOTOK/appdata" --compose-dir "$F_S3_NOTOK/compose" --uid "$MY_UID" --gid "$MY_GID" 2>&1 || true)"
if grep -q "code_worktree_helper_token:missing_or_unmounted" <<<"$s3_notok_out"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 missing helper token mount did not fail with expected token error: $s3_notok_out" >&2
  FAIL=$((FAIL + 1))
fi

# Egress group_add check when CODE_EGRESS_KEY_GID != want_gid
F_S3_EG="$T/f_stage3_eg"; make_fixture "$F_S3_EG"
diff_gid=$((MY_GID + 1))
sed -i "s/CODE_EGRESS_KEY_GID=${MY_GID}/CODE_EGRESS_KEY_GID=${diff_gid}/" "$F_S3_EG/appdata/config/.env"
s3_eg_out="$(bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG/appdata" --compose-dir "$F_S3_EG/compose" --uid "$MY_UID" --gid "$MY_GID" 2>&1 || true)"
if grep -q "egress_control:web_missing_group_add_${diff_gid}" <<<"$s3_eg_out"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 egress missing group_add did not fail: $s3_eg_out" >&2
  FAIL=$((FAIL + 1))
fi
cat > "$F_S3_EG/compose/docker-compose.override.yml" <<YAML
services:
  web:
    group_add: ["${diff_gid}"]
YAML
s3_eg_ok="$(bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG/appdata" --compose-dir "$F_S3_EG/compose" --uid "$MY_UID" --gid "$MY_GID" 2>&1 || true)"
if ! grep -q "egress_control:web_missing_group_add_${diff_gid}" <<<"$s3_eg_ok"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 egress with group_add still reported missing group_add: $s3_eg_ok" >&2
  FAIL=$((FAIL + 1))
fi

echo "test-prep-web-nonroot: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
