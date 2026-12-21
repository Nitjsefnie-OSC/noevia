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
  chmod 0400 "$base/appdata/config/offsite-backup.key" "$base/appdata/config/hermes-dashboard.token" "$base/appdata/config/n8n-owner-login.json"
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
chmod 0400 "$F_SEC/appdata/config/offsite-backup.key"

rm -f "$F_SEC/appdata/config/hermes-dashboard.token"
ln -s "$F_SEC/appdata/config/offsite-backup.key" "$F_SEC/appdata/config/hermes-dashboard.token"
run_t "4318#15: symlink secret refused" 1 \
  bash "$PREP" check --appdata "$F_SEC/appdata" --compose-dir "$F_SEC/compose" --uid "$MY_UID" --gid "$MY_GID"
rm -f "$F_SEC/appdata/config/hermes-dashboard.token"
printf 'tok\n' > "$F_SEC/appdata/config/hermes-dashboard.token"; chmod 0400 "$F_SEC/appdata/config/hermes-dashboard.token"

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

run_t_match() {
  local desc="$1" want_rc="$2" want_tok="$3"; shift 3
  local out rc=0
  out="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -eq "$want_rc" ] && grep -qF "$want_tok" <<<"$out"; then
    PASS=$((PASS + 1))
  else
    echo "FAIL - $desc (got rc=$rc, want $want_rc + '$want_tok'): $out" >&2
    FAIL=$((FAIL + 1))
  fi
}

run_t_exact() {
  local desc="$1" want_rc="$2" want_out="$3"; shift 3
  local out rc=0
  out="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -eq "$want_rc" ] && [ "$out" = "$want_out" ]; then
    PASS=$((PASS + 1))
  else
    echo "FAIL - $desc (got rc=$rc, want $want_rc; got_out=[$out] want_out=[$want_out])" >&2
    FAIL=$((FAIL + 1))
  fi
}

HELPER_SECRET_SENTINEL="HELPER_SECRET_SENTINEL_DO_NOT_LEAK_9876543210AB"

# Build a complete, hardened Stage-3 code-worktree-helper fixture matching deploy/examples/code-worktree-helper.override.yml
make_valid_helper_fixture() {
  local base="$1"
  make_fixture "$base"
  sed -i 's/NOEVIA_FEATURE_CODE_HARNESS=false/NOEVIA_FEATURE_CODE_HARNESS=true/' "$base/appdata/config/.env"
  mkdir -p "$base/appdata/secrets"
  printf '%s\n' "$HELPER_SECRET_SENTINEL" > "$base/appdata/secrets/code-worktree-helper.token"
  chmod 0440 "$base/appdata/secrets/code-worktree-helper.token"
  cat > "$base/compose/docker-compose.override.yml" <<YAML
services:
  code-worktree-helper:
    profiles: ["code"]
    image: noevia-code-worktree-helper:test
    user: "0:${MY_GID}"
    network_mode: none
    read_only: true
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    environment:
      WORKTREE_HELPER_SOCKET: /run/code-worktree-helper/helper.sock
      WORKTREE_HELPER_TOKEN_FILE: /run/code-worktree-helper-secrets/token
      WORKTREE_HELPER_PEER_UID: "${MY_UID}"
    volumes:
      - code-worktree-helper-socket:/run/code-worktree-helper
      - ${base}/appdata/secrets/code-worktree-helper.token:/run/code-worktree-helper-secrets/token:ro
  web:
    environment:
      NOEVIA_CODE_WORKTREE_HELPER_SOCKET: /run/code-worktree-helper/helper.sock
      NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: /run/code-worktree-helper-secrets/token
    volumes:
      - code-worktree-helper-socket:/run/code-worktree-helper:ro
      - ${base}/appdata/secrets/code-worktree-helper.token:/run/code-worktree-helper-secrets/token:ro
volumes:
  code-worktree-helper-socket:
YAML
}

# 4.1 Plan lists ALL 6 peer/key UIDs (compose wins over .env!) and emits exact CHOWN_CHMOD + RESTORE for code_worktree_helper_token
F_S3_PLAN="$T/f_stage3_plan"; make_valid_helper_fixture "$F_S3_PLAN"
chmod 0640 "$F_S3_PLAN/appdata/secrets/code-worktree-helper.token"
cat >> "$F_S3_PLAN/appdata/config/.env" <<ENVEOF
CLI_RUNNER_PEER_UID=${MY_UID}
TICK_EXECUTOR_PEER_UID=${MY_UID}
CODE_EGRESS_CONTROL_KEY_UID=${MY_UID}
CODE_EGRESS_KEY_UID=${MY_UID}
WORKTREE_HELPER_PEER_UID=${MY_UID}
VERIFY_PEER_UID=${MY_UID}
ENVEOF
cat > "$F_S3_PLAN/compose/docker-compose.override.yml" <<YAML
services:
  code-worktree-helper:
    profiles: ["code"]
    image: noevia-code-worktree-helper:test
    user: "0:${MY_GID}"
    network_mode: none
    read_only: true
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    environment:
      WORKTREE_HELPER_SOCKET: /run/code-worktree-helper/helper.sock
      WORKTREE_HELPER_TOKEN_FILE: /run/code-worktree-helper-secrets/token
      WORKTREE_HELPER_PEER_UID: "0"
  code-verify:
    image: noevia-code-verify:test
    environment:
      VERIFY_PEER_UID: "0"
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
      CODE_EGRESS_KEY_UID: "0"
      NOEVIA_CODE_WORKTREE_HELPER_SOCKET: /run/code-worktree-helper/helper.sock
      NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: /run/code-worktree-helper-secrets/token
    volumes:
      - code-worktree-helper-socket:/run/code-worktree-helper:ro
      - ${F_S3_PLAN}/appdata/secrets/code-worktree-helper.token:/run/code-worktree-helper-secrets/token:ro
volumes:
  code-worktree-helper-socket:
YAML

s3_plan_file="$T/s3_plan.tsv"
s3_restore_file="$T/s3_restore.tsv"
s3_plan_rc=0
s3_plan="$(bash "$PREP" plan --mode unprivileged --appdata "$F_S3_PLAN/appdata" --compose-dir "$F_S3_PLAN/compose" --uid "$MY_UID" --gid "$MY_GID" --plan-out "$s3_plan_file" --restore-out "$s3_restore_file" 2>&1)" || s3_plan_rc=$?
want_plan_row="$(printf 'CHOWN_CHMOD\tcode_worktree_helper_token\t%s:%s\t0640\t0:%s\t0440\t%s/appdata/secrets/code-worktree-helper.token' "$MY_UID" "$MY_GID" "$MY_GID" "$F_S3_PLAN")"
want_restore_row="$(printf 'RESTORE\t%s:%s\t0640\t0:%s\t0440\t%s/appdata/secrets/code-worktree-helper.token' "$MY_UID" "$MY_GID" "$MY_GID" "$F_S3_PLAN")"
if [ "$s3_plan_rc" -eq 0 ] \
  && grep -qE "(^| )CLI_RUNNER_PEER_UID=0->${MY_UID}( |$)" <<<"$s3_plan" \
  && grep -qE "(^| )TICK_EXECUTOR_PEER_UID=0->${MY_UID}( |$)" <<<"$s3_plan" \
  && grep -qE "(^| )CODE_EGRESS_CONTROL_KEY_UID=0->${MY_UID}( |$)" <<<"$s3_plan" \
  && grep -qE "(^| )CODE_EGRESS_KEY_UID=0->${MY_UID}( |$)" <<<"$s3_plan" \
  && grep -qE "(^| )WORKTREE_HELPER_PEER_UID=0->${MY_UID}( |$)" <<<"$s3_plan" \
  && grep -qE "(^| )VERIFY_PEER_UID=0->${MY_UID}( |$)" <<<"$s3_plan" \
  && grep -qE "(^| )code_worktree_helper_token=1( |$)" <<<"$s3_plan" \
  && grep -qFx "$want_plan_row" "$s3_plan_file" \
  && grep -qFx "$want_restore_row" "$s3_restore_file" \
  && ! grep -qF "$HELPER_SECRET_SENTINEL" <<<"$s3_plan" \
  && ! grep -qF "$HELPER_SECRET_SENTINEL" "$s3_plan_file" "$s3_restore_file"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 plan peer-UID / helper token exact assertions failed (rc=$s3_plan_rc): $s3_plan" >&2
  FAIL=$((FAIL + 1))
