#!/usr/bin/env bash
# Tests deploy/backups/restore-real-app.sh against the REAL noevia-server binary on synthetic data:
#   - healthy run: all checks PASS (startup reconcile, workflow import, index search, permissions, health)
#   - fault 1 (corrupt): corrupted restored cowork.db + journal -> FAILS on perms.files, index.db_integrity, app.ready
#   - fault 2 (missing_key): missing restored secrets.key -> FAILS on perms.files, perms.unseal
#   - fault 3 (replay_external): simulated replayed external effect -> FAILS on reconcile.no_replay
#   - fault 4 (corrupt_journal): corrupted restored task journal -> FAILS on perms.files, reconcile.tasks.code (409)
# Synthetic data only; loopback ephemeral ports only. Exit 77 if required tools/binary are missing.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"
bk="$(dirname "$here")"
. "$here/crypt-fixture.sh"
crypt_fixture_tools || { echo "skip - age not found"; exit 77; }
if ! command -v zstd >/dev/null 2>&1    && ! python3 -c 'import compression.zstd' 2>/dev/null    && ! /usr/bin/python3 -c 'import compression.zstd' 2>/dev/null; then
  echo "skip - need zstd or Python 3.14+"
  exit 77
fi
repo_root="$(cd "$bk/../.." && pwd)"
bin_found="${NOEVIA_SERVER_BIN:-}"
if [ -z "$bin_found" ]; then
  for cand in "${CARGO_TARGET_DIR:-}/debug/noevia-server" "${CARGO_TARGET_DIR:-}/release/noevia-server"               "$repo_root/rs/target/debug/noevia-server" "$repo_root/rs/target/release/noevia-server"; do
    [ -n "$cand" ] && [ -x "$cand" ] && { bin_found="$cand"; break; }
  done
fi
[ -n "$bin_found" ] && [ -x "$bin_found" ] || { echo "skip - noevia-server binary not built (set NOEVIA_SERVER_BIN)"; exit 77; }

work="$(mktemp -d "${TMPDIR:-/tmp}/real-restore-test.XXXXXX")"
trap 'chmod -R u+rwX "${work:?}" 2>/dev/null; rm -rf -- "${work:?}"' EXIT

passes=0
fails=0
check() {
  if eval "$2"; then
    passes=$((passes + 1))
    echo "ok - $1"
  else
    fails=$((fails + 1))
    echo "FAIL - $1"
    printf '%s\n' "${out:-}" | tail -20 | sed 's/^/    | /'
  fi
}

run_drill() {
  local name=$1; shift
  out="$(env "$@" bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$work/w-$name" --report "$work/r-$name" 2>&1)"
  rc=$?
}
status_of() { awk -F'\t' -v id="$2" '$1 == id {print $2}' "$work/r-$1/results.tsv"; }

# 1. Healthy run (also proves env -i blocks poisoned caller env vars & unset protects inherited FIX_ID_DIR)
mkdir -p "$work/decoy-id-dir"
printf 'keep-me\n' >"$work/decoy-id-dir/sentinel"
run_drill base REAL_FAULT=none \
  NOEVIA_PROJECT_STORE_PORT=not-a-port \
  COWORK_DAV_PORT=not-a-port \
  MCP_INTERNAL_PORT=not-a-port \
  SECRETS_KEY_PREVIOUS=/nonexistent/live.key \
  FIX_ID_DIR="$work/decoy-id-dir" \
  FIX_ID1="$work/decoy-id-dir/bad1" \
  CRYPT_CONF=/etc/nonexistent-crypt.conf
check "healthy real-app restore passes every check even with poisoned caller env" '[ $rc = 0 ] && ! grep -q "^FAIL " <<<"$out" && grep -q "^real-app-restore PASS" <<<"$out"'
check "inherited FIX_ID_DIR is unset and never deleted on EXIT" '[ -f "$work/decoy-id-dir/sentinel" ] && [ "$(cat "$work/decoy-id-dir/sentinel")" = "keep-me" ]'
for id in key.shm backup.encrypt restore.decrypt key.recovery.second key.wrong_age \
          perms.files index.db_integrity app.ready app.setup_status app.health \
          reconcile.agents.runs reconcile.agents.audit reconcile.tasks.code reconcile.tasks.browser reconcile.no_replay \
          workflow.n8n_import workflow.app_import index.workspace index.project_search index.chat_search \
          perms.unseal perms.rbac auth.admin_login; do
  check "check $id present and PASS" '[ "$(status_of base "$id")" = PASS ]'
