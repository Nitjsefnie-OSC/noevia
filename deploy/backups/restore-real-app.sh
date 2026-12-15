#!/usr/bin/env bash
# restore-real-app.sh: end-to-end real-app restore-startup reconcile drill (Priority 6A / noevia#3586).
# SYNTHETIC DATA ONLY. Never touches any live path, live backup, Diary store, real key or live port.
#
# Flow:
#   1. Seed a throwaway UI_DATA_DIR using the REAL noevia-server binary on a loopback ephemeral port:
#      create admin account, synthetic provider key (sealed by secrets.key), synthetic project, chat
#      transcript, non-admin member session, searchable project file, n8n workflow export, and
#      in-flight agent runs + Code/Browser task journals (including tasks that already sent external
#      effects before the backup).
#   2. Back up through the REAL #3586/#3775 encryption hook (backup-crypt-postrun.sh + encrypt-lib.sh)
#      using two throwaway post-quantum age keys in memory-backed storage (DELETE=1 in sandbox).
#   3. Destroy the source directory, decrypt and verify checksums into a fresh isolated directory
#      (also verifying second recipient key and missing/wrong key refusal).
#   4. Start the REAL noevia-server binary on a fresh loopback ephemeral port over the restored
#      UI_DATA_DIR beside a loopback mock inference/external-effect sink and assert:
#      - restored in-flight tasks and runs come up as needs_reconcile/interrupted and are not re-executed;
#      - workflows import (n8n workflow archive with active=0 + live POST /api/import/conversations);
#      - the index answers (workspace, project file search, chat transcript search, SQLite integrity);
#      - permissions are correct (file modes/hashes, secrets.key unseals provider key, RBAC 401/403/404);
#      - the app reports healthy (/api/ready, /api/setup/status, /api/health).
#   5. Record the measured RTO for this exact synthetic dataset size (no extrapolation) and write a report.
#
# Usage: bash restore-real-app.sh [--bin <noevia-server>] [--report <dir>] [--workdir <dir>] [--blob-mb N] [--keep]
#   REAL_FAULT=none|corrupt|missing_key|replay_external|corrupt_journal
# Exit 0 only when every check passes. Prints names, counts, sizes, timings and hashes; never secrets.
set -uo pipefail
umask 027

HERE="$(cd -- "$(dirname -- "$0")" && pwd)"
LIB="$HERE/restore-real-app-lib.py"
BIN="${NOEVIA_SERVER_BIN:-}"
REPORT=""
WORK=""
BLOB=4
KEEP=0

while [ $# -gt 0 ]; do
  case "$1" in
    --bin) BIN=$2; shift 2 ;;
    --report) REPORT=$2; shift 2 ;;
    --workdir) WORK=$2; shift 2 ;;
    --blob-mb) BLOB=$2; shift 2 ;;
    --keep) KEEP=1; shift ;;
    -h|--help) sed -n '2,27p' "$0"; exit 0 ;;
    *) echo "restore-real-app: unknown option $1" >&2; exit 2 ;;
  esac
done

FAULT="${REAL_FAULT:-none}"
case "$FAULT" in
  none|corrupt|missing_key|replay_external|corrupt_journal) ;;
  *) echo "restore-real-app: unsupported REAL_FAULT '$FAULT'" >&2; exit 2 ;;
esac

unset FIX_ID_DIR FIX_ID1 FIX_ID2 FIX_ID3 CRYPT_CONF
. "$HERE/tests/crypt-fixture.sh"

# Locate noevia-server binary if not explicitly provided.
if [ -z "$BIN" ]; then
  repo_root="$(cd "$HERE/../.." && pwd)"
  for cand in \
    "${CARGO_TARGET_DIR:-}/debug/noevia-server" \
    "${CARGO_TARGET_DIR:-}/release/noevia-server" \
    "$repo_root/rs/target/debug/noevia-server" \
    "$repo_root/rs/target/release/noevia-server"; do
    if [ -n "$cand" ] && [ -x "$cand" ]; then
      BIN="$cand"
      break
    fi
  done
fi
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "restore-real-app: noevia-server binary not found (pass --bin or NOEVIA_SERVER_BIN)" >&2; exit 3; }

need() { command -v "$1" >/dev/null 2>&1 || { echo "restore-real-app: $1 not found" >&2; exit 3; }; }
crypt_fixture_tools || exit 3
need tar
need sha256sum
need jq

# Pick a python3 that can handle zstd when the zstd CLI is absent.
PY=""
if command -v zstd >/dev/null 2>&1; then
  ZMODE=bin
  PY="$(command -v python3 || true)"
else
  ZMODE=py
  for cand in python3 /usr/bin/python3 python3.14; do
    if command -v "$cand" >/dev/null 2>&1 && "$cand" -c 'import compression.zstd, sqlite3' 2>/dev/null; then
      PY="$(command -v "$cand")"
      break
    fi
  done
fi
[ -n "$PY" ] && [ -x "$PY" ] || { echo "restore-real-app: need python3 (and zstd or Python 3.14+ compression.zstd)" >&2; exit 3; }
"$PY" -c 'import sqlite3' 2>/dev/null || { echo "restore-real-app: python3 sqlite3 missing" >&2; exit 3; }

zcreate() {
  if [ "$ZMODE" = bin ]; then
    tar -I zstd --numeric-owner -cf "$1" -C "$2" "$3"
  else
    "$PY" "$LIB" zcreate "$1" "$2" "$3"
  fi
}
zextract() {
  if [ "$ZMODE" = bin ]; then
    tar -I zstd -xpf "$1" -C "$2"
  else
    "$PY" "$LIB" zextract "$1" "$2"
  fi
}

ms() { "$PY" -c 'import time; print(int(time.time()*1000))'; }
hex() { "$PY" -c "import secrets; print(secrets.token_hex($1))"; }