fi

# 4.2 Valid helper config with code_mode=on passes all gates (exact 0440 passes, 0400 refused; no || true crash masking)
F_S3_OK="$T/f_stage3_ok"; make_valid_helper_fixture "$F_S3_OK"
if [ "$MY_UID" -ne 0 ]; then
  want_owner_only="web_nonroot_prep_fail=code_worktree_helper_token:expected_owner_0_${MY_GID}_got_${MY_UID}_${MY_GID}"
  run_t_exact "Stage-3: valid helper + 0440 token passes code_mode/helper/mode/size gates (owner-0 only)" 1 "$want_owner_only" \
    env -u COMPOSE_PROFILES bash "$PREP" check --mode unprivileged --appdata "$F_S3_OK/appdata" --compose-dir "$F_S3_OK/compose" --uid "$MY_UID" --gid "$MY_GID"
  if command -v fakeroot >/dev/null 2>&1; then
    run_t_exact "Stage-3: owner 0:<gid> mode 0440 token PASSES check --mode unprivileged" 0 \
      "web_nonroot_prep=ok mode=check hardening_mode=unprivileged uid=${MY_UID} gid=${MY_GID} code_mode=on" \
      fakeroot -- bash -c 'chown -R "$1:$2" "$3/appdata/state/web" "$3/offsite" "$3/egress" "$3/appdata/config/offsite-backup.key" "$3/appdata/config/hermes-dashboard.token" "$3/appdata/config/n8n-owner-login.json" && chown "0:$2" "$3/appdata/secrets/code-worktree-helper.token" && chmod 0440 "$3/appdata/secrets/code-worktree-helper.token" && env -u COMPOSE_PROFILES bash "$4" check --mode unprivileged --appdata "$3/appdata" --compose-dir "$3/compose" --uid "$1" --gid "$2"' _ "$MY_UID" "$MY_GID" "$F_S3_OK" "$PREP"
    run_t_exact "Stage-3: owner 0:<gid> mode 0400 token is REFUSED by check --mode unprivileged" 1 \
      "web_nonroot_prep_fail=code_worktree_helper_token:insecure_mode_0400_expected_0440" \
      fakeroot -- bash -c 'chown -R "$1:$2" "$3/appdata/state/web" "$3/offsite" "$3/egress" "$3/appdata/config/offsite-backup.key" "$3/appdata/config/hermes-dashboard.token" "$3/appdata/config/n8n-owner-login.json" && chown "0:$2" "$3/appdata/secrets/code-worktree-helper.token" && chmod 0400 "$3/appdata/secrets/code-worktree-helper.token" && env -u COMPOSE_PROFILES bash "$4" check --mode unprivileged --appdata "$3/appdata" --compose-dir "$3/compose" --uid "$1" --gid "$2"' _ "$MY_UID" "$MY_GID" "$F_S3_OK" "$PREP"
    chmod 0440 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
  fi
else
  chown "0:${MY_GID}" "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
  chmod 0440 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
  run_t_exact "Stage-3: valid helper + 0440 token passes check as root" 0 \
    "web_nonroot_prep=ok mode=check hardening_mode=unprivileged uid=${MY_UID} gid=${MY_GID} code_mode=on" \
    env -u COMPOSE_PROFILES bash "$PREP" check --mode unprivileged --appdata "$F_S3_OK/appdata" --compose-dir "$F_S3_OK/compose" --uid "$MY_UID" --gid "$MY_GID"
  chmod 0400 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
  run_t_exact "Stage-3: owner 0:<gid> mode 0400 token refused as root" 1 \
    "web_nonroot_prep_fail=code_worktree_helper_token:insecure_mode_0400_expected_0440" \
    env -u COMPOSE_PROFILES bash "$PREP" check --mode unprivileged --appdata "$F_S3_OK/appdata" --compose-dir "$F_S3_OK/compose" --uid "$MY_UID" --gid "$MY_GID"
  chmod 0440 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
fi

# Secret sentinel must never leak into check stdout/stderr
s3_leak_rc=0
s3_leak_out="$(bash "$PREP" check --mode unprivileged --appdata "$F_S3_OK/appdata" --compose-dir "$F_S3_OK/compose" --uid "$MY_UID" --gid "$MY_GID" 2>&1)" || s3_leak_rc=$?
if [ "$s3_leak_rc" -le 1 ] && ! grep -qF "$HELPER_SECRET_SENTINEL" <<<"$s3_leak_out"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 check leaked token sentinel or crashed (rc=$s3_leak_rc)" >&2
  FAIL=$((FAIL + 1))
fi

# 4.3 Wrong token modes (0400, 0640, 0660, 0770, 0644, 4440, 2440, 1440, 0040) MUST fail with exact insecure_mode
for bad_mode in 0400 0640 0660 0770 0644 4440 2440 1440 0040; do
  chmod "$bad_mode" "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
  run_t_match "Stage-3: token mode ${bad_mode} rejected" 1 "code_worktree_helper_token:insecure_mode_${bad_mode}_expected_0440" \
    bash "$PREP" check --mode unprivileged --appdata "$F_S3_OK/appdata" --compose-dir "$F_S3_OK/compose" --uid "$MY_UID" --gid "$MY_GID"
done
chmod 0440 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"

# 4.4 Metadata-only size checks: empty (0B), truncated (15B), oversized (4097B) MUST fail
chmod 0640 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
: > "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
chmod 0440 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
run_t_match "Stage-3: empty 0-byte helper token rejected" 1 "code_worktree_helper_token:invalid_size_0_expected_32_to_4096" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_OK/appdata" --compose-dir "$F_S3_OK/compose" --uid "$MY_UID" --gid "$MY_GID"

chmod 0640 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
printf 'short-token-15b' > "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
chmod 0440 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
run_t_match "Stage-3: truncated 15-byte helper token rejected" 1 "code_worktree_helper_token:invalid_size_15_expected_32_to_4096" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_OK/appdata" --compose-dir "$F_S3_OK/compose" --uid "$MY_UID" --gid "$MY_GID"