done
check "restored never-started queued run stays queued while a started run is interrupted (#3897)" 'grep -P "^reconcile.agents.runs\tPASS\t.*never-started queued run kept queued.*started run interrupted" "$work/r-base/results.tsv" >/dev/null'
check "report records measured synthetic RTO without extrapolation" 'grep -q "RTO_ready" "$work/r-base/report.md" && grep -q "NOT extrapolated" "$work/r-base/report.md"'
check "report contains no key or token material" '! grep -rqE "AGE-SECRET-KEY|age1pq1|sk-synth-6a-|qa-real-restore-|qa-real-pass-" "$work/r-base"'
check "workdir cleaned up after run" '[ ! -e "$work/w-base" ]'

# 2. Fault 1: corrupted restored file (cowork.db + journal)
run_drill corrupt REAL_FAULT=corrupt
check "fault corrupt: drill FAILS on file manifest, DB integrity and server /api/ready" \
  '[ $rc != 0 ] && [ "$(status_of corrupt perms.files)" = FAIL ] && [ "$(status_of corrupt index.db_integrity)" = FAIL ] && [ "$(status_of corrupt app.ready)" = FAIL ]'

# 3. Fault 2: missing secrets.key
run_drill missing_key REAL_FAULT=missing_key
check "fault missing_key: drill FAILS on perms.files and perms.unseal (provider key unreadable)" \
  '[ $rc != 0 ] && [ "$(status_of missing_key perms.files)" = FAIL ] && [ "$(status_of missing_key perms.unseal)" = FAIL ] && [ "$(status_of missing_key app.ready)" = PASS ]'

# 4. Fault 3: replayed external effect
run_drill replay REAL_FAULT=replay_external
check "fault replay_external: drill FAILS on reconcile.no_replay while reconcile holds tasks" \
  '[ $rc != 0 ] && [ "$(status_of replay reconcile.no_replay)" = FAIL ] && [ "$(status_of replay reconcile.agents.runs)" = PASS ]'

# 5. Fault 4: corrupted restored task journal (409 unreadable)
run_drill cjournal REAL_FAULT=corrupt_journal
check "fault corrupt_journal: drill FAILS on perms.files and reconcile.tasks.code (409 unreadable journal)" \
  '[ $rc != 0 ] && [ "$(status_of cjournal perms.files)" = FAIL ] && [ "$(status_of cjournal reconcile.tasks.code)" = FAIL ] && [ "$(status_of cjournal app.ready)" = PASS ]'

# 6. Negative guard tests (F3): live-path prefixes, unsafe characters, symlinks, and /dev/shm key assertion
for bad_dir in /var/lib/noevia/drill-test /var/lib/noevia-extra/drill /mnt/docker/appdata/drill /mnt/disk3/noevia-backups/drill /etc/noevia-drill /srv/noevia-drill; do
  out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$bad_dir" 2>&1)"
  rc=$?
  check "guard refuses live/system --workdir $bad_dir" '[ $rc = 2 ] && grep -q "refuses live/system path" <<<"$out"'
done

for bad_rep in /var/lib/noevia/rep-test /etc/noevia-rep /srv/noevia-rep; do
  out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$work/w-rep-ok" --report "$bad_rep" 2>&1)"
  rc=$?
  check "guard refuses live/system --report $bad_rep" '[ $rc = 2 ] && grep -q "refuses live/system path" <<<"$out"'
done

out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$work/dir with space" 2>&1)"
rc=$?
check "guard refuses spaces in --workdir" '[ $rc = 2 ] && grep -q "unsafe characters" <<<"$out"'

out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$work/dir;semi" 2>&1)"
rc=$?
check "guard refuses shell metacharacters in --workdir" '[ $rc = 2 ] && grep -q "unsafe characters" <<<"$out"'

out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$work/w-rep-ok2" --report "$work/rep with space" 2>&1)"
rc=$?
check "guard refuses spaces in --report" '[ $rc = 2 ] && grep -q "unsafe characters" <<<"$out"'