validate_safe_path() {
  local label=$1 raw=$2 canon
  if [ -z "$raw" ] || ! [[ "$raw" =~ ^[A-Za-z0-9_./:@+,=%-]+$ ]]; then
    echo "restore-real-app: $label contains unsafe characters (allowed: [A-Za-z0-9_./:@+,=%-])" >&2
    exit 2
  fi
  # Refuse a symlink anywhere in the path: the final component (in any spelling: "x/", "x/.", "x//."),
  # and every parent directory. The path is made absolute and normalised first, then each existing
  # prefix is checked with lstat.
  if ! "$PY" -c '
import os, sys
p = os.path.normpath(os.path.join(os.getcwd(), sys.argv[1]))
parts = p.split(os.sep)
cur = os.sep
for part in parts[1:]:
    cur = os.path.join(cur, part)
    if os.path.islink(cur):
        sys.exit(1)
' "$raw"; then
    echo "restore-real-app: $label must not be a symlink or sit under one" >&2
    exit 2
  fi
  canon="$("$PY" -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$raw")" || {
    echo "restore-real-app: failed to canonicalize $label" >&2
    exit 2
  }
  if [ -z "$canon" ] || ! [[ "$canon" =~ ^[A-Za-z0-9_./:@+,=%-]+$ ]]; then
    echo "restore-real-app: canonical $label contains unsafe characters" >&2
    exit 2
  fi
  case "$canon" in
    /|/var/lib/noevia|/var/lib/noevia/*|/var/lib/noevia-*|    /run|/run/*|/var/run|/var/run/*|    /mnt/disk3/noevia-backups|/mnt/disk3/noevia-backups/*|    /mnt/docker/appdata|/mnt/docker/appdata/*|    /boot|/boot/*|/etc|/etc/*|/srv|/srv/*|/usr|/usr/*|    /proc|/proc/*|/sys|/sys/*|/dev|/dev/*|/root|/root/*)
      echo "restore-real-app: $label refuses live/system path '$canon'" >&2
      exit 2
      ;;
  esac
}

assert_shm_keys() {
  local p canon
  [ -n "${FIX_ID_DIR:-}" ] && [ -d "$FIX_ID_DIR" ] && [ ! -L "$FIX_ID_DIR" ] || return 1
  for p in "$FIX_ID_DIR" "${FIX_ID1:-}" "${FIX_ID2:-}" "${FIX_ID3:-}"; do
    [ -n "$p" ] && [ ! -L "$p" ] || return 1
    canon="$("$PY" -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$p")" || return 1
    case "$canon" in
      /dev/shm/*) ;;
      *) return 1 ;;
    esac
  done
  return 0
}

if [ -n "$REPORT" ]; then
  validate_safe_path "--report" "$REPORT"
fi
if [ -z "$WORK" ]; then
  validate_safe_path "TMPDIR" "${TMPDIR:-/tmp}"
  WORK="$(mktemp -d "${TMPDIR:-/tmp}/restore-real-app.XXXXXX")" || { echo "restore-real-app: mktemp failed" >&2; exit 2; }
  validate_safe_path "--workdir" "$WORK"
else
  validate_safe_path "--workdir" "$WORK"
  [ ! -e "$WORK" ] || { [ -d "$WORK" ] && [ -z "$(ls -A "$WORK")" ]; } || { echo "restore-real-app: --workdir must be new or empty" >&2; exit 2; }
  mkdir -p "$WORK" || { echo "restore-real-app: cannot create --workdir" >&2; exit 2; }
fi
WORK="$(cd "$WORK" && pwd -P)" || { echo "restore-real-app: cannot enter --workdir" >&2; exit 2; }
validate_safe_path "--workdir" "$WORK"

PIDS=()
stop_pid() {
  local p=$1
  [ -n "$p" ] || return 0
  if kill -0 "$p" 2>/dev/null; then
    kill -TERM "$p" 2>/dev/null || true
    for _ in $(seq 1 40); do
      kill -0 "$p" 2>/dev/null || break
      sleep 0.1
    done
    kill -KILL "$p" 2>/dev/null || true
    wait "$p" 2>/dev/null || true
  fi
}
cleanup() {
  local p
  for p in "${PIDS[@]}"; do stop_pid "$p"; done
  crypt_fixture_cleanup
  if [ "$KEEP" = 0 ]; then
    chmod -R u+rwX "$WORK" 2>/dev/null || true
    rm -rf -- "${WORK:?}"
  fi
}
trap cleanup EXIT

RES="$WORK/results.tsv"
: >"$RES"
passes=0
fails=0
rec() {
  printf '%s\t%s\t%s\n' "$1" "$2" "$3" >>"$RES"
  echo "$2 $1: $3"
  if [ "$2" = PASS ]; then passes=$((passes + 1)); else fails=$((fails + 1)); fi
}

SRC="$WORK/live"
SET_ROOT="$WORK/fixture"
DEST="$WORK/restored"
DEC="$WORK/dec"
PRIV="$WORK/priv"
OUT="$WORK/out"
mkdir -p "$SRC/noevia-web/ui-data" "$SRC/n8n" "$PRIV" "$OUT" "$WORK/home" "$WORK/tmp"
chmod 700 "$PRIV" "$WORK/home" "$WORK/tmp"

# Synthetic secrets (never printed or logged)
printf 'qa-real-restore-%s' "$(hex 24)" >"$PRIV/ui-token"
printf 'qa-real-wrong-%s' "$(hex 24)" >"$PRIV/wrong-token"
printf 'qa-real-pass-%s' "$(hex 16)" >"$PRIV/owner-password"
printf 'sk-synth-6a-%s' "$(hex 24)" >"$PRIV/provider-key"
chmod 600 "$PRIV/"*
PROVIDER_TAIL="$(tail -c 4 "$PRIV/provider-key")"

http_json() {
  "$PY" "$LIB" http "$@"
}
status_of() { jq -r '.status // 0' <<<"$1"; }
body_of() { jq -r '.body // ""' <<<"$1"; }

start_mock() {
  local port=$1 sink=$2 ready=$3 log=$4
  : >"$sink"
  rm -f "$ready"
  "$PY" "$LIB" mock-server "$port" "$sink" "$ready" >"$log" 2>&1 &
  local pid=$!
  PIDS+=("$pid")
  for _ in $(seq 1 50); do
    [ -f "$ready" ] && { echo "$pid"; return 0; }
    kill -0 "$pid" 2>/dev/null || return 1
    sleep 0.1
  done
  return 1
}

run_noevia_tool() {
  local data_dir=$1; shift
  env -i \
    PATH="$PATH" \
    HOME="$WORK/home" \
    TMPDIR="$WORK/tmp" \
    LANG=C.UTF-8 \
    LC_ALL=C.UTF-8 \
    UI_DATA_DIR="$data_dir" \
    "$BIN" "$@"
}

start_noevia() {
  local data_dir=$1 port=$2 mock_port=$3 log=$4
  local tok start_id
  tok="$(cat "$PRIV/ui-token")"
  start_id="$(hex 16)"
  env -i \
    PATH="$PATH" \
    HOME="$WORK/home" \
    TMPDIR="$WORK/tmp" \
    LANG=C.UTF-8 \
    LC_ALL=C.UTF-8 \
    UI_DATA_DIR="$data_dir" \
    UI_HOST="127.0.0.1" \
    UI_PORT="$port" \
    NOEVIA_FRONT_ONLY=1 \
    NOEVIA_LEGACY_UPSTREAM="http://127.0.0.1:1" \
    UI_AUTH_TOKEN="$tok" \
    LEGACY_AUTH_COMPAT=true \
    PUBLIC_ORIGIN="http://127.0.0.1:$port" \
    INFERENCE_BASE_URL="http://127.0.0.1:$mock_port" \
    NOEVIA_AGENTS_FEED=1 \
    NOEVIA_PROJECT_TEXT_SEARCH=1 \
    NOEVIA_RUST_CHAT_FACTS=1 \
    NOEVIA_CODE_EXECUTOR=rust \
    NOEVIA_FEATURE_CODE_HARNESS=true \
    NOEVIA_BROWSER_EXECUTOR=rust \
    NOEVIA_RUST_TASK_FACTS=1 \
    NOEVIA_RUST_BROWSER=1 \
    NOEVIA_BROWSER_ENGINE="ws://127.0.0.1:1" \
    NOEVIA_FEATURE_BROWSER_EXECUTOR=true \
    NOEVIA_START_ID="$start_id" \
    "$BIN" >"$log" 2>&1 &
  local pid=$!
  PIDS+=("$pid")
  echo "$pid"
}

wait_ready() {
  local base=$1 pid=$2 secs=${3:-25}
  local deadline=$(( $(date +%s) + secs ))
  while :; do
    kill -0 "$pid" 2>/dev/null || return 1
    local ans
    ans="$(http_json "$base" GET /api/ready)"
    if [ "$(status_of "$ans")" = 200 ] && body_of "$ans" | jq -e '.ready == true' >/dev/null 2>&1; then
      return 0
    fi
    [ "$(date +%s)" -ge "$deadline" ] && return 1
    sleep 0.2
  done
}

# ============================================================================
# 1. SEED via the REAL noevia-server binary (Instance A, loopback only)
# ============================================================================
t_seed0=$(ms)
run_noevia_tool "$SRC/noevia-web/ui-data" --ensure-secrets-key >"$OUT/seed-key.log" 2>&1 || { echo "seed --ensure-secrets-key failed"; exit 3; }
run_noevia_tool "$SRC/noevia-web/ui-data" --ensure-schema >"$OUT/seed-schema.log" 2>&1 || { echo "seed --ensure-schema failed"; exit 3; }

MOCK_A_PORT="$("$PY" "$LIB" free-port)"
PORT_A="$("$PY" "$LIB" free-port)"
MOCK_A_PID="$(start_mock "$MOCK_A_PORT" "$OUT/mock-a-sink.log" "$OUT/mock-a.ready" "$OUT/mock-a.log")" || { echo "mock A failed"; exit 3; }
SRV_A_PID="$(start_noevia "$SRC/noevia-web/ui-data" "$PORT_A" "$MOCK_A_PORT" "$OUT/srv-a.log")"
BASE_A="http://127.0.0.1:$PORT_A"
wait_ready "$BASE_A" "$SRV_A_PID" 30 || { echo "seed server A not ready"; tail -n 30 "$OUT/srv-a.log" >&2; exit 3; }

# Complete first-run setup to create real admin qa-owner
SETUP_CODE_FILE="$SRC/noevia-web/ui-data/first-run-setup-code"
[ -s "$SETUP_CODE_FILE" ] || { echo "missing first-run-setup-code"; exit 3; }
CODE="$(tr -d '\n' <"$SETUP_CODE_FILE")" PW="$(cat "$PRIV/owner-password")" \
  jq -nc '{setupCode:env.CODE, username:"qa-owner", password:env.PW, diaryEnabled:false}' >"$PRIV/setup-body.json"
ans="$(http_json "$BASE_A" POST /api/setup/complete - - "$PRIV/setup-body.json")"
[ "$(status_of "$ans")" = 201 ] || { echo "setup failed: $ans" >&2; exit 3; }

# Read owner uid
ans="$(http_json "$BASE_A" GET /api/auth/session "$PRIV/ui-token")"
OWNER_UID="$(body_of "$ans" | jq -r '.user.id // .id // empty')"
[ -n "$OWNER_UID" ] || { echo "owner uid missing: $ans" >&2; exit 3; }

# Enable agents for qa-owner
jq -nc --arg u "$OWNER_UID" '{enabled:true, allowedUsers:[$u], globalTokenCapPerDay:300000}' >"$PRIV/agents-admin.json"
ans="$(http_json "$BASE_A" PUT /api/admin/agents "$PRIV/ui-token" - "$PRIV/agents-admin.json")"
[ "$(status_of "$ans")" = 200 ] || { echo "admin agents PUT failed: $ans" >&2; exit 3; }

# Store synthetic provider key via API (sealed by secrets.key)
KEY="$(cat "$PRIV/provider-key")" MOCK_P="$MOCK_A_PORT" \
  jq -nc '{label:"Synthetic Restore Provider", baseUrl:("http://127.0.0.1:"+env.MOCK_P+"/v1"), apiKey:env.KEY, defaultModel:"synthetic-restore-model"}' >"$PRIV/prov-body.json"
ans="$(http_json "$BASE_A" POST /api/providers "$PRIV/ui-token" - "$PRIV/prov-body.json")"
PROVIDER_ID="$(body_of "$ans" | jq -r '.id // empty')"
[[ "$(status_of "$ans")" =~ ^20[01]$ ]] && [ -n "$PROVIDER_ID" ] || { echo "provider POST failed: $ans" >&2; exit 3; }

# Create synthetic project via API
jq -nc '{name:"Synthetic Restore Project"}' >"$PRIV/proj-body.json"
ans="$(http_json "$BASE_A" POST /api/projects "$PRIV/ui-token" - "$PRIV/proj-body.json")"
PROJECT_ID="$(body_of "$ans" | jq -r '.id // .project.id // empty')"
[[ "$(status_of "$ans")" =~ ^20[01]$ ]] && [ -n "$PROJECT_ID" ] || { echo "project POST failed: $ans" >&2; exit 3; }

# Import a synthetic conversation so chat search index has pre-backup content
jq -nc '{
  format: "noevia-conversations-v1",
  chats: [{
    id: "c-synth-seed-1",
    title: "Synthetic Quartz Ledger Conversation",
    project: "Synthetic Restore Project",
    history: [
      {role: "user", content: "Record synthetic quartz ledger beacon 6a for restore index test."},
      {role: "assistant", content: "Recorded synthetic quartz ledger beacon 6a in project history."}
    ]
  }]
}' >"$PRIV/seed-conv.json"
ans="$(http_json "$BASE_A" POST /api/import/conversations "$PRIV/ui-token" - "$PRIV/seed-conv.json")"
[ "$(status_of "$ans")" = 200 ] || { echo "seed import failed: $ans" >&2; exit 3; }

# Stop Instance A cleanly before offline synthetic task/run seeding and backup
stop_pid "$SRV_A_PID"
stop_pid "$MOCK_A_PID"

# Seed offline synthetic tasks, runs (including already-sent external effects), member session, project file, workflow
"$PY" "$LIB" seed-offline "$SRC" "$OWNER_UID" "$PROJECT_ID" "$BLOB" "$OUT/meta.json" "$PRIV/member-cookie" >"$OUT/seed-offline.txt" || { echo "seed-offline failed" >&2; exit 3; }
"$PY" "$LIB" manifest "$SRC" "$OUT/src-manifest.json" >"$OUT/src-manifest.txt"
src_bytes="$(du -sb "$SRC" | cut -f1)"

# ============================================================================
# 2. BACKUP through the REAL #3586/#3775 encryption hook
# ============================================================================
t_bk0=$(ms)
crypt_fixture "$SET_ROOT" 1 || { echo "crypt_fixture failed"; exit 3; }
if assert_shm_keys; then
  rec key.shm PASS "throwaway age keys reside in memory-backed /dev/shm"
else
  echo "restore-real-app: throwaway age keys must live under /dev/shm (got FIX_ID_DIR='${FIX_ID_DIR:-}')" >&2
  exit 3
fi
R="$SET_ROOT/backups"
SET="$R/ab_$(date +%Y%m%d)_041000"
mkdir -m 750 "$SET"

for c in noevia-web n8n; do
  zcreate "$SET/$c.tar.zst" "$SRC" "$c"
done
echo "[drill] backup done" >"$SET/backup.log"
echo '{"destination":"synthetic"}' >"$SET/config.json"
(cd "$SET" && for f in *; do [ "$f" = checksums.sha256 ] || sha256sum "$f"; done >checksums.sha256)
chmod 640 "$SET/"*

t_enc0=$(ms)
env -i \
  PATH="$PATH" \
  HOME="$WORK/home" \
  TMPDIR="$WORK/tmp" \
  LANG=C.UTF-8 \
  LC_ALL=C.UTF-8 \
  CRYPT_TEST=1 \
  CRYPT_CONF="$SET_ROOT/crypt.conf" \
  bash "$HERE/backup-crypt-postrun.sh" post-run "$SET" true >"$OUT/postrun.out" 2>&1
enc_rc=$?
t_enc1=$(ms)

sweep="$(cat "$SET_ROOT/state/last-sweep" 2>/dev/null || true)"
nage="$(find "$SET" -maxdepth 1 -name '*.age' | wc -l | tr -d ' ')"
nplain="$(find "$SET" -maxdepth 1 -name '*.tar.zst' | wc -l | tr -d ' ')"
set_bytes="$(du -sb "$SET" | cut -f1)"
if [ "$enc_rc" = 0 ] && [ "$nage" -ge 2 ] && [ "$nplain" = 0 ] && grep -q 'failed=0 scan_rc=0' <<<"$sweep" && [ -s "$SET/checksums.plain.sha256" ]; then
  rec backup.encrypt PASS "production post-run hook: $nage .age archives encrypted, $nplain plaintext left, scan clean; set=${set_bytes}B"
else
  rec backup.encrypt FAIL "hook rc=$enc_rc age=$nage plain=$nplain sweep=[$sweep]"
fi

# ============================================================================
# 3. DISASTER & ISOLATED RESTORE (RTO clock starts here!)
# ============================================================================
t_disaster=$(ms)
rm -rf "$SRC"

mkdir -p "$DEC" "$DEST"
chmod 750 "$DEC" "$DEST"

# Decrypt with recipient key 1 and verify SHA-256 checksums
t_r0=$(ms)
dec_ok=1
for f in "$SET"/*.age; do
  base="$(basename "$f" .age)"
  if ! "$FIX_AGE" -d -i "$FIX_ID1" -o "$DEC/$base" "$f" 2>>"$OUT/restore1.err"; then
    dec_ok=0
  fi
done
if [ "$dec_ok" = 1 ] && (cd "$DEC" && grep -E "\.tar\.zst$" "$SET/checksums.plain.sha256" | sha256sum -c - >"$OUT/plain-sha.out" 2>&1); then
  for c in noevia-web n8n; do
    zextract "$DEC/$c.tar.zst" "$DEST" || dec_ok=0
  done
else
  dec_ok=0
fi
t_r1=$(ms)

if [ "$dec_ok" = 1 ]; then
  rec restore.decrypt PASS "key 1 decrypted all archives, SHA-256 checksums verified, extracted into fresh dir"
else
  rec restore.decrypt FAIL "decrypt/checksum/extract failed"
fi

# Key recovery procedure: key 2 alone decrypts; wrong/missing key 3 fails with no output
rm -f "$OUT/key2-test" "$OUT/key3-test"
if "$FIX_AGE" -d -i "$FIX_ID2" -o "$OUT/key2-test" "$SET/noevia-web.tar.zst.age" 2>/dev/null \
   && cmp -s "$OUT/key2-test" "$DEC/noevia-web.tar.zst"; then
  rec key.recovery.second PASS "second throwaway recipient key decrypts byte-identical archive"
else
  rec key.recovery.second FAIL "second recipient key failed"
fi
rm -f "$OUT/key2-test"

"$FIX_AGE" -d -i "$FIX_ID3" -o "$OUT/key3-test" "$SET/noevia-web.tar.zst.age" 2>/dev/null
wrong_age_rc=$?
if [ "$wrong_age_rc" != 0 ] && [ ! -e "$OUT/key3-test" ]; then
  rec key.wrong_age PASS "non-recipient age key refused (rc=$wrong_age_rc, no output written)"
else
  rec key.wrong_age FAIL "non-recipient age key unexpectedly succeeded (rc=$wrong_age_rc)"
fi

# ---- Fault injection hooks (synthetic faults applied to restored tree before app start) ----
RESTORED_UI="$DEST/noevia-web/ui-data"
RUN_DONE="$(jq -r .run_done "$OUT/meta.json")"
RUN_QUEUED="$(jq -r .run_queued "$OUT/meta.json")"
RUN_EXTERNAL="$(jq -r .run_external "$OUT/meta.json")"
RUN_STARTED="$(jq -r .run_started "$OUT/meta.json")"
TASK_CODE_EXT="$(jq -r .task_code_ext "$OUT/meta.json")"
TASK_CODE_WAIT="$(jq -r .task_code_wait "$OUT/meta.json")"
TASK_BROWSER_RUN="$(jq -r .task_browser_run "$OUT/meta.json")"
TASK_CODE_DONE="$(jq -r .task_code_done "$OUT/meta.json")"
WF_DIGEST="$(jq -r .workflow_digest "$OUT/meta.json")"

if [ "$FAULT" = corrupt ]; then
  printf 'CORRUPTED-SQLITE-HEADER-BY-FAULT' | dd of="$RESTORED_UI/cowork.db" bs=1 seek=0 conv=notrunc 2>/dev/null
  printf '{corrupted-journal-line-1\n{corrupted-journal-line-2\n' >>"$RESTORED_UI/users/$OWNER_UID/jobs/$TASK_CODE_EXT.jsonl"
elif [ "$FAULT" = corrupt_journal ]; then
  printf '{corrupted-journal-line-1\n{corrupted-journal-line-2\n' >>"$RESTORED_UI/users/$OWNER_UID/jobs/$TASK_CODE_EXT.jsonl"
elif [ "$FAULT" = missing_key ]; then
  rm -f "$RESTORED_UI/secrets.key"
fi

# ---- Pre-start manifest & permission verification ----
"$PY" "$LIB" manifest "$DEST" "$OUT/dst-manifest.json" >"$OUT/dst-manifest.txt"
if "$PY" "$LIB" compare-manifest "$OUT/src-manifest.json" "$OUT/dst-manifest.json" >"$OUT/manifest-diff.txt" 2>&1; then
  rec perms.files PASS "all restored file hashes and modes match pre-backup manifest (secrets.key 0600, private 0700)"
else
  rec perms.files FAIL "$(head -n 3 "$OUT/manifest-diff.txt" | tr '\n' '; ')"
fi

# Verify restored SQLite integrity before boot (and schema check)
if "$PY" "$LIB" db-integrity "$RESTORED_UI/cowork.db" >"$OUT/db-cowork.txt" 2>&1 \
   && "$PY" "$LIB" db-integrity "$RESTORED_UI/agents.db" >"$OUT/db-agents.txt" 2>&1; then
  rec index.db_integrity PASS "SQLite PRAGMA integrity_check ok on restored cowork.db and agents.db"
else
  rec index.db_integrity FAIL "SQLite integrity_check failed"
fi

# ============================================================================
# 4. START REAL noevia-server BINARY (Instance B) ON RESTORED DATA DIR
# ============================================================================
MOCK_B_PORT="$("$PY" "$LIB" free-port)"
PORT_B="$("$PY" "$LIB" free-port)"
SINK_B="$OUT/external-sink.log"
MOCK_B_PID="$(start_mock "$MOCK_B_PORT" "$SINK_B" "$OUT/mock-b.ready" "$OUT/mock-b.log")" || { echo "mock B failed"; exit 3; }

# Always run --ensure-schema before Instance B (matches native supervisor boot; fails closed on corrupted cowork.db).
if run_noevia_tool "$RESTORED_UI" --ensure-schema >"$OUT/boot-schema.log" 2>&1; then
  schema_ok=1
else
  schema_ok=0
fi

SRV_B_PID="$(start_noevia "$RESTORED_UI" "$PORT_B" "$MOCK_B_PORT" "$OUT/srv-b.log")"
BASE_B="http://127.0.0.1:$PORT_B"

if [ "$schema_ok" = 1 ] && wait_ready "$BASE_B" "$SRV_B_PID" 15; then
  t_ready=$(ms)
  rec app.ready PASS "real noevia-server GET /api/ready -> 200 ready=true on freshly restored UI_DATA_DIR"
else
  t_ready=$(ms)
  rec app.ready FAIL "real noevia-server refused or failed /api/ready (schema_ok=$schema_ok)"
fi

# Only run HTTP API assertions when Instance B reached /api/ready 200
if [ "$(awk -F'\t' '$1=="app.ready"{print $2}' "$RES")" = PASS ]; then
  # ---- Health checks ----
  ans="$(http_json "$BASE_B" GET /api/setup/status)"
  if [ "$(status_of "$ans")" = 200 ] && body_of "$ans" | jq -e '.configured == true' >/dev/null 2>&1; then
    rec app.setup_status PASS "GET /api/setup/status -> 200 configured=true"
  else
    rec app.setup_status FAIL "status=$(status_of "$ans")"
  fi

  ans="$(http_json "$BASE_B" GET /api/health "$PRIV/ui-token")"
  if [ "$(status_of "$ans")" = 200 ] && body_of "$ans" | jq -e '.inferenceUp == true' >/dev/null 2>&1; then
    rec app.health PASS "GET /api/health -> 200 inferenceUp=true"
  else
    rec app.health FAIL "status=$(status_of "$ans") body=$(body_of "$ans" | head -c 160)"
  fi

  # ---- Startup reconcile: agents.db runs + audit ----
  ans_ext="$(http_json "$BASE_B" GET "/api/agents/runs/$RUN_EXTERNAL" "$PRIV/ui-token")"
  ans_runs="$(http_json "$BASE_B" GET "/api/agents/runs" "$PRIV/ui-token")"
  ans_q="$(http_json "$BASE_B" GET "/api/agents/runs/$RUN_QUEUED" "$PRIV/ui-token")"
  ans_done="$(http_json "$BASE_B" GET "/api/agents/runs/$RUN_DONE" "$PRIV/ui-token")"
  ans_started="$(http_json "$BASE_B" GET "/api/agents/runs/$RUN_STARTED" "$PRIV/ui-token")"
  ans_sum="$(http_json "$BASE_B" GET /api/agents/summary "$PRIV/ui-token")"
  if [ "$(status_of "$ans_ext")" = 200 ] \
     && body_of "$ans_ext" | jq -e '.state == "interrupted" and .errorCode == "restart" and .reason == "needs_reconcile"' >/dev/null 2>&1 \
     && [ "$(status_of "$ans_runs")" = 200 ] \
     && body_of "$ans_runs" | jq -e --arg id "$RUN_EXTERNAL" '[.runs[]? | select(.id == $id and .state == "interrupted" and .reason == "needs_reconcile")] | length == 1' >/dev/null 2>&1 \
     && body_of "$ans_q" | jq -e '.state == "queued" and .errorCode == null' >/dev/null 2>&1 \
     && body_of "$ans_started" | jq -e '.state == "interrupted" and .errorCode == "restart"' >/dev/null 2>&1 \
     && body_of "$ans_done" | jq -e '.state == "done"' >/dev/null 2>&1 \
     && body_of "$ans_sum" | jq -e '.running <= 1' >/dev/null 2>&1; then
    rec reconcile.agents.runs PASS "external-effect run held (interrupted/needs_reconcile), never-started queued run kept queued (resumes, #3897), started run interrupted, done run preserved, at most the resumed queued run live (running=$(body_of "$ans_sum" | jq -r .running))"
  else
    rec reconcile.agents.runs FAIL "ext=$(body_of "$ans_ext" | jq -c '{state,errorCode,reason}' 2>/dev/null) q=$(body_of "$ans_q" | jq -c '{state,errorCode}' 2>/dev/null) started=$(body_of "$ans_started" | jq -c '{state,errorCode}' 2>/dev/null) done=$(body_of "$ans_done" | jq -c '{state}' 2>/dev/null)"
  fi

  ans_aud="$(http_json "$BASE_B" GET "/api/agents/audit?limit=20" "$PRIV/ui-token")"
  if [ "$(status_of "$ans_aud")" = 200 ] \
     && body_of "$ans_aud" | jq -e --arg id "$RUN_EXTERNAL" '[.entries[]? // .audit[]? | select(.runId == $id and .action == "reconcile" and .outcome == "held" and .detailCode == "needs_reconcile")] | length >= 1' >/dev/null 2>&1; then
    rec reconcile.agents.audit PASS "audit log records reconcile/held/needs_reconcile for external-effect run"
  else
    rec reconcile.agents.audit FAIL "missing reconcile audit row (status=$(status_of "$ans_aud"))"
  fi

  # ---- Startup reconcile: Code and Browser task journals ----
  ans_act="$(http_json "$BASE_B" GET /api/code/active "$PRIV/ui-token")"
  ans_cext="$(http_json "$BASE_B" GET "/api/projects/$PROJECT_ID/code/$TASK_CODE_EXT" "$PRIV/ui-token")"
  ans_cwait="$(http_json "$BASE_B" GET "/api/projects/$PROJECT_ID/code/$TASK_CODE_WAIT" "$PRIV/ui-token")"
  ans_cdone="$(http_json "$BASE_B" GET "/api/projects/$PROJECT_ID/code/$TASK_CODE_DONE" "$PRIV/ui-token")"
  if [ "$(status_of "$ans_act")" = 200 ] \
     && body_of "$ans_act" | jq -e '.total == 0 and (.tasks | length == 0)' >/dev/null 2>&1 \
     && [ "$(status_of "$ans_cext")" = 200 ] \
     && body_of "$ans_cext" | jq -e '.status == "interrupted" and .needsReconcile == true and ((.error // "") | contains("verify before retrying"))' >/dev/null 2>&1 \
     && [ "$(status_of "$ans_cwait")" = 200 ] \
     && body_of "$ans_cwait" | jq -e '.status == "interrupted" and .needsReconcile == true and ((.error // "") | contains("verify before retrying"))' >/dev/null 2>&1 \
     && [ "$(status_of "$ans_cdone")" = 200 ] \
     && body_of "$ans_cdone" | jq -e '.status == "completed"' >/dev/null 2>&1; then
    rec reconcile.tasks.code PASS "active=0; external-effect and waiting_approval code tasks held as interrupted/needs_reconcile; completed preserved"
  else
    rec reconcile.tasks.code FAIL "active=$(status_of "$ans_act")/$(body_of "$ans_act" | jq -c .total 2>/dev/null) ext=$(status_of "$ans_cext")/$(body_of "$ans_cext" | jq -c '{status,error}' 2>/dev/null) wait=$(status_of "$ans_cwait")/$(body_of "$ans_cwait" | jq -c '{status,error}' 2>/dev/null)"
  fi

  ans_br="$(http_json "$BASE_B" GET "/api/projects/$PROJECT_ID/browser/$TASK_BROWSER_RUN" "$PRIV/ui-token")"
  if [ "$(status_of "$ans_br")" = 200 ] && body_of "$ans_br" | jq -e '.status == "interrupted"' >/dev/null 2>&1; then
    rec reconcile.tasks.browser PASS "in-flight browser task held as interrupted at startup"
  else
    rec reconcile.tasks.browser FAIL "status=$(status_of "$ans_br") body=$(body_of "$ans_br" | head -c 120)"
  fi

  # ---- External effect replay check (observe live server + optional replay_external fault) ----
  sleep 2
  if [ "$FAULT" = replay_external ]; then
    # Simulate a broken executor replaying the already-sent external effect against the loopback sink.
    http_json "http://127.0.0.1:$MOCK_B_PORT" POST /external/replay/idem-agent-0001 >/dev/null
  fi
  sink_hits="$(wc -l <"$SINK_B" | tr -d ' ')"
  if [ "$sink_hits" = 0 ]; then
    rec reconcile.no_replay PASS "0 external-effect or unintended completion calls observed on loopback sink after restore startup"
  else
    rec reconcile.no_replay FAIL "observed $sink_hits replayed external call(s) on sink: $(tr '\n' '; ' <"$SINK_B")"
  fi

  # ---- Workflows import (n8n workflow archive + live POST /api/import/conversations) ----
  if "$PY" "$LIB" import-n8n-workflow "$DEST/n8n/workflows/synthetic-daily-brief.json" "$OUT/n8n-restored.db" "$WF_DIGEST" >"$OUT/wf-import.txt" 2>&1; then
    rec workflow.n8n_import PASS "$(cat "$OUT/wf-import.txt")"
  else
    rec workflow.n8n_import FAIL "$(cat "$OUT/wf-import.txt")"
  fi

  ans_imp="$(http_json "$BASE_B" POST /api/import/conversations "$PRIV/ui-token" - "$DEST/noevia-web/config/import-fixture.json")"
  ans_imp_s="$(http_json "$BASE_B" GET "/api/chats/search?q=restored-workflow-beacon" "$PRIV/ui-token")"
  if [ "$(status_of "$ans_imp")" = 200 ] \
     && body_of "$ans_imp" | jq -e '(.imported // 0) >= 1' >/dev/null 2>&1 \
     && [ "$(status_of "$ans_imp_s")" = 200 ] \
     && body_of "$ans_imp_s" | jq -e '(.chats | length) >= 1' >/dev/null 2>&1; then
    rec workflow.app_import PASS "POST /api/import/conversations -> 200 and imported transcript immediately searchable"
  else
    rec workflow.app_import FAIL "import=$(status_of "$ans_imp") search=$(status_of "$ans_imp_s")"
  fi

  # ---- Index answers (workspace, project file search, chat search) ----
  ans_ws="$(http_json "$BASE_B" GET /api/workspace "$PRIV/ui-token")"
  if [ "$(status_of "$ans_ws")" = 200 ] && body_of "$ans_ws" | jq -e --arg pid "$PROJECT_ID" '[.projects[]? | select(.id == $pid)] | length == 1' >/dev/null 2>&1; then
    rec index.workspace PASS "GET /api/workspace -> 200 lists restored synthetic project"
  else
    rec index.workspace FAIL "status=$(status_of "$ans_ws")"
  fi

  ans_ps="$(http_json "$BASE_B" GET "/api/workspace/search?q=cobalt" "$PRIV/ui-token")"
  if [ "$(status_of "$ans_ps")" = 200 ] && body_of "$ans_ps" | jq -e --arg pid "$PROJECT_ID" '[.files[]? | select(.projectId == $pid and .name == "restore-notes.md")] | length == 1' >/dev/null 2>&1; then
    rec index.project_search PASS "GET /api/workspace/search?q=cobalt -> 200 hit restored project file"
  else
    rec index.project_search FAIL "status=$(status_of "$ans_ps") body=$(body_of "$ans_ps" | head -c 160)"
  fi

  ans_cs="$(http_json "$BASE_B" GET "/api/chats/search?q=quartz" "$PRIV/ui-token")"
  if [ "$(status_of "$ans_cs")" = 200 ] && body_of "$ans_cs" | jq -e '(.chats | length) >= 1' >/dev/null 2>&1; then
    rec index.chat_search PASS "GET /api/chats/search?q=quartz -> 200 hit restored chat transcript"
  else
    rec index.chat_search FAIL "status=$(status_of "$ans_cs") body=$(body_of "$ans_cs" | head -c 160)"
  fi

  # ---- Permissions: secrets.key unseals provider key + RBAC ----
  ans_prov="$(http_json "$BASE_B" GET /api/providers "$PRIV/ui-token")"
  prov_row="$(body_of "$ans_prov" | jq -c --arg id "$PROVIDER_ID" '[.. | objects | select(.id? == $id)][0] // empty' 2>/dev/null)"
  if [ "$(status_of "$ans_prov")" = 200 ] \
     && [ -n "$prov_row" ] \
     && [ "$(jq -r '.keyUnreadable // false' <<<"$prov_row")" = false ] \
     && [ "$(jq -r '.apiKeyMasked // ""' <<<"$prov_row")" = "…${PROVIDER_TAIL}" ]; then
    rec perms.unseal PASS "restored secrets.key unsealed synthetic provider key (keyUnreadable=false, mask matched)"
  else
    rec perms.unseal FAIL "status=$(status_of "$ans_prov") keyUnreadable=$(jq -r '.keyUnreadable // "missing"' <<<"${prov_row:-{}}")"
  fi

  ans_unauth="$(http_json "$BASE_B" GET /api/providers)"
  ans_wrong="$(http_json "$BASE_B" GET /api/workspace "$PRIV/wrong-token")"
  ans_msess="$(http_json "$BASE_B" GET /api/auth/session - "$PRIV/member-cookie")"
  ans_madmin="$(http_json "$BASE_B" GET /api/admin/agents - "$PRIV/member-cookie")"
  ans_mcode="$(http_json "$BASE_B" GET /api/code/active - "$PRIV/member-cookie")"
  if [ "$(status_of "$ans_unauth")" = 401 ] \
     && [ "$(status_of "$ans_wrong")" = 401 ] \
     && [ "$(status_of "$ans_msess")" = 200 ] \
     && body_of "$ans_msess" | jq -e '.user.role == "member" or .role == "member"' >/dev/null 2>&1 \
     && [ "$(status_of "$ans_madmin")" = 404 ] \
     && [ "$(status_of "$ans_mcode")" = 403 ]; then
    rec perms.rbac PASS "unauth=401, wrong-token=401, member session=200, member /api/admin/agents=404, member /api/code/active=403"
  else
    rec perms.rbac FAIL "unauth=$(status_of "$ans_unauth") wrong=$(status_of "$ans_wrong") msess=$(status_of "$ans_msess") madmin=$(status_of "$ans_madmin") mcode=$(status_of "$ans_mcode")"
  fi

  # ---- Password store: the restored admin signs in with the real password; a wrong one is refused ----
  PW="$(cat "$PRIV/owner-password")" jq -nc '{username:"qa-owner", password:env.PW}' >"$PRIV/login-ok.json"
  jq -nc '{username:"qa-owner", password:"qa-real-wrong-password-not-the-owner"}' >"$PRIV/login-bad.json"
  ans_login="$(http_json "$BASE_B" POST /api/auth/login/password - - "$PRIV/login-ok.json")"
  ans_badlogin="$(http_json "$BASE_B" POST /api/auth/login/password - - "$PRIV/login-bad.json")"
  if [ "$(status_of "$ans_login")" = 200 ] \
     && body_of "$ans_login" | jq -e '(.user.username // .username) == "qa-owner"' >/dev/null 2>&1 \
     && [ "$(status_of "$ans_badlogin")" = 401 ]; then
    rec auth.admin_login PASS "restored admin qa-owner signed in with the real password (POST /api/auth/login/password -> 200, user qa-owner); wrong password -> 401"
  else
    rec auth.admin_login FAIL "good=$(status_of "$ans_login") user=$(body_of "$ans_login" | jq -r '(.user.username // .username) // "none"' 2>/dev/null) wrong=$(status_of "$ans_badlogin")"
  fi
else
  for k in app.setup_status app.health reconcile.agents.runs reconcile.agents.audit reconcile.tasks.code reconcile.tasks.browser reconcile.no_replay workflow.n8n_import workflow.app_import index.workspace index.project_search index.chat_search perms.unseal perms.rbac; do
    rec "$k" FAIL "skipped: real noevia-server did not report ready"
  done
fi

t_end=$(ms)
stop_pid "$SRV_B_PID"
stop_pid "$MOCK_B_PID"

# ============================================================================
# 5. TIMINGS (measured RTO for this synthetic size ONLY; no extrapolation)
# ============================================================================
rto_ready_ms=$(( t_ready - t_disaster ))
rto_total_ms=$(( t_end - t_disaster ))
dec_ms=$(( t_r1 - t_r0 ))
total=$(( passes + fails ))
verdict=PASS
[ "$fails" = 0 ] || verdict=FAIL

echo "---"
printf 'real-app-restore %s %d/%d  synthetic_bytes=%s  set_bytes=%s  RTO_ready=%d.%03ds  RTO_verified=%d.%03ds\n' \
  "$verdict" "$passes" "$total" "$src_bytes" "$set_bytes" \
  "$(( rto_ready_ms / 1000 ))" "$(( rto_ready_ms % 1000 ))" \
  "$(( rto_total_ms / 1000 ))" "$(( rto_total_ms % 1000 ))"

if [ -n "$REPORT" ]; then
  mkdir -p "$REPORT"
  {
    echo "# Real-app restore-startup reconcile drill (synthetic data, Priority 6A)"
    echo
    echo "- Verdict: **$verdict** ($passes of $total checks)"
    echo "- Fault injected: \`$FAULT\`"
    echo "- Compression: \`$ZMODE\`; age: \`$("$FIX_AGE" --version 2>/dev/null | head -1)\`"
    echo "- Synthetic dataset size: **${src_bytes} bytes** live, **${set_bytes} bytes** encrypted backup set ($nage \`.age\` files)"
    echo
    echo "| Check | Result | Evidence |"
    echo "|---|---|---|"
    while IFS=$'\t' read -r cid cst cdet; do
      echo "| $cid | $cst | ${cdet//|/\\|} |"
    done <"$RES"
    echo
    echo "## Measured RTO (synthetic dataset only — NOT extrapolated)"
    echo
    echo "| Phase | ms |"
    echo "|---|---|"
    echo "| encrypt hook (backup-crypt-postrun.sh) | $(( t_enc1 - t_enc0 )) |"
    echo "| decrypt + SHA-256 verify + extract | $dec_ms |"
    echo "| disaster -> real noevia-server /api/ready 200 (RTO_ready) | $rto_ready_ms |"
    echo "| disaster -> full post-restore verification complete (RTO_verified) | $rto_total_ms |"
    echo
    echo "- **Honest RTO statement**: Measured on this build host for a **${src_bytes}-byte** synthetic dataset (${set_bytes} bytes encrypted): **${rto_ready_ms} ms** to real server \`/api/ready\` and **${rto_total_ms} ms** including full verification (including the 2 s external-sink observation window). This figure is measured strictly for this synthetic size and is **not** extrapolated to production backup sizes."
    echo
    echo "## Scope and limits"
    echo "- Synthetic data only with throwaway post-quantum age keys in memory-backed storage, loopback-only ephemeral ports, and a loopback mock inference/external-effect sink."
    echo "- Never reads live backups, production keys, Diary data or live ports."
  } >"$REPORT/report.md"
  cp "$RES" "$REPORT/results.tsv"
fi

[ "$verdict" = PASS ]