chmod 0640 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
python3 -c 'import sys; sys.stdout.write("A" * 4097)' > "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
chmod 0440 "$F_S3_OK/appdata/secrets/code-worktree-helper.token"
run_t_match "Stage-3: oversized 4097-byte helper token rejected" 1 "code_worktree_helper_token:invalid_size_4097_expected_32_to_4096" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_OK/appdata" --compose-dir "$F_S3_OK/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.5 Symlinked token leaf (valid + dangling) and symlinked parent dir (non-Diary + Diary) MUST fail in both check and plan
F_S3_SYML="$T/f_stage3_syml"; make_valid_helper_fixture "$F_S3_SYML"
printf '%s\n' "$HELPER_SECRET_SENTINEL" > "$F_S3_SYML/real_tok"
chmod 0440 "$F_S3_SYML/real_tok"
rm -f "$F_S3_SYML/appdata/secrets/code-worktree-helper.token"
ln -s "$F_S3_SYML/real_tok" "$F_S3_SYML/appdata/secrets/code-worktree-helper.token"
run_t_match "Stage-3: symlinked helper token leaf rejected by check" 1 "code_worktree_helper_token:symlink_forbidden" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_SYML/appdata" --compose-dir "$F_S3_SYML/compose" --uid "$MY_UID" --gid "$MY_GID"
run_t_match "Stage-3: symlinked helper token leaf rejected by plan" 1 "code_worktree_helper_token:symlink_forbidden" \
  bash "$PREP" plan --mode unprivileged --appdata "$F_S3_SYML/appdata" --compose-dir "$F_S3_SYML/compose" --uid "$MY_UID" --gid "$MY_GID"

# Dangling symlink token must report symlink_forbidden (not obscured as missing_or_unmounted)
rm -f "$F_S3_SYML/appdata/secrets/code-worktree-helper.token"
ln -s "$F_S3_SYML/does-not-exist" "$F_S3_SYML/appdata/secrets/code-worktree-helper.token"
run_t_match "Stage-3: dangling symlink helper token rejected as symlink_forbidden" 1 "code_worktree_helper_token:symlink_forbidden" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_SYML/appdata" --compose-dir "$F_S3_SYML/compose" --uid "$MY_UID" --gid "$MY_GID"

# Symlinked parent directory (non-Diary target)
F_S3_SYMP="$T/f_stage3_symp"; make_valid_helper_fixture "$F_S3_SYMP"
mkdir -p "$F_S3_SYMP/real_secrets"
mv "$F_S3_SYMP/appdata/secrets/code-worktree-helper.token" "$F_S3_SYMP/real_secrets/code-worktree-helper.token"
rmdir "$F_S3_SYMP/appdata/secrets"
ln -s "$F_S3_SYMP/real_secrets" "$F_S3_SYMP/appdata/secrets"
run_t_match "Stage-3: symlinked parent dir rejected by check" 1 "symlink_parent_forbidden:code_worktree_helper_token" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_SYMP/appdata" --compose-dir "$F_S3_SYMP/compose" --uid "$MY_UID" --gid "$MY_GID"
run_t_match "Stage-3: symlinked parent dir rejected by plan" 1 "symlink_parent_forbidden:code_worktree_helper_token" \
  bash "$PREP" plan --mode unprivileged --appdata "$F_S3_SYMP/appdata" --compose-dir "$F_S3_SYMP/compose" --uid "$MY_UID" --gid "$MY_GID"

# Symlinked parent directory pointing into Diary MUST be blocked by canonicalized Diary guard
F_S3_SYMD="$T/f_stage3_symd"; make_valid_helper_fixture "$F_S3_SYMD"
rm -rf "$F_S3_SYMD/appdata/secrets"
ln -s "$F_S3_SYMD/appdata/state/diary" "$F_S3_SYMD/appdata/secrets"
run_t_match "Stage-3: symlinked parent into Diary rejected by check" 1 "code_worktree_helper_token:diary_path_forbidden" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_SYMD/appdata" --compose-dir "$F_S3_SYMD/compose" --uid "$MY_UID" --gid "$MY_GID"
run_t_match "Stage-3: symlinked parent into Diary rejected by plan" 1 "diary_path_forbidden_in_plan:code_worktree_helper_token" \
  bash "$PREP" plan --mode unprivileged --appdata "$F_S3_SYMD/appdata" --compose-dir "$F_S3_SYMD/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.6 Partial / invalid helper env, .env-only helper config, code_mode=unknown, path mismatch, misconfigured service
# 4.6a Socket-only in services.web.environment
F_S3_SOCKONLY="$T/f_stage3_sockonly"; make_valid_helper_fixture "$F_S3_SOCKONLY"
sed -i '/NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE:/d' "$F_S3_SOCKONLY/compose/docker-compose.override.yml"
run_t_match "Stage-3: socket-only helper env fails closed" 1 "code_mode:on_requires_explicit_WEB_HARDENING_MODE_reduced_root" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_SOCKONLY/appdata" --compose-dir "$F_S3_SOCKONLY/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.6b Token-only in services.web.environment
F_S3_TOKONLY="$T/f_stage3_tokonly"; make_valid_helper_fixture "$F_S3_TOKONLY"
sed -i '/NOEVIA_CODE_WORKTREE_HELPER_SOCKET:/d' "$F_S3_TOKONLY/compose/docker-compose.override.yml"
run_t_match "Stage-3: token-only helper env fails closed" 1 "code_worktree_helper:invalid_or_missing_web_socket_env" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_TOKONLY/appdata" --compose-dir "$F_S3_TOKONLY/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.6c Invalid helper socket path (relative / .. / Diary / bare /)
for bad_sock in "run/code-worktree-helper/helper.sock" "/run/../tmp/helper.sock" "/var/lib/noevia-diary/helper.sock" "/"; do
  F_S3_BS="$T/f_stage3_bs_$(printf '%s' "$bad_sock" | tr -cd '[:alnum:]')"; make_valid_helper_fixture "$F_S3_BS"
  sed -i "s|NOEVIA_CODE_WORKTREE_HELPER_SOCKET: .*|NOEVIA_CODE_WORKTREE_HELPER_SOCKET: \"${bad_sock}\"|" "$F_S3_BS/compose/docker-compose.override.yml"
  run_t_match "Stage-3: invalid helper socket '${bad_sock}' fails closed" 1 "code_worktree_helper:invalid_or_missing_web_socket_env" \
    bash "$PREP" check --mode unprivileged --appdata "$F_S3_BS/appdata" --compose-dir "$F_S3_BS/compose" --uid "$MY_UID" --gid "$MY_GID"
done