mkdir -p "$work/sym-target"
ln -s "$work/sym-target" "$work/sym-work"
out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$work/sym-work" 2>&1)"
rc=$?
check "guard refuses symlink --workdir" '[ $rc = 2 ] && grep -q "must not be a symlink" <<<"$out"'

# R1: /run and /var/run are refused on Linux, where /var/run -> /run makes the realpath /run/...
for bad_run in /var/run/noevia/drill-test /run/noevia/drill-test /var/run/noevia-mind-loop/drill-test; do
  out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$bad_run" 2>&1)"
  rc=$?
  check "guard refuses runtime dir --workdir $bad_run" '[ $rc = 2 ] && grep -q -E "refuses live/system path|must not be a symlink" <<<"$out"'
done

# R2: a trailing slash must not bypass the symlink refusal
out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$work/sym-work/" 2>&1)"
rc=$?
check "guard refuses symlink --workdir with trailing slash" '[ $rc = 2 ] && grep -q "must not be a symlink" <<<"$out"'
out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$work/w-sym-rep" --report "$work/sym-work/" 2>&1)"
rc=$?
check "guard refuses symlink --report with trailing slash" '[ $rc = 2 ] && grep -q "must not be a symlink" <<<"$out"'

# R2-b: dot spellings of a symlink and symlinks in a parent component are refused too
mkdir -p "$work/sym-target/sub"
for spelled in "$work/sym-work/." "$work/sym-work/./" "$work/sym-work//." "$work/sym-work/sub"; do
  out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$spelled" 2>&1)"
  rc=$?
  check "guard refuses symlinked --workdir spelled $spelled" '[ $rc = 2 ] && grep -q "must not be a symlink" <<<"$out"'
done
out="$(bash "$bk/restore-real-app.sh" --blob-mb 1 --workdir "$work/w-sym-rep2" --report "$work/sym-work/rep.json" 2>&1)"
rc=$?
check "guard refuses --report under a symlinked parent" '[ $rc = 2 ] && grep -q "must not be a symlink" <<<"$out"'
check "symlink target is never emptied by a refused run" '[ -d "$work/sym-target/sub" ]'

# R3: an unsafe TMPDIR is refused before anything is created in it
mkdir -p "$work/tmp with space"
out="$(TMPDIR="$work/tmp with space" bash "$bk/restore-real-app.sh" --blob-mb 1 2>&1)"
rc=$?
check "guard refuses unsafe TMPDIR and creates nothing in it" '[ $rc = 2 ] && grep -q "TMPDIR contains unsafe characters" <<<"$out" && [ -z "$(ls -A "$work/tmp with space")" ]'

# Assert /dev/shm key guard rejects non-/dev/shm paths and symlinks pointing outside /dev/shm
mkdir -p "$work/disk-keys"
touch "$work/disk-keys/k1" "$work/disk-keys/k2" "$work/disk-keys/k3"
shm_check_fn="$(awk '/^assert_shm_keys\(\) \{/{flag=1} flag{print} flag && /^\}$/{flag=0}' "$bk/restore-real-app.sh")"
out="$(bash -c "PY=python3; $shm_check_fn; FIX_ID_DIR='$work/disk-keys' FIX_ID1='$work/disk-keys/k1' FIX_ID2='$work/disk-keys/k2' FIX_ID3='$work/disk-keys/k3' assert_shm_keys" 2>&1)"
rc=$?
check "guard assert_shm_keys refuses keys on disk outside /dev/shm" '[ $rc != 0 ]'

shm_link="/dev/shm/noevia-test-shmlink-$$"
ln -s "$work/disk-keys" "$shm_link"
out="$(bash -c "PY=python3; $shm_check_fn; FIX_ID_DIR='$shm_link' FIX_ID1='$shm_link/k1' FIX_ID2='$shm_link/k2' FIX_ID3='$shm_link/k3' assert_shm_keys" 2>&1)"
rc=$?
rm -f "$shm_link"
check "guard assert_shm_keys refuses symlink under /dev/shm pointing to disk" '[ $rc != 0 ]'

echo "restore-real-app tests: $passes passed, $fails failed"
[ "$fails" = 0 ]