# 4.6d .env-only helper config (absent from services.web.environment) MUST fail closed
F_S3_DOTENV="$T/f_stage3_dotenv"; make_valid_helper_fixture "$F_S3_DOTENV"
cat >> "$F_S3_DOTENV/appdata/config/.env" <<'ENVEOF'
NOEVIA_CODE_WORKTREE_HELPER_SOCKET=/run/code-worktree-helper/helper.sock
NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE=/run/code-worktree-helper-secrets/token
ENVEOF
sed -i 's|NOEVIA_CODE_WORKTREE_HELPER_SOCKET: .*|UNRELATED_VAR: "1"|; /NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE:/d' "$F_S3_DOTENV/compose/docker-compose.override.yml"
run_t_match "Stage-3: .env-only helper config (absent from services.web.environment) fails closed" 1 "code_mode:on_requires_explicit_WEB_HARDENING_MODE_reduced_root" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_DOTENV/appdata" --compose-dir "$F_S3_DOTENV/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.6e Blanked helper env in services.web.environment while .env has values MUST fail closed
F_S3_BLANK="$T/f_stage3_blank"; make_valid_helper_fixture "$F_S3_BLANK"
cat >> "$F_S3_BLANK/appdata/config/.env" <<'ENVEOF'
NOEVIA_CODE_WORKTREE_HELPER_SOCKET=/run/code-worktree-helper/helper.sock
NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE=/run/code-worktree-helper-secrets/token
ENVEOF
sed -i 's|NOEVIA_CODE_WORKTREE_HELPER_SOCKET: .*|NOEVIA_CODE_WORKTREE_HELPER_SOCKET: ""|; s|NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: .*|NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: ""|' "$F_S3_BLANK/compose/docker-compose.override.yml"
run_t_match "Stage-3: blanked web helper env with .env fallback still fails closed" 1 "code_mode:on_requires_explicit_WEB_HARDENING_MODE_reduced_root" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_BLANK/appdata" --compose-dir "$F_S3_BLANK/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.6f code_mode=unknown stays refused even with valid helper configured
F_S3_UNK="$T/f_stage3_unk"; make_valid_helper_fixture "$F_S3_UNK"
sed -i '/NOEVIA_FEATURE_CODE_HARNESS=/d' "$F_S3_UNK/appdata/config/.env"
run_t_match "Stage-3: code_mode=unknown refused even when helper configured" 1 "code_mode:unset_or_unknown_requires_explicit_false_or_reduced_root" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_UNK/appdata" --compose-dir "$F_S3_UNK/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.6g Token file env path mismatch vs /run/code-worktree-helper-secrets/token bind mount
F_S3_MISP="$T/f_stage3_misp"; make_valid_helper_fixture "$F_S3_MISP"
sed -i 's|NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: .*|NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: /run/other-secrets/token|' "$F_S3_MISP/compose/docker-compose.override.yml"
run_t_match "Stage-3: mismatched NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE rejected" 1 "code_worktree_helper:token_env_path_mismatch:/run/other-secrets/token" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_MISP/appdata" --compose-dir "$F_S3_MISP/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.6h Missing code-worktree-helper service fails closed
F_S3_NOSVC="$T/f_stage3_nosvc"; make_fixture "$F_S3_NOSVC"
sed -i 's/NOEVIA_FEATURE_CODE_HARNESS=false/NOEVIA_FEATURE_CODE_HARNESS=true/' "$F_S3_NOSVC/appdata/config/.env"
cat > "$F_S3_NOSVC/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      NOEVIA_CODE_WORKTREE_HELPER_SOCKET: /run/code-worktree-helper/helper.sock
      NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE: /run/code-worktree-helper-secrets/token
YAML
run_t_match "Stage-3: env vars without code-worktree-helper service fail closed" 1 "code_worktree_helper:missing_service" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_NOSVC/appdata" --compose-dir "$F_S3_NOSVC/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.6i Missing helper token mount on web fails closed
F_S3_NOTOK="$T/f_stage3_notok"; make_valid_helper_fixture "$F_S3_NOTOK"
sed -i '/code-worktree-helper-secrets\/token/d' "$F_S3_NOTOK/compose/docker-compose.override.yml"
run_t_match "Stage-3: missing helper token mount fails closed" 1 "code_worktree_helper_token:missing_or_unmounted" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_NOTOK/appdata" --compose-dir "$F_S3_NOTOK/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.6j Misconfigured code-worktree-helper: wrong user, missing socket mount, privileged: true
F_S3_BADUSR="$T/f_stage3_badusr"; make_valid_helper_fixture "$F_S3_BADUSR"
sed -i "s|user: \"0:${MY_GID}\"|user: \"0:0\"|" "$F_S3_BADUSR/compose/docker-compose.override.yml"
run_t_match "Stage-3: helper user 0:0 rejected" 1 "code_worktree_helper:user_expected_0_${MY_GID}_got_0:0" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_BADUSR/appdata" --compose-dir "$F_S3_BADUSR/compose" --uid "$MY_UID" --gid "$MY_GID"

F_S3_NOSOCK="$T/f_stage3_nosock"; make_valid_helper_fixture "$F_S3_NOSOCK"
sed -i '/code-worktree-helper-socket:\/run\/code-worktree-helper$/d' "$F_S3_NOSOCK/compose/docker-compose.override.yml"
run_t_match "Stage-3: missing helper socket mount rejected" 1 "code_worktree_helper:helper_missing_socket_mount" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_NOSOCK/appdata" --compose-dir "$F_S3_NOSOCK/compose" --uid "$MY_UID" --gid "$MY_GID"

F_S3_PRIV="$T/f_stage3_priv"; make_valid_helper_fixture "$F_S3_PRIV"
sed -i 's|read_only: true|read_only: true\n    privileged: true|' "$F_S3_PRIV/compose/docker-compose.override.yml"
run_t_match "Stage-3: privileged code-worktree-helper rejected" 1 "code_worktree_helper:privileged_forbidden" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_PRIV/appdata" --compose-dir "$F_S3_PRIV/compose" --uid "$MY_UID" --gid "$MY_GID"

# 4.7 Each of the 6 peer UIDs set to 0 MUST BLOCK check --mode unprivileged (and compose overrides .env)
for spec in \
  "cli-runner:CLI_RUNNER_PEER_UID" \
  "tick-executor:TICK_EXECUTOR_PEER_UID" \
  "egress-rs:CODE_EGRESS_CONTROL_KEY_UID" \
  "web:CODE_EGRESS_KEY_UID" \
  "code-worktree-helper:WORKTREE_HELPER_PEER_UID" \
  "code-verify:VERIFY_PEER_UID"; do
  p_svc="${spec%%:*}"
  p_var="${spec#*:}"
  F_PU="$T/f_pu_${p_var}"; make_fixture "$F_PU"
  # Set valid non-zero in .env; compose sets "0" -> compose MUST win and block!
  printf '%s=%s\n' "$p_var" "$MY_UID" >> "$F_PU/appdata/config/.env"
  if [ "$p_svc" = "web" ]; then
    cat > "$F_PU/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      ${p_var}: "0"
YAML
  else
    cat > "$F_PU/compose/docker-compose.override.yml" <<YAML
services:
  ${p_svc}:
    image: test-sidecar:test
    environment:
      ${p_var}: "0"
YAML
  fi
  run_t_match "Stage-3: ${p_var}=0 on ${p_svc} (overriding .env) blocks unprivileged check" 1 "peer_uid:${p_var}:zero_forbidden" \
    bash "$PREP" check --mode unprivileged --appdata "$F_PU/appdata" --compose-dir "$F_PU/compose" --uid "$MY_UID" --gid "$MY_GID"
done

# 4.8 Egress group_add: missing, quoted, unquoted, block list, override, prefix mismatch, compose-over-.env, GID 0, missing dir
F_S3_EG="$T/f_stage3_eg"; make_fixture "$F_S3_EG"
diff_gid=$((MY_GID + 1))
sed -i "s/CODE_EGRESS_KEY_GID=${MY_GID}/CODE_EGRESS_KEY_GID=${diff_gid}/" "$F_S3_EG/appdata/config/.env"
run_t_match "Stage-3: egress missing group_add fails" 1 "egress_control:web_missing_group_add_${diff_gid}" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG/appdata" --compose-dir "$F_S3_EG/compose" --uid "$MY_UID" --gid "$MY_GID"

# Prefix GID (e.g. diff_gid*10) must NOT match diff_gid
cat > "$F_S3_EG/compose/docker-compose.override.yml" <<YAML
services:
  web:
    group_add: ["${diff_gid}0"]
YAML
run_t_match "Stage-3: egress prefix group_add ${diff_gid}0 rejected" 1 "egress_control:web_missing_group_add_${diff_gid}" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG/appdata" --compose-dir "$F_S3_EG/compose" --uid "$MY_UID" --gid "$MY_GID"

# Expected exact output when group_add IS satisfied (only host dir + key group ownership differ when running non-root)
eg_expected_nonroot="$(printf 'web_nonroot_prep_fail=egress_control:expected_%s_%s_0750_got_%s_%s_0750\nweb_nonroot_prep_fail=egress_control_key:expected_%s_%s_0440_got_%s_%s_0440' \
  "$MY_UID" "$diff_gid" "$MY_UID" "$MY_GID" "$MY_UID" "$diff_gid" "$MY_UID" "$MY_GID")"

# Quoted flow list
cat > "$F_S3_EG/compose/docker-compose.override.yml" <<YAML
services:
  web:
    group_add: ["${diff_gid}"]
YAML
run_t_exact "Stage-3: egress quoted group_add accepted (no missing_group_add or crash)" 1 "$eg_expected_nonroot" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG/appdata" --compose-dir "$F_S3_EG/compose" --uid "$MY_UID" --gid "$MY_GID"

# Unquoted flow list
cat > "$F_S3_EG/compose/docker-compose.override.yml" <<YAML
services:
  web:
    group_add: [${diff_gid}]
YAML
run_t_exact "Stage-3: egress unquoted flow group_add accepted" 1 "$eg_expected_nonroot" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG/appdata" --compose-dir "$F_S3_EG/compose" --uid "$MY_UID" --gid "$MY_GID"

# Block YAML list + override merge (base has one GID, override adds diff_gid)
cat >> "$F_S3_EG/compose/docker-compose.yml" <<YAML
    group_add:
      - $((diff_gid + 5))
YAML
cat > "$F_S3_EG/compose/docker-compose.override.yml" <<YAML
services:
  web:
    group_add:
      - ${diff_gid}
YAML
run_t_exact "Stage-3: egress block-list override-merged group_add accepted" 1 "$eg_expected_nonroot" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG/appdata" --compose-dir "$F_S3_EG/compose" --uid "$MY_UID" --gid "$MY_GID"

# Compose-resolved CODE_EGRESS_KEY_GID overrides .env (even when .env == MY_GID!)
F_S3_EG_OVR="$T/f_stage3_eg_ovr"; make_fixture "$F_S3_EG_OVR"
cat > "$F_S3_EG_OVR/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      CODE_EGRESS_KEY_GID: "${diff_gid}"
YAML
run_t_match "Stage-3: compose CODE_EGRESS_KEY_GID overrides .env and requires group_add" 1 "egress_control:web_missing_group_add_${diff_gid}" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG_OVR/appdata" --compose-dir "$F_S3_EG_OVR/compose" --uid "$MY_UID" --gid "$MY_GID"

# CODE_EGRESS_KEY_GID=0 rejected in both check and plan (even with group_add: ["0"])
F_S3_EG0="$T/f_stage3_eg0"; make_fixture "$F_S3_EG0"
cat > "$F_S3_EG0/compose/docker-compose.override.yml" <<YAML
services:
  web:
    group_add: ["0"]
    environment:
      CODE_EGRESS_KEY_GID: "0"
YAML
run_t_match "Stage-3: CODE_EGRESS_KEY_GID=0 rejected by check" 1 "egress_control:invalid_egress_gid:0" \
  bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG0/appdata" --compose-dir "$F_S3_EG0/compose" --uid "$MY_UID" --gid "$MY_GID"
run_t_match "Stage-3: CODE_EGRESS_KEY_GID=0 rejected by plan" 1 "egress_control:invalid_egress_gid:0" \
  bash "$PREP" plan --mode unprivileged --appdata "$F_S3_EG0/appdata" --compose-dir "$F_S3_EG0/compose" --uid "$MY_UID" --gid "$MY_GID"

# Missing host egress directory MUST be reported as a finding AND must NOT skip group_add check
F_S3_EG_MISS="$T/f_stage3_eg_miss"; make_fixture "$F_S3_EG_MISS"
rm -rf "$F_S3_EG_MISS/egress"
cat > "$F_S3_EG_MISS/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      CODE_EGRESS_KEY_GID: "${diff_gid}"
YAML
eg_miss_rc=0
eg_miss_out="$(bash "$PREP" check --mode unprivileged --appdata "$F_S3_EG_MISS/appdata" --compose-dir "$F_S3_EG_MISS/compose" --uid "$MY_UID" --gid "$MY_GID" 2>&1)" || eg_miss_rc=$?
if [ "$eg_miss_rc" -eq 1 ] \
  && grep -qF "egress_control:missing_directory" <<<"$eg_miss_out" \
  && grep -qF "egress_control:web_missing_group_add_${diff_gid}" <<<"$eg_miss_out"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 missing egress dir must fail AND still run group_add check (rc=$eg_miss_rc): $eg_miss_out" >&2
  FAIL=$((FAIL + 1))
fi

# 4.9 Real shipped Stage-3 overlay (compose.yaml + code-sandbox.override.yml + code-worktree-helper.override.yml)
# with profiles: ["code"] MUST PASS check --mode unprivileged with 0:10001 0440 token and REFUSE 0:10001 0400 token.
REPO_ROOT="$(cd -- "$HERE/../../.." && pwd)"
F_SHIP="$T/f_shipped_overlay"
mkdir -p "$F_SHIP/appdata/config" "$F_SHIP/appdata/state/web/sub" "$F_SHIP/appdata/secrets" "$F_SHIP/compose"
printf 'ok\n' > "$F_SHIP/appdata/state/web/sub/item.json"
printf '%s\n' "$HELPER_SECRET_SENTINEL" > "$F_SHIP/appdata/secrets/code-worktree-helper.token"
chmod 0700 "$F_SHIP/appdata/state/web" "$F_SHIP/appdata/state/web/sub"
chmod 0440 "$F_SHIP/appdata/secrets/code-worktree-helper.token"
cat > "$F_SHIP/appdata/config/.env" <<ENVEOF
DIARY_VERSION=test
OCR_VERSION=test
NOEVIA_FEATURE_CODE_HARNESS=true
NOEVIA_WEB_UID=10001
NOEVIA_WEB_GID=10001
COWORK_STATE_DIR=${F_SHIP}/appdata/state
NOEVIA_CODE_WORKTREE_HELPER_TOKEN_HOST_FILE=${F_SHIP}/appdata/secrets/code-worktree-helper.token
ENVEOF
cat > "$F_SHIP/compose/docker-compose.yml" <<YAML
include:
  - path:
      - ${REPO_ROOT}/compose.yaml
      - ${REPO_ROOT}/deploy/examples/code-sandbox.override.yml
YAML
cp "$REPO_ROOT/deploy/examples/code-worktree-helper.override.yml" "$F_SHIP/compose/docker-compose.override.yml"

if [ "$MY_UID" -eq 0 ] || command -v fakeroot >/dev/null 2>&1; then
  ship_wrap=()
  [ "$MY_UID" -ne 0 ] && ship_wrap=(fakeroot --)
  run_t_exact "Stage-3: shipped code-worktree-helper.override.yml PASSES check --mode unprivileged (COMPOSE_PROFILES unset)" 0 \
    "web_nonroot_prep=ok mode=check hardening_mode=unprivileged uid=10001 gid=10001 code_mode=on" \
    "${ship_wrap[@]}" bash -c 'chown -R 10001:10001 "$1/appdata/state/web" && chown 0:10001 "$1/appdata/secrets/code-worktree-helper.token" && chmod 0440 "$1/appdata/secrets/code-worktree-helper.token" && env -u COMPOSE_PROFILES bash "$2" check --mode unprivileged --appdata "$1/appdata" --compose-dir "$1/compose" --uid 10001 --gid 10001' _ "$F_SHIP" "$PREP"
  run_t_exact "Stage-3: shipped code-worktree-helper.override.yml PASSES even when COMPOSE_PROFILES=laya" 0 \
    "web_nonroot_prep=ok mode=check hardening_mode=unprivileged uid=10001 gid=10001 code_mode=on" \
    "${ship_wrap[@]}" bash -c 'chown -R 10001:10001 "$1/appdata/state/web" && chown 0:10001 "$1/appdata/secrets/code-worktree-helper.token" && chmod 0440 "$1/appdata/secrets/code-worktree-helper.token" && COMPOSE_PROFILES=laya bash "$2" check --mode unprivileged --appdata "$1/appdata" --compose-dir "$1/compose" --uid 10001 --gid 10001' _ "$F_SHIP" "$PREP"
  run_t_exact "Stage-3: shipped overlay REFUSES 0:10001 0400 token" 1 \
    "web_nonroot_prep_fail=code_worktree_helper_token:insecure_mode_0400_expected_0440" \
    "${ship_wrap[@]}" bash -c 'chown -R 10001:10001 "$1/appdata/state/web" && chown 0:10001 "$1/appdata/secrets/code-worktree-helper.token" && chmod 0400 "$1/appdata/secrets/code-worktree-helper.token" && env -u COMPOSE_PROFILES bash "$2" check --mode unprivileged --appdata "$1/appdata" --compose-dir "$1/compose" --uid 10001 --gid 10001' _ "$F_SHIP" "$PREP"
  chmod 0440 "$F_SHIP/appdata/secrets/code-worktree-helper.token"
else
  # Fallback when neither root nor fakeroot is present: assert exact expected ownership/mode failures
  # (never a negative grep that could mask compose_config_failed).
  my_gid="$(id -g)"
  ship_out=""; ship_rc=0
  ship_out="$(env -u COMPOSE_PROFILES bash "$PREP" check --mode unprivileged --appdata "$F_SHIP/appdata" --compose-dir "$F_SHIP/compose" --uid 10001 --gid 10001 2>&1)" || ship_rc=$?
  if [ "$ship_rc" -eq 1 ]      && grep -qF "web_nonroot_prep_fail=state_web:entries_not_owned_by_10001_10001:" <<<"$ship_out"      && grep -qF "web_nonroot_prep_fail=code_worktree_helper_token:expected_owner_0_10001_got_${MY_UID}_${my_gid}" <<<"$ship_out"      && ! grep -qF "compose_config_failed" <<<"$ship_out"      && ! grep -qE "code_worktree_helper:|code_mode:|peer_uid:" <<<"$ship_out"; then
    PASS=$((PASS + 1))
  else
    echo "FAIL - Stage-3 shipped overlay non-root fallback (0440) failed (rc=$ship_rc): $ship_out" >&2
    FAIL=$((FAIL + 1))
  fi
  chmod 0400 "$F_SHIP/appdata/secrets/code-worktree-helper.token"
  ship_out=""; ship_rc=0
  ship_out="$(env -u COMPOSE_PROFILES bash "$PREP" check --mode unprivileged --appdata "$F_SHIP/appdata" --compose-dir "$F_SHIP/compose" --uid 10001 --gid 10001 2>&1)" || ship_rc=$?
  chmod 0440 "$F_SHIP/appdata/secrets/code-worktree-helper.token"
  if [ "$ship_rc" -eq 1 ]      && grep -qF "web_nonroot_prep_fail=code_worktree_helper_token:insecure_mode_0400_expected_0440" <<<"$ship_out"      && grep -qF "web_nonroot_prep_fail=code_worktree_helper_token:expected_owner_0_10001_got_${MY_UID}_${my_gid}" <<<"$ship_out"      && ! grep -qF "compose_config_failed" <<<"$ship_out"; then
    PASS=$((PASS + 1))
  else
    echo "FAIL - Stage-3 shipped overlay non-root fallback (0400) failed (rc=$ship_rc): $ship_out" >&2
    FAIL=$((FAIL + 1))
  fi
fi

# 4.9b Leftover web-init: { profiles: ["web-init-off"] } must still fail compose:missing_web_init_service
# even when config --profiles discovers and renders web-init-off.
F_WIO="$T/f_web_init_off"; make_fixture "$F_WIO"
cat > "$F_WIO/compose/docker-compose.override.yml" <<YAML
services:
  web-init:
    profiles: ["web-init-off"]
YAML
run_t_match "Stage-3: profiled-off web-init still triggers compose:missing_web_init_service" 1   "web_nonroot_prep_fail=compose:missing_web_init_service"   env -u COMPOSE_PROFILES bash "$PREP" check --mode unprivileged --appdata "$F_WIO/appdata" --compose-dir "$F_WIO/compose" --uid 10001 --gid 10001

# 4.9c 20-digit UID/GID values must be rejected before bash integer comparisons (no overflow bypass).
run_t_match "Stage-3: 20-digit --uid rejected" 64   "web_nonroot_prep_error=invalid_uid_gid:"   bash "$PREP" check --mode unprivileged --appdata "$F_WIO/appdata" --compose-dir "$F_WIO/compose" --uid 99999999999999999999 --gid 10001
run_t_match "Stage-3: 20-digit --gid rejected" 64   "web_nonroot_prep_error=invalid_uid_gid:"   bash "$PREP" check --mode unprivileged --appdata "$F_WIO/appdata" --compose-dir "$F_WIO/compose" --uid 10001 --gid 99999999999999999999
F_EGOV="$T/f_egress_gid_overflow"; make_fixture "$F_EGOV"
cat > "$F_EGOV/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      CODE_EGRESS_KEY_GID: "99999999999999999999"
  egress-rs:
    profiles: ["code"]
    image: egress-rs:test
    environment:
      CODE_EGRESS_CONTROL_KEY_UID: "10001"
      CODE_EGRESS_CONTROL_KEY_GID: "99999999999999999999"
YAML
run_t_match "Stage-3: 20-digit CODE_EGRESS_KEY_GID rejected in check" 1   "web_nonroot_prep_fail=egress_control:invalid_egress_gid:99999999999999999999"   env -u COMPOSE_PROFILES bash "$PREP" check --mode unprivileged --appdata "$F_EGOV/appdata" --compose-dir "$F_EGOV/compose" --uid 10001 --gid 10001
run_t_match "Stage-3: 20-digit CODE_EGRESS_CONTROL_KEY_GID rejected in check" 1   "web_nonroot_prep_fail=egress_control:invalid_egress_control_gid:99999999999999999999"   env -u COMPOSE_PROFILES bash "$PREP" check --mode unprivileged --appdata "$F_EGOV/appdata" --compose-dir "$F_EGOV/compose" --uid 10001 --gid 10001
run_t_match "Stage-3: 20-digit CODE_EGRESS_KEY_GID rejected in plan" 1   "web_nonroot_prep_fail=egress_control:invalid_egress_gid:99999999999999999999"   env -u COMPOSE_PROFILES bash "$PREP" plan --mode unprivileged --appdata "$F_EGOV/appdata" --compose-dir "$F_EGOV/compose" --uid 10001 --gid 10001

# 4.10 Wrong peer UID on a profiled sidecar (0 or wrong non-zero UID) MUST BLOCK even when COMPOSE_PROFILES is unset or unrelated
wrong_peer_uid=$((MY_UID + 77))
for spec in \
  "cli-runner:cli-runner:CLI_RUNNER_PEER_UID" \
  "tick-executor:tick-executor:TICK_EXECUTOR_PEER_UID" \
  "egress-rs:code:CODE_EGRESS_CONTROL_KEY_UID" \
  "code-worktree-helper:code:WORKTREE_HELPER_PEER_UID" \
  "code-verify:code:VERIFY_PEER_UID"; do
  IFS=: read -r p_svc p_prof p_var <<<"$spec"
  F_PPU="$T/f_prof_pu_${p_svc}"; make_fixture "$F_PPU"
  printf '%s=%s\n' "$p_var" "$MY_UID" >> "$F_PPU/appdata/config/.env"
  cat > "$F_PPU/compose/docker-compose.override.yml" <<YAML
services:
  ${p_svc}:
    profiles: ["${p_prof}"]
    image: test-sidecar:test
    environment:
      ${p_var}: "${wrong_peer_uid}"
YAML
  run_t_match "Stage-3: wrong peer UID (${wrong_peer_uid}) on profiled ${p_svc} blocks (COMPOSE_PROFILES unset)" 1 \
    "peer_uid:${p_var}:expected_${MY_UID}_got_${wrong_peer_uid}" \
    env -u COMPOSE_PROFILES bash "$PREP" check --mode unprivileged --appdata "$F_PPU/appdata" --compose-dir "$F_PPU/compose" --uid "$MY_UID" --gid "$MY_GID"
  cat > "$F_PPU/compose/docker-compose.override.yml" <<YAML
services:
  ${p_svc}:
    profiles: ["${p_prof}"]
    image: test-sidecar:test
    environment:
      ${p_var}: "0"
YAML
  run_t_match "Stage-3: peer UID 0 on profiled ${p_svc} blocks (COMPOSE_PROFILES=unrelated)" 1 \
    "peer_uid:${p_var}:zero_forbidden" \
    env COMPOSE_PROFILES=unrelated bash "$PREP" check --mode unprivileged --appdata "$F_PPU/appdata" --compose-dir "$F_PPU/compose" --uid "$MY_UID" --gid "$MY_GID"
done

# 4.11 Missing sidecar service that web/plan depends on MUST emit a finding (never silently skipped by check_peer_uid)
F_MISS_VERIFY="$T/f_miss_verify"; make_fixture "$F_MISS_VERIFY"
cat > "$F_MISS_VERIFY/compose/docker-compose.override.yml" <<YAML
services:
  web:
    volumes:
      - code-verify-socket:/run/noevia-verify:ro
volumes:
  code-verify-socket:
YAML
run_t_match "Stage-3: missing depended-on code-verify service reported by check_peer_uid" 1 \
  "peer_uid:VERIFY_PEER_UID:missing_service_code-verify" \
  bash "$PREP" check --mode unprivileged --appdata "$F_MISS_VERIFY/appdata" --compose-dir "$F_MISS_VERIFY/compose" --uid "$MY_UID" --gid "$MY_GID"

F_MISS_CLI="$T/f_miss_cli"; make_fixture "$F_MISS_CLI"
cat > "$F_MISS_CLI/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      NOEVIA_CLI_RUNNER_SOCKET: /run/noevia-cli/runner.sock
YAML
run_t_match "Stage-3: missing depended-on cli-runner service reported by check_peer_uid" 1 \
  "peer_uid:CLI_RUNNER_PEER_UID:missing_service_cli-runner" \
  bash "$PREP" check --mode unprivileged --appdata "$F_MISS_CLI/appdata" --compose-dir "$F_MISS_CLI/compose" --uid "$MY_UID" --gid "$MY_GID"

F_MISS_TICK="$T/f_miss_tick"; make_fixture "$F_MISS_TICK"
cat > "$F_MISS_TICK/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      NOEVIA_RHYTHM_TICK_EXECUTOR_SOCKET: /run/tick-executor/tick.sock
YAML
run_t_match "Stage-3: missing depended-on tick-executor service reported by check_peer_uid" 1 \
  "peer_uid:TICK_EXECUTOR_PEER_UID:missing_service_tick-executor" \
  bash "$PREP" check --mode unprivileged --appdata "$F_MISS_TICK/appdata" --compose-dir "$F_MISS_TICK/compose" --uid "$MY_UID" --gid "$MY_GID"

F_MISS_EG="$T/f_miss_eg"; make_fixture "$F_MISS_EG"
cat > "$F_MISS_EG/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      CODE_EGRESS_RUST_HOST: egress-rs-code
YAML
run_t_match "Stage-3: missing depended-on egress-rs service reported by check_peer_uid" 1 \
  "peer_uid:CODE_EGRESS_CONTROL_KEY_UID:missing_service_egress-rs" \
  bash "$PREP" check --mode unprivileged --appdata "$F_MISS_EG/appdata" --compose-dir "$F_MISS_EG/compose" --uid "$MY_UID" --gid "$MY_GID"

# ==============================================================================
# PART 5: Reader-derived secret mode policy (web-only 10001:10001 0400 vs shared 0:<gid> 0440)
# ==============================================================================
F_POL="$T/f_policy"; make_fixture "$F_POL"
mkdir -p "$F_POL/appdata/secrets"
printf 'tick-secret-token-1234567890abcdef1234567890\n' > "$F_POL/appdata/secrets/tick-executor.token"
printf 'helper-secret-token-1234567890abcdef12345678\n' > "$F_POL/appdata/secrets/code-worktree-helper.token"
printf 'store-secret-token-1234567890abcdef123456789\n' > "$F_POL/appdata/config/project-store.token"
chmod 0600 "$F_POL/appdata/config/offsite-backup.key" \
           "$F_POL/appdata/config/hermes-dashboard.token" \
           "$F_POL/appdata/config/n8n-owner-login.json" \
           "$F_POL/appdata/config/project-store.token"
chmod 0640 "$F_POL/appdata/secrets/tick-executor.token" "$F_POL/appdata/secrets/code-worktree-helper.token"

cat > "$F_POL/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      NOEVIA_PROJECT_STORE_TOKEN_FILE: /run/project-store/token
    volumes:
      - ${F_POL}/appdata/config/project-store.token:/run/project-store/token:ro
      - ${F_POL}/appdata/secrets/tick-executor.token:/run/tick-executor-secrets/token:ro
      - ${F_POL}/appdata/secrets/code-worktree-helper.token:/run/code-worktree-helper-secrets/token:ro
YAML

# 5.1 plan derives web-only secrets as want_uid:want_gid 0400 and shared secrets as 0:want_gid 0440
pol_plan="$T/pol_plan.tsv"; pol_rest="$T/pol_rest.tsv"
pol_rc=0
pol_out="$(bash "$PREP" plan --mode unprivileged --appdata "$F_POL/appdata" --compose-dir "$F_POL/compose" --uid "$MY_UID" --gid "$MY_GID" --plan-out "$pol_plan" --restore-out "$pol_rest" 2>&1)" || pol_rc=$?
if [ "$pol_rc" -eq 0 ] \
  && grep -qFx "$(printf 'CHOWN_CHMOD\toffsite_backup_key\t%s:%s\t0600\t%s:%s\t0400\t%s/appdata/config/offsite-backup.key' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$F_POL")" "$pol_plan" \
  && grep -qFx "$(printf 'CHOWN_CHMOD\thermes_dashboard_token\t%s:%s\t0600\t%s:%s\t0400\t%s/appdata/config/hermes-dashboard.token' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$F_POL")" "$pol_plan" \
  && grep -qFx "$(printf 'CHOWN_CHMOD\tn8n_owner_login\t%s:%s\t0600\t%s:%s\t0400\t%s/appdata/config/n8n-owner-login.json' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$F_POL")" "$pol_plan" \
  && grep -qFx "$(printf 'CHOWN_CHMOD\tproject_store_token\t%s:%s\t0600\t%s:%s\t0400\t%s/appdata/config/project-store.token' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$F_POL")" "$pol_plan" \
  && grep -qFx "$(printf 'CHOWN_CHMOD\ttick_executor_token\t%s:%s\t0640\t0:%s\t0440\t%s/appdata/secrets/tick-executor.token' "$MY_UID" "$MY_GID" "$MY_GID" "$F_POL")" "$pol_plan" \
  && grep -qFx "$(printf 'CHOWN_CHMOD\tcode_worktree_helper_token\t%s:%s\t0640\t0:%s\t0440\t%s/appdata/secrets/code-worktree-helper.token' "$MY_UID" "$MY_GID" "$MY_GID" "$F_POL")" "$pol_plan"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - 5.1: reader-derived plan rows mismatch (rc=$pol_rc): $pol_out" >&2
  FAIL=$((FAIL + 1))
fi

# 5.2 check REJECTS 0440 and 0640 on EVERY web-only secret (matching noevia-server (mode & 0o077)==0)
F_POL_CHK="$T/f_pol_chk"; make_fixture "$F_POL_CHK"
printf 'store-secret-token-1234567890abcdef123456789\n' > "$F_POL_CHK/appdata/config/project-store.token"
chmod 0400 "$F_POL_CHK/appdata/config/project-store.token"
cat > "$F_POL_CHK/compose/docker-compose.override.yml" <<YAML
services:
  web:
    environment:
      NOEVIA_PROJECT_STORE_TOKEN_FILE: /run/project-store/token
    volumes:
      - ${F_POL_CHK}/appdata/config/project-store.token:/run/project-store/token:ro
YAML

run_t "5.2a: web-only secrets at 0400 pass check" 0 \
  bash "$PREP" check --mode unprivileged --appdata "$F_POL_CHK/appdata" --compose-dir "$F_POL_CHK/compose" --uid "$MY_UID" --gid "$MY_GID"

for pair in \
  "offsite_backup_key:$F_POL_CHK/appdata/config/offsite-backup.key" \
  "hermes_dashboard_token:$F_POL_CHK/appdata/config/hermes-dashboard.token" \
  "n8n_owner_login:$F_POL_CHK/appdata/config/n8n-owner-login.json" \
  "project_store_token:$F_POL_CHK/appdata/config/project-store.token"; do
  cat_k="${pair%%:*}"
  f_k="${pair#*:}"
  for bad_m in 0440 0640; do
    chmod "$bad_m" "$f_k"
    run_t_match "5.2b: web-only ${cat_k} mode ${bad_m} refused by check" 1 \
      "${cat_k}:insecure_mode_${bad_m}_expected_owner_only_0400_or_0600" \
      bash "$PREP" check --mode unprivileged --appdata "$F_POL_CHK/appdata" --compose-dir "$F_POL_CHK/compose" --uid "$MY_UID" --gid "$MY_GID"
  done
  chmod 0600 "$f_k"
  run_t "5.2c: web-only ${cat_k} mode 0600 accepted by check" 0 \
    bash "$PREP" check --mode unprivileged --appdata "$F_POL_CHK/appdata" --compose-dir "$F_POL_CHK/compose" --uid "$MY_UID" --gid "$MY_GID"
  chmod 0400 "$f_k"
done

# 5.3 egress current.key non-0440 (e.g. 0400 or 0640) refused by check (matching egress-proxy keyfile.rs)
for bad_eg in 0400 0640; do
  chmod "$bad_eg" "$F_POL_CHK/egress/current.key"
  run_t_match "5.3: egress current.key mode ${bad_eg} refused by check" 1 \
    "egress_control_key:expected_${MY_UID}_${MY_GID}_0440_got_${MY_UID}_${MY_GID}_${bad_eg}" \
    bash "$PREP" check --mode unprivileged --appdata "$F_POL_CHK/appdata" --compose-dir "$F_POL_CHK/compose" --uid "$MY_UID" --gid "$MY_GID"
done
chmod 0440 "$F_POL_CHK/egress/current.key"

# 5.4 egress_control directory non-0750 (e.g. 0770 or 0700) refused by check
for bad_egd in 0770 0700; do
  chmod "$bad_egd" "$F_POL_CHK/egress"
  run_t_match "5.4: egress_control dir mode ${bad_egd} refused by check" 1 \
    "egress_control:expected_${MY_UID}_${MY_GID}_0750_got_${MY_UID}_${MY_GID}_${bad_egd}" \
    bash "$PREP" check --mode unprivileged --appdata "$F_POL_CHK/appdata" --compose-dir "$F_POL_CHK/compose" --uid "$MY_UID" --gid "$MY_GID"
done
chmod 0750 "$F_POL_CHK/egress"

# 5.5 n8n retired: unmounting n8n-owner-login.json from compose passes check even if archived file remains on disk
F_N8N_OFF="$T/f_n8n_retired"
make_fixture "$F_N8N_OFF"
sed -i.bak '/n8n-owner-login\.json/d' "$F_N8N_OFF/compose/docker-compose.yml"
command rm -f "$F_N8N_OFF/compose/docker-compose.yml.bak"
chmod 0644 "$F_N8N_OFF/appdata/config/n8n-owner-login.json"
run_t "5.5: unmounted n8n-owner-login.json passes check even with 0644 archived file on disk" 0 \
  bash "$PREP" check --mode unprivileged --appdata "$F_N8N_OFF/appdata" --compose-dir "$F_N8N_OFF/compose" --uid "$MY_UID" --gid "$MY_GID"

echo "test-prep-web-nonroot: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
