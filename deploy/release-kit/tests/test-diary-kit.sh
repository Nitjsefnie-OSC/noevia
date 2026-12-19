#!/usr/bin/env bash
# Tests deploy/release-kit/{diary-switch.sh,diary-rollback-switch.sh,rollback-diary.sh,backup-diary.sh,
# manifest-compare.sh} against fixtures in a temporary directory (synthetic QA data; fake docker/curl/up.sh/date/sleep in
# tests/fake/). No host, no container, no Diary data.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"; kit="$(dirname "$here")"
work="$(mktemp -d "${TMPDIR:-/tmp}/release-kit-diary.XXXXXX")"
# noevia#3586: backup-diary.sh seals its archive with age; a synthetic setup with throwaway keys (crypt-fixture.sh).
. "$(dirname "$kit")/backups/tests/crypt-fixture.sh"
trap 'crypt_fixture_cleanup; chmod -R u+rwX "$work" 2>/dev/null; rm -rf "$work"' EXIT
crypt_fixture "$work/crypt" 1 || { echo "release-kit diary: age is needed (AGE_BIN_DIR or PATH)"; exit 1; }
# Portable in-place file helpers (#3559 N5: no GNU in-place sed flag or GNU \n in replacement strings).
sed_inplace() { local f=$1; shift; sed "$@" "$f" >"$f.tmp" && mv "$f.tmp" "$f"; }
drop_lines_re() { local pat=$1 f=$2; awk -v p="$pat" '$0 !~ p' "$f" >"$f.tmp" && mv "$f.tmp" "$f"; }
insert_after_exact() { local line=$1 add=$2 f=$3; awk -v l="$line" -v a="$add" '{ print } $0 == l { print a }' "$f" >"$f.tmp" && mv "$f.tmp" "$f"; }
fails=0; passes=0
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; printf '%s\n' "${out:-}" | sed 's/^/    | /' | tail -25; fi; }
export PATH="$here/fake:$PATH" KIT_BACKUP_SPARE_BYTES=0
V=3333333333333333333333333333333333333333; OLD_TAG=4444444; WV=1111111111111111111111111111111111111111
CAND=sha256:$(printf 'c%.0s' {1..64}); OLD=sha256:$(printf 'd%.0s' {1..64}); WID=sha256:$(printf 'a%.0s' {1..64})
SECRET=qa-secret-value-never-printed; U1=0f0f0f0f-0000-4000-8000-000000000a01
T0=$(/usr/bin/date -u -d 2026-11-20T12:00:00Z +%s)
setup() {
  S=$work/$1; A=$S/appdata; C=$S/compose; F=$A/release-prep/flips; K=$S/kit; BR=$S/backups; export FAKE=$S/fake
  mkdir -p "$A/config" "$A/tools/preflight" "$A/state/diary/users/$U1" "$A/state/web/users/$U1" "$C" "$F" "$K" "$BR" "$FAKE/c" "$FAKE/img"
  cp "$kit"/*.sh "$kit"/*.txt "$(dirname "$kit")/backups/encrypt-lib.sh" "$K/"; cp "$here/fake/up.sh" "$A/tools/preflight/up.sh"; echo "$T0" >"$FAKE/now"
  printf 'qa index\n' >"$A/state/diary/users/$U1/managed-index.db"; qadb "$A/state/diary/users/$U1/managed-diary.db"
  printf '# QA synthetic entry\n' >"$A/state/diary/users/$U1/2026-11-20.md"
  printf 'COWORK_VERSION=%s\nQA_TOKEN=%s\nDIARY_VERSION=%s\nNOEVIA_CODE_EXECUTOR=rust\n' "$WV" "$SECRET" "$V" >"$A/config/.env"
  cat >"$C/docker-compose.yml" <<'YML'
services:
  web:
    environment:
      COWORK_VERSION: ${COWORK_VERSION}
  diary:
    environment:
      DIARY_VERSION: ${DIARY_VERSION}
      WORKSPACE_RESTORE_VERIFY_IMPL: ${WORKSPACE_RESTORE_VERIFY_IMPL:-}
YML
  cat >"$C/docker-compose.override.yml" <<'YML'
services:
  web:
    environment:
      NOEVIA_RUST_STATS: ${NOEVIA_RUST_STATS:-0}
      NOEVIA_CODE_EXECUTOR: ${NOEVIA_CODE_EXECUTOR:-}
  diary:
    environment:
      LLM_EMBED_BASE_URL: ${LLM_EMBED_BASE_URL:-}
YML
  printf '%s\n' "$CAND" >"$FAKE/img/cowork-diary_$V"; printf '%s\n' "$OLD" >"$FAKE/img/cowork-diary_$OLD_TAG"; printf '%s\n' "$WID" >"$FAKE/img/cowork-web_$WV"
  cat >"$K/kit.conf" <<CONF
APPDATA=$A
COMPOSE_DIR=$C
FLIPS_DIR=$F
DIARY_VERSION=$V
DIARY_IMAGE=$CAND
DIARY_OLD_TAG=$OLD_TAG
DIARY_OLD_IMAGE=$OLD
BACKUP_ROOT=$BR
CONF
  up web; up diary
}
# qadb <file>: a synthetic managed Diary database (the files and backups tables of managed_storage.py).
qadb() { python3 -I -c 'import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
c.execute("CREATE TABLE files(path TEXT PRIMARY KEY, data BLOB NOT NULL, version TEXT NOT NULL, updated REAL NOT NULL)")
c.execute("CREATE TABLE backups(destination TEXT PRIMARY KEY, generation INTEGER NOT NULL DEFAULT -1)")
c.execute("INSERT INTO files VALUES (?, ?, ?, ?)", ("2026-11-20.md", b"# QA synthetic entry", "v1", 1.0))
c.execute("INSERT INTO backups VALUES (?, ?)", ("qa-destination", 1)); c.commit()' "$1"; }
# qasql <file> <statement>: change a synthetic database (as the Diary would).
qasql() { python3 -I -c 'import sqlite3, sys
c = sqlite3.connect(sys.argv[1]); c.execute(sys.argv[2]); c.commit()' "$1" "$2"; }
up() { (cd "$C" && bash "$A/tools/preflight/up.sh" --env-file "$A/config/.env" -f "$C/docker-compose.yml" -f "$C/docker-compose.override.yml" -- "$1") >/dev/null; }
tick() { echo $(( $(cat "$FAKE/now") + $1 )) >"$FAKE/now"; }
run() { out=$("$@" 2>&1); rc=$?; }
cval() { awk -v k="$1" 'index($0,k"=")==1{print substr($0,length(k)+2);f=1} END{if(!f)print "-"}' "$FAKE/c/cowork-diary-1/Env"; }
h() { sha256sum "$@" | cut -c1-64 | tr '\n' ' '; }
dg() { sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out"; }
flip() { run env DRY=1 bash "$K/diary-switch.sh" "$@"; local d; d=$(dg); tick 75; run env CONFIRM_DRY="$d" bash "$K/diary-switch.sh" "$@"; }
envh() { h "$A/config/.env" "$C/docker-compose.override.yml"; }

# ---------------- diary-switch.sh ----------------
setup d1; before=$(envh)
run bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -
check "a Diary flip without a DRY run is refused (#2632)" '[ $rc != 0 ] && grep -q dry_run_first <<<"$out" && [ "$(envh)" = "$before" ]'
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -; d=$(dg)
run env CONFIRM_DRY="$d" bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -
check "a Diary flip chained right after its DRY is refused" '[ $rc != 0 ] && grep -q dry_run_too_recent <<<"$out" && [ "$(envh)" = "$before" ]'
tick 61; run env CONFIRM_DRY="$d" bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -
check "the confirmed flip verifies with the Rust process running" '[ $rc = 0 ] && grep -q "^switch=verified DIARY_RUST_ANSWER=\[shadow\].*rust_process=1" <<<"$out" && [ "$(cval DIARY_RUST_ANSWER)" = shadow ]'
check "the flip wrote one .env line and one line in the override diary block" 'grep -qx "DIARY_RUST_ANSWER=shadow" "$A/config/.env" && grep -A1 "LLM_EMBED_BASE_URL:" "$C/docker-compose.override.yml" | grep -qxF "      DIARY_RUST_ANSWER: \${DIARY_RUST_ANSWER:-}"'
check "no .env value but the switch's own is printed" '! grep -qF "$SECRET" <<<"$out"'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_ANSWER
check "diary-rollback-switch.sh puts both files back byte for byte" '[ $rc = 0 ] && [ "$(envh)" = "$before" ] && [ "$(cval DIARY_RUST_ANSWER)" = - ]'
flip DIARY_RUST_INDEX on -
check "a forward flip that skips a step is refused" '[ $rc = 64 ] && grep -q value_refused <<<"$out"'
flip DIARY_RUST_WRITES "$U1,$U1" -
check "DIARY_RUST_WRITES refuses a list of tenants" '[ $rc = 64 ] && grep -q value_refused <<<"$out"'
flip DIARY_RUST_ROUTES /api/health,/api/secret -
check "DIARY_RUST_ROUTES refuses a route outside the Rust-served set" '[ $rc = 64 ]'
flip DIARY_BACKUP_IMPL rust python
check "a leaf flip from python checks the live value first" '[ $rc != 0 ] && grep -q container_value_not_old <<<"$out"'
flip DIARY_BACKUP_IMPL rust -
check "a leaf flip verifies" '[ $rc = 0 ] && [ "$(cval DIARY_BACKUP_IMPL)" = rust ] && [ "$(cat "$F/diary/state/DIARY_BACKUP_IMPL.before")" = - ]'
flip WORKSPACE_RESTORE_VERIFY_IMPL rust -
check "a key the base Compose file maps is edited in .env only" '[ $rc = 0 ] && ! grep -q WORKSPACE_RESTORE_VERIFY_IMPL "$C/docker-compose.override.yml" && [ "$(cval WORKSPACE_RESTORE_VERIFY_IMPL)" = rust ]'
printf '%s\n' '2026-11-20T11:59:00Z "POST /api/day HTTP/1.1" 200' >"$FAKE/c/cowork-diary-1/logs"
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_INDEX shadow -
check "a forward flip waits for an idle Diary and gives up after 5 minutes" '[ $rc != 0 ] && grep -q not_idle_5min <<<"$out"'
run bash "$K/diary-rollback-switch.sh" DIARY_BACKUP_IMPL
check "a rollback proceeds while the Diary is busy" '[ $rc = 0 ] && grep -q gate_not_idle_rollback_proceeds <<<"$out" && [ "$(cval DIARY_BACKUP_IMPL)" = - ]'

# #2636: flips, then a Diary image rollback that keeps the switch lines: the switch rollbacks still run on the old image.
setup d2; before=$(envh); flip DIARY_RUST_ANSWER shadow -; flip DIARY_RUST_INDEX shadow -
mkdir -p "$S/b"; diary_bk() { (cd "$A/state/diary" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0r sha256sum) >"$S/b/manifest-stop.sha"; cp -a "$A/state/diary" "$S/b/state-diary"; }; diary_bk
run bash "$K/rollback-diary.sh" "$S/b" --keep-switches
check "rollback-diary.sh --keep-switches leaves the switch lines (old behaviour, on request)" '[ $rc = 0 ] && grep -q "^DIARY_RUST_ANSWER=shadow" "$A/config/.env" && [ "$(cat "$FAKE/c/cowork-diary-1/Image")" = "$OLD" ]'
flip DIARY_RUST_ROUTES /api/health -
check "forward flips refuse on the previous image" '[ $rc != 0 ] && grep -q live_image_not_release_3333333 <<<"$out"'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_INDEX
check "after an image rollback the switch rollback runs and skips the image checks (#2636)" '[ $rc = 0 ] && grep -q "image, version and Rust-process checks skipped" <<<"$out" && grep -q "^switch=verified DIARY_RUST_INDEX=\[-\]" <<<"$out"'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_ANSWER
check "both switch lines can be removed on the previous image; no stale line is left" '[ $rc = 0 ] && ! grep -q DIARY_RUST "$A/config/.env" "$C/docker-compose.override.yml"'

# #2807: a Diary rollback never puts back the value it takes away; another container changing only warns.
ups() { grep -c "^up " "$FAKE/events" 2>/dev/null || true; }
sandbox() { mkdir -p "$FAKE/c/cowork-qa-sandbox-1"; echo cowork >"$FAKE/c/cowork-qa-sandbox-1/Project"; echo sha256:qa-sandbox >"$FAKE/c/cowork-qa-sandbox-1/Image"
  printf 'echo 2026-01-01T%s:05:05Z >"%s/c/cowork-qa-sandbox-1/Started"\n' "$1" "$FAKE" >"$FAKE/on_sleep"; }
setup d3; before=$(envh); flip DIARY_RUST_ANSWER shadow -; flip DIARY_RUST_ANSWER on shadow
echo 1 >"$FAKE/diary_health_rc"; : >"$FAKE/events"; run bash "$K/diary-rollback-switch.sh" DIARY_RUST_ANSWER shadow; rm -f "$FAKE/diary_health_rc"
check "#2807: a Diary rollback on -> shadow whose check fails keeps shadow, says so and exits 1 (no restore)" '[ $rc = 1 ] && grep -q "^rollback=committed checks_failed=web_to_diary" <<<"$out" && ! grep -qE "RESTORE|automatic_restore" <<<"$out" && grep -qx "DIARY_RUST_ANSWER=shadow" "$A/config/.env" && [ "$(ups)" = 1 ] && [ "$(cval DIARY_RUST_ANSWER)" = shadow ]'
sandbox 05; : >"$FAKE/events"; run bash "$K/diary-rollback-switch.sh" DIARY_RUST_ANSWER
check "#2807: another project container recreated during a Diary rollback's checks is a WARN; the removal stays" '[ $rc = 3 ] && grep -q "^WARN other_container_changed:changed:/cowork-qa-sandbox-1" <<<"$out" && ! grep -q RESTORE <<<"$out" && [ "$(ups)" = 1 ] && [ "$(envh)" = "$before" ]'
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -; d=$(dg); tick 75; sandbox 07; run env CONFIRM_DRY="$d" bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -
check "#2807: the same during a forward Diary flip warns, keeps the flip and exits 3" '[ $rc = 3 ] && grep -q "^WARN other_container_changed" <<<"$out" && grep -q "^switch=verified_with_warnings DIARY_RUST_ANSWER=\[shadow\].*warnings=\[other_container_changed" <<<"$out" && [ "$(cval DIARY_RUST_ANSWER)" = shadow ]'
echo exited >"$FAKE/c/cowork-web-1/Status"; run bash "$K/diary-rollback-switch.sh" DIARY_RUST_ANSWER
check "#2807: a Diary rollback with web not running skips the two checks through web with a WARN (exit 3)" '[ $rc = 3 ] && grep -q "^WARN web_not_running:cowork-web-1" <<<"$out" && grep -q "^switch=verified_with_warnings DIARY_RUST_ANSWER=\[-\]" <<<"$out" && [ "$(envh)" = "$before" ]'
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -
check "a forward Diary flip refuses while web is not running (its checks go through web)" '[ $rc != 0 ] && grep -q switch_error=web_not_running <<<"$out" && [ "$(envh)" = "$before" ]'
echo running >"$FAKE/c/cowork-web-1/Status"; run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -; d=$(dg); tick 75
printf 'echo exited >"%s/c/cowork-web-1/Status"\n' "$FAKE" >"$FAKE/on_up"; run env CONFIRM_DRY="$d" bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -
check "a forward Diary flip whose web stops during the checks restores (never verified without its sign-in check)" '[ $rc = 1 ] && grep -q "RESTORE reason=web_not_running_for_checks" <<<"$out" && [ "$(envh)" = "$before" ]'
echo running >"$FAKE/c/cowork-web-1/Status"; flip DIARY_BACKUP_IMPL rust -; touch "$FAKE/up_fail"; run bash "$K/diary-rollback-switch.sh" DIARY_BACKUP_IMPL
check "#2807: a leaf rollback whose recreate fails keeps the leaf removed and forgets its flip record" '[ $rc = 1 ] && grep -q "^rollback=committed checks_failed=diary_up_failed" <<<"$out" && ! grep -q RESTORE <<<"$out" && ! grep -q DIARY_BACKUP_IMPL "$A/config/.env" && [ ! -e "$F/diary/state/DIARY_BACKUP_IMPL.before" ]'

# ---------------- rollback-diary.sh ----------------
setup r1; flip DIARY_RUST_ANSWER shadow -; flip DIARY_BACKUP_IMPL rust -; flip WORKSPACE_RESTORE_VERIFY_IMPL rust -
mkdir -p "$S/b"; diary_bk; eh=$(envh); : >"$FAKE/events"
run env DRY=1 bash "$K/rollback-diary.sh" "$S/b"
check "rollback-diary.sh DRY names the keys and changes nothing" '[ $rc = 0 ] && grep -qF "switches removed: [DIARY_RUST_ANSWER DIARY_BACKUP_IMPL WORKSPACE_RESTORE_VERIFY_IMPL ]" <<<"$out" && [ "$(envh)" = "$eh" ] && ! grep -q "^up" "$FAKE/events"'
run bash "$K/rollback-diary.sh" "$S/b"
check "the image rollback removes every Diary switch line with DIARY_VERSION (#2636)" '[ $rc = 0 ] && ! grep -qE "^(DIARY_RUST_|DIARY_BACKUP_IMPL|WORKSPACE_RESTORE)" "$A/config/.env" && ! grep -qE "DIARY_RUST_ANSWER|DIARY_BACKUP_IMPL" "$C/docker-compose.override.yml" && grep -qx "DIARY_VERSION=$OLD_TAG" "$A/config/.env"'
check "web keys and web switches stay as they are" 'grep -qx "NOEVIA_CODE_EXECUTOR=rust" "$A/config/.env" && grep -qF "NOEVIA_CODE_EXECUTOR: \${NOEVIA_CODE_EXECUTOR:-}" "$C/docker-compose.override.yml" && grep -qx "QA_TOKEN=$SECRET" "$A/config/.env"'
check "the Diary runs the old image and the data matches the backup" '[ "$(cat "$FAKE/c/cowork-diary-1/Image")" = "$OLD" ] && grep -q "rollback-diary=verified" <<<"$out" && grep -q "unexplained=0" <<<"$out" && ! grep -qF "$SECRET" <<<"$out"'
echo 'qa extra' >"$A/state/diary/users/$U1/qa-unexpected.txt"; run bash "$K/rollback-diary.sh" "$S/b" --restore
check "--restore puts the backup back after an unexplained change and keeps the moved-aside data" '[ $rc = 0 ] && grep -q "restored and healthy" <<<"$out" && [ ! -e "$A/state/diary/users/$U1/qa-unexpected.txt" ] && ls -d "$A/state/diary.before-restore-"* >/dev/null && ! ls -d "$A/state/diary.restore-"* >/dev/null 2>&1'
echo 'qa extra' >"$A/state/diary/users/$U1/qa-unexpected.txt"; : >"$FAKE/events"; run env DRY=1 bash "$K/rollback-diary.sh" "$S/b" --restore
check "DRY=1 never restores, even with --restore and an unexplained change" '[ $rc = 0 ] && grep -q "no restore in a DRY run" <<<"$out" && [ -e "$A/state/diary/users/$U1/qa-unexpected.txt" ] && ! grep -q "^stop" "$FAKE/events"'
rm "$A/state/diary/users/$U1/qa-unexpected.txt"; qasql "$A/state/diary/users/$U1/managed-diary.db" "INSERT INTO files VALUES ('2026-11-22.md', x'51', 'v1', 3.0)"; : >"$FAKE/events"; run bash "$K/rollback-diary.sh" "$S/b" --restore
check "--restore refuses when only user data changed (it would lose those saves)" '[ $rc = 0 ] && grep -q "restore refused; it would lose those saves" <<<"$out" && ! grep -q "^stop" "$FAKE/events"'
echo 'qa extra' >"$A/state/diary/users/$U1/qa-unexpected.txt"; : >"$FAKE/events"; run bash "$K/rollback-diary.sh" "$S/b" --restore
check "--restore refuses an unexplained change that comes with user saves (exit 5): they would be lost" '[ $rc = 0 ] && grep -q "restore refused; it would lose those saves" <<<"$out" && ! grep -q "^stop" "$FAKE/events" && [ -e "$A/state/diary/users/$U1/qa-unexpected.txt" ]'
rm "$A/state/diary/users/$U1/qa-unexpected.txt"; tick 5; run bash "$K/rollback-diary.sh" "$S/b" --restore-force
check "--restore-force restores; the saves stay in the moved-aside data" '[ $rc = 0 ] && grep -q "restored and healthy" <<<"$out" && [ "$(ls -d "$A/state/diary.before-restore-"* | wc -l)" -ge 2 ]'
echo 'qa extra' >"$A/state/diary/users/$U1/qa-unexpected.txt"; mkdir -p "$A/state/diary.before-restore-$(/usr/bin/date -u -d "@$(cat "$FAKE/now")" +%Y%m%dT%H%M%SZ)"; : >"$FAKE/events"; run bash "$K/rollback-diary.sh" "$S/b" --restore
check "a restore whose aside path already exists refuses before anything stops (never moves data into it)" '[ $rc != 0 ] && grep -q restore_paths_exist <<<"$out" && ! grep -q "^stop" "$FAKE/events"'
tick 7; echo 'qa extra2' >"$A/state/diary/users/$U1/qa-unexpected2.txt"; touch "$FAKE/stop_fail"; : >"$FAKE/events"; run bash "$K/rollback-diary.sh" "$S/b" --restore; rm -f "$FAKE/stop_fail"
check "a restore that fails after staging leaves the data in place, no staged copy, and the Diary started" '[ $rc != 0 ] && grep -q "staging the backup copy" <<<"$out" && ! ls -d "$A/state/diary.restore-"* >/dev/null 2>&1 && [ -e "$A/state/diary/users/$U1/qa-unexpected2.txt" ] && tail -1 "$FAKE/events" | grep -q "^start cowork-diary-1"'
rm "$A/state/diary/users/$U1/qa-unexpected2.txt"
rm "$A/state/diary/users/$U1/qa-unexpected.txt"; mv "$S/b/state-diary" "$S/b/state-diary.gone"; echo 'qa extra' >"$A/state/diary/users/$U1/qa-unexpected.txt"; : >"$FAKE/events"; run bash "$K/rollback-diary.sh" "$S/b" --restore
check "--restore without a copy in the backup refuses before anything stops or moves" '[ $rc != 0 ] && grep -q backup_has_no_state-diary_copy <<<"$out" && ! grep -q "^stop" "$FAKE/events" && [ -e "$A/state/diary/users/$U1/qa-unexpected.txt" ]'
{ printf 'DIARY_OLD_TAG=%s\n' "$V"; grep -v '^DIARY_OLD_TAG=' "$K/kit.conf"; } >"$K/kit2.conf"; run env KIT_CONF="$K/kit2.conf" bash "$K/rollback-diary.sh" "$S/b"
check "a kit.conf whose rollback tag is the release tag is refused" '[ $rc = 64 ] && grep -q conf_diary_binding <<<"$out"'

# ---------------- backup-diary.sh and manifest-compare.sh ----------------
setup b1; : >"$FAKE/events"; run env DRY=1 bash "$K/backup-diary.sh"
check "backup-diary.sh DRY passes the gate and never stops the Diary" '[ $rc = 0 ] && grep -q "DRY: checks and idle gate passed" <<<"$out" && ! grep -q "^stop" "$FAKE/events" && [ -z "$(ls "$BR")" ]'
run bash "$K/backup-diary.sh"; BD=$(sed -n 's/.*backup=verified B=\([^ ]*\).*/\1/p' <<<"$out")
check "backup-diary.sh stops, copies, compares, archives and starts the Diary (#2635)" '[ $rc = 0 ] && [ -n "$BD" ] && [ "$(grep -c . "$FAKE/events")" = 2 ] && head -1 "$FAKE/events" | grep -q "^stop cowork-diary-1" && tail -1 "$FAKE/events" | grep -q "^start cowork-diary-1" && [ "$(cat "$FAKE/c/cowork-diary-1/Status")" = running ]'
CPD=$(cat "$BD/ssd-copy.path" 2>/dev/null)   # #3586: the plain copy, manifests and listing are on the SSD
check "the backup holds the stop manifest, an identical copy and a tested archive" '(cd "$BD" && sha256sum -c --quiet SHA256SUMS) && cmp -s "$CPD/manifest-stop.sha" "$CPD/manifest-copy.sha" && grep -qx config/.env "$CPD/listing.txt" && [ "$(grep -c . "$CPD/manifest-stop.sha")" = 3 ]'
check "the archive is the verified copy, under the data's own path" 'grep -qx "state/diary/users/$U1/managed-diary.db" "$CPD/listing.txt" && "$FIX_AGE" -d -i "$FIX_ID1" "$BD/diary-appdata.tar.gz.age" | tar -xzOf - "state/diary/users/$U1/managed-diary.db" | cmp -s - "$CPD/state-diary/users/$U1/managed-diary.db"'
check "backup-diary.sh prints its own hash and the clock time" 'grep -q "backup-diary.sh sha256=$(sha256sum "$K/backup-diary.sh" | cut -c1-64)" <<<"$out" && grep -q "start 2026-11-20T12:00:00Z" <<<"$out" && ! grep -qF "$SECRET" <<<"$out"'
run bash "$K/manifest-compare.sh" "$BD"
check "manifest-compare.sh: the data still matches the fresh backup" '[ $rc = 0 ] && grep -q "changed=0 added=0 removed=0 saved=0 unexplained=0" <<<"$out"'
echo 'qa reindex' >"$A/state/diary/users/$U1/managed-index.db"; : >"$A/state/diary/storage-gates.db"; qasql "$A/state/diary/users/$U1/managed-diary.db" "UPDATE backups SET generation = 2"
run bash "$K/manifest-compare.sh" "$BD"
check "manifest-compare.sh accepts the expected live changes (index, gate, a backups row only)" '[ $rc = 0 ] && grep -q "^expected    changed users/$U1/managed-index.db" <<<"$out" && grep -q "^expected    added storage-gates.db" <<<"$out" && grep -q "^expected    changed users/$U1/managed-diary.db (backups rows only)" <<<"$out"'
touch "$FAKE/sqlite3_fail"; run bash "$K/manifest-compare.sh" "$BD"; rm -f "$FAKE/sqlite3_fail"
check "a managed-diary.db that cannot be compared row by row counts as user data (fails closed, exit 4)" '[ $rc = 4 ] && grep -q "^saved       changed users/$U1/managed-diary.db" <<<"$out"'
qasql "$A/state/diary/users/$U1/managed-diary.db" "INSERT INTO files VALUES ('2026-11-21.md', x'51', 'v1', 2.0)"; run bash "$K/manifest-compare.sh" "$BD"
check "a user's save since the backup makes it stale (exit 4, never 'still counts')" '[ $rc = 4 ] && grep -q "^saved       changed users/$U1/managed-diary.db" <<<"$out" && grep -q "saved=1 unexplained=0" <<<"$out"'
echo '# QA edit' >>"$A/state/diary/users/$U1/2026-11-20.md"; run bash "$K/manifest-compare.sh" "$BD"
check "an UNEXPLAINED change together with user saves exits 5" '[ $rc = 5 ] && grep -q "^UNEXPLAINED changed users/$U1/2026-11-20.md" <<<"$out"'
# noevia#3586: the backup on the backup disk holds only the encrypted archive and records; the plain copy and the
# manifests a rollback needs are on the SSD (DIARY_FLIPS_DIR/copies/<name>), named by B/ssd-copy.path.
setup bn; run bash "$K/backup-diary.sh"; BN=$(sed -n 's/.*backup=verified B=\([^ ]*\).*/\1/p' <<<"$out"); CPN=$(cat "$BN/ssd-copy.path" 2>/dev/null)
check "#3586: backup-diary.sh: B holds only diary-appdata.tar.gz.age and records; the identity keeps only the version and revision label keys" '[ $rc = 0 ] && grep -q "archive=encrypted" <<<"$out" && [ "$(cd "$BN" && ls -1A | LC_ALL=C sort | tr "\n" " ")" = "SHA256SUMS SHA256SUMS.plain diary-appdata.tar.gz.age encrypt.log identity-before.json ssd-copy.path " ] && ! grep -rqF "$SECRET" "$BN" && ! grep -qF QA-LABEL-SECRET-VALUE "$BN/identity-before.json" && grep -qF 9.9.9 "$BN/identity-before.json"'
check "#3586: the plain copy and manifests are on the SSD under copies/<name> (0700)" '[ "$CPN" = "$F/diary/copies/$(basename "$BN")" ] && [ -d "$CPN/state-diary" ] && [ -f "$CPN/manifest-stop.sha" ] && [ "$(stat -c %a "$CPN")" = 700 ]'
plainsha() { awk -v n="$2" '$2 == n { print $1 }' "$1/SHA256SUMS.plain"; }
check "#3586: B's SHA256SUMS verifies; an owner key decrypts the archive to the recorded plaintext, which holds the .env and the data" '(cd "$BN" && sha256sum -c --quiet SHA256SUMS) && [ "$("$FIX_AGE" -d -i "$FIX_ID2" "$BN/diary-appdata.tar.gz.age" | sha256sum | cut -c1-64)" = "$(plainsha "$BN" diary-appdata.tar.gz)" ] && "$FIX_AGE" -d -i "$FIX_ID1" "$BN/diary-appdata.tar.gz.age" | tar -tzf - | grep -qx config/.env'
run bash "$K/manifest-compare.sh" "$BN"
check "#3586: manifest-compare.sh reads the SSD copy a new-format backup names" '[ $rc = 0 ] && grep -q "changed=0 added=0 removed=0 saved=0 unexplained=0" <<<"$out"'
echo 'qa extra' >"$A/state/diary/users/$U1/qa-unexpected.txt"; tick 5; run bash "$K/rollback-diary.sh" "$BN" --restore
check "#3586: rollback-diary.sh --restore restores from the SSD copy (no key on the server needed)" '[ $rc = 0 ] && grep -q "restored and healthy" <<<"$out" && [ ! -e "$A/state/diary/users/$U1/qa-unexpected.txt" ] && grep -q "rollback-diary=verified" <<<"$out"'
setup bn2; run bash "$K/backup-diary.sh"; BN=$(sed -n 's/.*backup=verified B=\([^ ]*\).*/\1/p' <<<"$out")
mkdir -m 700 "$S/elsewhere"; cp -a "$(cat "$BN/ssd-copy.path")" "$S/elsewhere/$(basename "$BN")"; echo "$S/elsewhere/$(basename "$BN")" >"$BN/ssd-copy.path"
run bash "$K/manifest-compare.sh" "$BN"; check "#3586: an ssd-copy.path outside DIARY_FLIPS_DIR/copies/ is refused (manifest-compare)" '[ $rc != 0 ]'
: >"$FAKE/events"; run bash "$K/rollback-diary.sh" "$BN"; check "#3586: ... and by rollback-diary.sh before anything changes" '[ $rc != 0 ] && grep -q no_manifest-stop.sha_in_backup <<<"$out" && ! grep -q "^up" "$FAKE/events"'
setup bn3; sed_inplace "$work/crypt/crypt.conf" "s/^AGE_SHA256=.*/AGE_SHA256=$(printf '0%.0s' {1..64})/"; : >"$FAKE/events"; run env DRY=1 bash "$K/backup-diary.sh"
check "#3586: with the encryption not ready backup-diary.sh refuses (also in DRY) and never stops the Diary" '[ $rc != 0 ] && grep -q backup_error=encryption_not_ready <<<"$out" && ! grep -q "^stop" "$FAKE/events" && [ -z "$(ls "$BR")" ]'
crypt_fixture_pin "$work/crypt"

setup b2; printf '%s\n' '2026-11-20T11:59:00Z "PUT /api/day HTTP/1.1" 200' >"$FAKE/c/cowork-diary-1/logs"; : >"$FAKE/events"; run bash "$K/backup-diary.sh"
check "backup-diary.sh never stops a busy Diary" '[ $rc != 0 ] && grep -q not_idle_10min <<<"$out" && ! grep -q "^stop" "$FAKE/events" && [ -z "$(ls "$BR")" ]'
setup b3; printf 'qa\n' >"$A/state/diary/users/$U1/unreadable.db"; chmod 000 "$A/state/diary/users/$U1/unreadable.db"; : >"$FAKE/events"; run bash "$K/backup-diary.sh"
check "a failure while stopped starts the Diary again" '[ $rc != 0 ] && grep -q "started cowork-diary-1 again" <<<"$out" && tail -1 "$FAKE/events" | grep -q "^start cowork-diary-1" && [ "$(cat "$FAKE/c/cowork-diary-1/Status")" = running ]'
setup b6; echo 2 >"$FAKE/c/cowork-diary-1/RC"; run bash "$K/backup-diary.sh"
check "a Diary auto-restarted before the backup is not reported as restarted by it (a manual start resets the count)" '[ $rc = 0 ] && grep -q "backup=verified" <<<"$out"'
setup b7; printf 'qa\n' >"$A/state/diary/users/$U1/unreadable.db"; chmod 000 "$A/state/diary/users/$U1/unreadable.db"; : >"$FAKE/events"
bash "$K/backup-diary.sh" 2>&1 | head -c 1 >/dev/null; /bin/sleep 0.5
check "with its output pipe closed a failing backup still starts the Diary again" 'grep -q "^stop cowork-diary-1" "$FAKE/events" && tail -1 "$FAKE/events" | grep -q "^start cowork-diary-1" && [ "$(cat "$FAKE/c/cowork-diary-1/Status")" = running ]'
setup b4; /usr/bin/date -u -d 2026-11-20T08:15:00Z +%s >"$FAKE/now"; run bash "$K/backup-diary.sh"
check "backup-diary.sh refuses 08:00-09:30Z" '[ $rc != 0 ] && grep -q window_utc_0815 <<<"$out"'
setup b5; ( exec 9>>"$F/.switch.lock"; flock 9; bash "$K/backup-diary.sh" >"$S/l.out" 2>&1 ); out=$(cat "$S/l.out")
check "backup-diary.sh refuses while a flip holds the shared lock" 'grep -q locked_by_a_flip <<<"$out"'


# ---------------- #3229: a Diary rollback removes a switch line in ANY form ----------------
# dform <setup-name> <printf format of the line(s) to add>: fixture whose .env has a comment naming the key,
# other keys (one indented), and then the key line in the given form; the override has its diary switch line.
DK=DIARY_RUST_ANSWER
dform() { setup "$1"; printf '# %s=on (a comment, never the switch)\nQA_OTHER=2\n  QA_INDENT=3\n' "$DK" >>"$A/config/.env"; base=$(h "$A/config/.env"); obase=$(h "$C/docker-compose.override.yml")
  flip "$DK" shadow -; grep -v "^$DK=" "$A/config/.env" >"$S/e" && cp "$S/e" "$A/config/.env"; printf "$2" >>"$A/config/.env"; }
drb() { run bash "$K/diary-rollback-switch.sh" "$DK"; }
dok() { [ $rc = 0 ] && grep -q "^switch=verified $DK=\[-\]" <<<"$out" && [ "$(h "$A/config/.env")" = "$base" ] && [ "$(h "$C/docker-compose.override.yml")" = "$obase" ] && [ "$(cval "$DK")" = - ] && ! grep -qF "$SECRET" <<<"$out"; }
dform df1 'DIARY_RUST_ANSWER="1"\n'; drb; check "#3229: Diary rollback removes KEY=\"1\" (quoted)" 'dok'
dform df2 'DIARY_RUST_ANSWER= 1\n'; drb; check "#3229: Diary rollback removes KEY= 1 (blank after =)" 'dok'
dform df3 'DIARY_RUST_ANSWER=on\r\n'; drb; check "#3229: Diary rollback removes a CRLF line" 'dok'
dform df4 'DIARY_RUST_ANSWER=\n'; drb; check "#3229: Diary rollback removes an empty KEY=" 'dok && grep -q "\[<empty>\] -> \[-\]" <<<"$out"'
dform df5 'export DIARY_RUST_ANSWER=on\n'; drb; check "#3229: Diary rollback removes export KEY=on" 'dok'
dform df6 'export DIARY_RUST_ANSWER=\n'; drb; check "#3229: Diary rollback removes export KEY=" 'dok'
dform df7 '   DIARY_RUST_ANSWER=on\n'; drb; check "#3229: Diary rollback removes an indented line" 'dok'
dform df8 '\tDIARY_RUST_ANSWER = "on"\r\n'; drb; check "#3229: Diary rollback removes a tab-indented, blank-padded, quoted CRLF line" 'dok'
dform df9 'DIARY_RUST_ANSWER=-\n'; drb; check "#3229: Diary rollback removes KEY=- (equals absent marker)" 'dok && grep -q "\[<dash>\] -> \[-\]" <<<"$out"'
dform df10 'DIARY_RUST_ANSWER=on\nexport DIARY_RUST_ANSWER="shadow"\n  DIARY_RUST_ANSWER=\n'; drb; check "#3229: Diary rollback removes every KEY line when duplicated" 'dok'
dform df11 'DIARY_RUST_ANSWER=on'; drb; check "#3229: Diary rollback removes the last line of a .env with no final newline" 'dok'
dform df12 'QA_LAST=9\n'; insert_after_exact "QA_OTHER=2" "DIARY_RUST_ANSWER=on" "$A/config/.env"; base=$(grep -v "^$DK=" "$A/config/.env" | h /dev/stdin); drb
check "#3229: a KEY line in the middle of the file goes and every other line stays byte for byte" '[ $rc = 0 ] && [ "$(h "$A/config/.env")" = "$base" ] && grep -q "^# $DK=on (a comment" "$A/config/.env" && grep -q "^QA_OTHER=2$" "$A/config/.env" && grep -q "^  QA_INDENT=3$" "$A/config/.env" && grep -q "^QA_LAST=9$" "$A/config/.env"'
dform df13 'DIARY_RUST_ANSWER=on\n'; printf 'QA_TAIL=1\r\n' >>"$A/config/.env"; base=$(grep -v "^$DK=" "$A/config/.env" | h /dev/stdin); drb
check "#3229: a CRLF neighbour line stays untouched" '[ $rc = 0 ] && [ "$(h "$A/config/.env")" = "$base" ] && grep -q "^QA_TAIL=1"$'"'"'\r'"'"'"$" "$A/config/.env"'
dform df14 'DIARY_RUST_ANSWER=shadow\n'; run env ROLLBACK=1 bash "$K/diary-switch.sh" "$DK" - on
check "#3229: a rollback with a wrong label is refused, nothing edited" '[ $rc != 0 ] && grep -q "switch_error=env_value_not_old" <<<"$out" && grep -q "^DIARY_RUST_ANSWER=shadow" "$A/config/.env"'
run env ROLLBACK=1 bash "$K/diary-switch.sh" "$DK" - shadow
check "#3229: diary-switch.sh ROLLBACK=1 with the matching label still works" '[ $rc = 0 ] && grep -q "^switch=verified $DK=\[-\]" <<<"$out"'
dform df15 'DIARY_RUST_ANSWER=true\n'; drb; check "#3229: a non-strict value still rolls back" 'dok'
setup df16; printf '# %s=on only a comment\n  # %s=on\nDIARY_RUST_ANSWER_OTHER=on\n' "$DK" "$DK" >>"$A/config/.env"; drb
check "#3229: a comment or prefix-similar key is no switch line: nothing to roll back" '[ $rc = 64 ] && grep -q "${DK}_not_set" <<<"$out"'
dform df17 'DIARY_RUST_ANSWER=on\n'; drop_lines_re "DIARY_RUST_ANSWER: " "$C/docker-compose.override.yml"; obase=$(h "$C/docker-compose.override.yml"); drb
check "#3229: a .env line whose override line is already gone still rolls back (named, not refused)" 'dok && grep -q "^NOTE the override has 0 line" <<<"$out"'
dform df18 'DIARY_RUST_ANSWER="on"\n'; run bash "$K/diary-rollback-switch.sh" "$DK" shadow
check "#3229: a step-back rollback on -> shadow works even when the live line was quoted" '[ $rc = 0 ] && grep -qx "DIARY_RUST_ANSWER=shadow" "$A/config/.env" && [ "$(cval "$DK")" = shadow ]'

# ---------------- S0: built Diary switches (main mode, config, embedding, recovery, exchange, corpus-backend, writes=*) ----------------
setup s0a; before=$(envh)
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_CONFIG shadow -
check "S0: DIARY_RUST_CONFIG refuses without DIARY_MAIN=rust" '[ $rc != 0 ] && grep -q config_needs_main_rust <<<"$out"'
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_EMBEDDING on -
check "S0: DIARY_RUST_EMBEDDING refuses without DIARY_MAIN=rust" '[ $rc != 0 ] && grep -q embedding_needs_main_rust <<<"$out"'
flip DIARY_MAIN rust -
check "S0: DIARY_MAIN=rust flips and verifies with noevia-diary running" '[ $rc = 0 ] && grep -q "^switch=verified DIARY_MAIN=\[rust\].*rust_process=1" <<<"$out" && [ "$(cval DIARY_MAIN)" = rust ]'
flip DIARY_RUST_CONFIG shadow -
check "S0: DIARY_RUST_CONFIG=shadow flips under DIARY_MAIN=rust" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_CONFIG)" = shadow ]'
flip DIARY_RUST_CONFIG on shadow
check "S0: DIARY_RUST_CONFIG shadow -> on flips" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_CONFIG)" = on ]'
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_RECOVERY on -
check "S0: DIARY_RUST_RECOVERY refuses without DIARY_RUST_EMBEDDING=on" '[ $rc != 0 ] && grep -q recovery_needs_main_and_embedding <<<"$out"'
flip DIARY_RUST_EMBEDDING on -
check "S0: DIARY_RUST_EMBEDDING=on flips" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_EMBEDDING)" = on ]'
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_EXCHANGE on -
check "S0: DIARY_RUST_EXCHANGE refuses without DIARY_RUST_RECOVERY=on" '[ $rc != 0 ] && grep -q exchange_needs_main_and_recovery <<<"$out"'
eh=$(envh); run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_RECOVERY on -
check "#3254: DIARY_RUST_RECOVERY refuses without a DIARY_RUST_WRITES tenant, nothing changed" '[ $rc != 0 ] && grep -q switch_error=recovery_needs_writes <<<"$out" && [ "$(envh)" = "$eh" ] && [ ! -e "$F/diary/dry/diary-DIARY_RUST_RECOVERY" ]'
flip DIARY_RUST_WRITES "$U1" -
check "S0: DIARY_RUST_WRITES accepts a single UUID" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_WRITES)" = "$U1" ]'
flip DIARY_RUST_RECOVERY on -
check "S0/#3254: DIARY_RUST_RECOVERY=on flips with MAIN=rust, EMBEDDING=on and a WRITES tenant" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_RECOVERY)" = on ]'
flip DIARY_RUST_EXCHANGE on -
check "S0: DIARY_RUST_EXCHANGE=on flips" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_EXCHANGE)" = on ]'
flip DIARY_CORPUS_BACKEND_IMPL rust -
check "S0: DIARY_CORPUS_BACKEND_IMPL=rust flips as a leaf" '[ $rc = 0 ] && [ "$(cval DIARY_CORPUS_BACKEND_IMPL)" = rust ]'
flip DIARY_RUST_WRITES '*' "$U1"
check "S0: DIARY_RUST_WRITES accepts * expansion from a UUID" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_WRITES)" = "*" ]'
run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3251: check-env-values.sh passes the full S0 Diary .env" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
for k in DIARY_RUST_EXCHANGE DIARY_RUST_RECOVERY DIARY_RUST_WRITES DIARY_CORPUS_BACKEND_IMPL DIARY_RUST_EMBEDDING DIARY_RUST_CONFIG DIARY_MAIN; do
  run bash "$K/diary-rollback-switch.sh" "$k"
  check "S0: diary-rollback-switch.sh rolls back $k (dependents first: no gap, exit 0)" '[ $rc = 0 ] && [ "$(cval "$k")" = - ] && ! grep -q remaining_dependency_gap <<<"$out"'
done
check "S0: rolling back all new switches restores .env and override byte for byte" '[ "$(envh)" = "$before" ]'
run env DRY=1 bash "$K/diary-switch.sh" DIARY_MAIN 1 -
check "S0: DIARY_MAIN refuses values other than rust" '[ $rc = 64 ] && grep -q value_refused <<<"$out"'
check "S0: diary-switches.txt matches diary_switch_keys exactly" '
  diff <(bash -c ". \"$K/lib.sh\"; diary_switch_keys | tr \" \" \"\n\" | LC_ALL=C sort") \
       <(awk "!/^[[:space:]]*(#|$)/ { print \$1 }" "$K/diary-switches.txt" | LC_ALL=C sort)'


# ---------------- S3-S6: native Diary switches (index support, workspace ops, legacy storage, standalone) ----------------
setup s3a; before=$(envh)
for k in DIARY_RUST_INDEX_SUPPORT DIARY_RUST_WORKSPACE_OPS DIARY_RUST_LEGACY_STORAGE; do
  run env DRY=1 bash "$K/diary-switch.sh" "$k" 1 -
  check "S3-S5: $k refuses without a Rust Diary process (main or hybrid), nothing changed" '[ $rc != 0 ] && grep -q native_switch_needs_rust_process <<<"$out" && [ "$(envh)" = "$before" ]'
done
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_STANDALONE 1 -
check "S6: DIARY_RUST_STANDALONE refuses without DIARY_MAIN=rust" '[ $rc != 0 ] && grep -q standalone_needs_main_rust <<<"$out" && [ "$(envh)" = "$before" ]'
for v in on 0 true; do flip DIARY_RUST_INDEX_SUPPORT "$v" -
  check "S3: DIARY_RUST_INDEX_SUPPORT refuses [$v] (strict ^1\$)" '[ $rc = 64 ] && grep -q value_refused <<<"$out"'; done
flip DIARY_MAIN rust -
check "S3-S6 setup: DIARY_MAIN=rust" '[ $rc = 0 ] && [ "$(cval DIARY_MAIN)" = rust ]'
for k in DIARY_RUST_INDEX_SUPPORT DIARY_RUST_WORKSPACE_OPS DIARY_RUST_LEGACY_STORAGE DIARY_RUST_STANDALONE; do
  flip "$k" 1 -
  check "S3-S6: $k=1 flips under DIARY_MAIN=rust with the Rust process running and one override line" '[ $rc = 0 ] && grep -q "^switch=verified $k=\[1\].*rust_process=1" <<<"$out" && [ "$(cval "$k")" = 1 ] && grep -qxF "      $k: \${$k:-}" "$C/docker-compose.override.yml"'
done
run env ROLLBACK=1 bash "$K/diary-switch.sh" DIARY_RUST_STANDALONE 0 1
check "S6: a rollback to a value other than absent is refused" '[ $rc = 64 ] && grep -q value_refused <<<"$out"'
for k in DIARY_RUST_STANDALONE DIARY_RUST_LEGACY_STORAGE DIARY_RUST_WORKSPACE_OPS DIARY_RUST_INDEX_SUPPORT DIARY_MAIN; do
  run bash "$K/diary-rollback-switch.sh" "$k"
  check "S3-S6: diary-rollback-switch.sh rolls back $k" '[ $rc = 0 ] && [ "$(cval "$k")" = - ]'
done
check "S3-S6: rolling back every switch restores .env and override byte for byte" '[ "$(envh)" = "$before" ]'
setup s3b; flip DIARY_RUST_ANSWER shadow -
flip DIARY_RUST_WORKSPACE_OPS 1 -
check "S4: DIARY_RUST_WORKSPACE_OPS=1 flips on the hybrid Rust process (DIARY_RUST_ANSWER=shadow, no DIARY_MAIN)" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_WORKSPACE_OPS)" = 1 ]'
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_STANDALONE 1 -
check "S6: the hybrid process is not enough for DIARY_RUST_STANDALONE" '[ $rc != 0 ] && grep -q standalone_needs_main_rust <<<"$out"'
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_LEGACY_STORAGE 1 -; d=$(dg); tick 75
printf 'echo "diary: invalid DIARY_RUST_LEGACY_STORAGE value (expected unset, empty, 0, or 1)" >>"%s/c/cowork-diary-1/logs"\n' "$FAKE" >"$FAKE/on_sleep"
run env CONFIRM_DRY="$d" bash "$K/diary-switch.sh" DIARY_RUST_LEGACY_STORAGE 1 -; rm -f "$FAKE/on_sleep"
check "S5: a Diary that refuses the native switch value (invalid ... value) fails the forward flip and restores" '[ $rc = 1 ] && grep -q "RESTORE reason=switch_value_refused_by_diary" <<<"$out" && grep -q automatic_restore=complete <<<"$out" && ! grep -q "^DIARY_RUST_LEGACY_STORAGE=" "$A/config/.env"'
setup s3c; flip DIARY_MAIN rust -; flip DIARY_RUST_INDEX_SUPPORT 1 -; flip DIARY_RUST_STANDALONE 1 -
mkdir -p "$S/b"; (cd "$A/state/diary" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0r sha256sum) >"$S/b/manifest-stop.sha"; cp -a "$A/state/diary" "$S/b/state-diary"
run bash "$K/rollback-diary.sh" "$S/b"
check "S3-S6: a Diary image rollback removes the S3-S6 switch lines with DIARY_VERSION (#2636)" '[ $rc = 0 ] && ! grep -qE "DIARY_RUST_(INDEX_SUPPORT|STANDALONE)|DIARY_MAIN" "$A/config/.env" "$C/docker-compose.override.yml"'

# ---- #3483: no standalone Diary while a legacy (WebDAV) Diary owner exists ----
U2=0f0f0f0f-0000-4000-8000-000000000a02
setup s6legacy; flip DIARY_MAIN rust -; flip DIARY_RUST_INDEX_SUPPORT 1 -
mkdir -p "$A/state/web/users/$U2" "$A/state/diary/users/$U2"; printf '{"qa":"synthetic"}\n' >"$A/state/web/users/$U2/migration.json"
before=$(envh)
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_STANDALONE 1 -
check "#3483: DIARY_RUST_STANDALONE is refused while a legacy owner (migration.json, no managed-diary.active) exists" \
  '[ $rc != 0 ] && grep -q "switch_error=standalone_legacy_owner_present:1" <<<"$out" && ! grep -q CONFIRM_DRY <<<"$out" && [ "$(envh)" = "$before" ] && ! grep -q "$U2" <<<"$out" && [ "$(cval DIARY_RUST_STANDALONE)" = - ]'
printf '%s' "$U2" >"$A/state/diary/users/$U2/managed-diary.active"
printf 'DIARY_LEGACY_USER_ID=%s\n' "$(tr a-f A-F <<<"$U1")" >>"$A/config/.env"
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_STANDALONE 1 -
check "#3483: DIARY_LEGACY_USER_ID naming a tenant not on app-managed storage is a legacy owner (any case)" \
  '[ $rc != 0 ] && grep -q "switch_error=standalone_legacy_owner_present:1" <<<"$out"'
drop_lines_re '^DIARY_LEGACY_USER_ID=' "$A/config/.env"; mv "$A/state/web/users" "$A/state/web/users.qa-moved"
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_STANDALONE 1 -
check "#3483: a web users directory the kit cannot read refuses the switch (fail closed)" \
  '[ $rc != 0 ] && grep -q "switch_error=standalone_legacy_owner_unknown" <<<"$out" && [ "$(envh)" = "$before" ]'
mv "$A/state/web/users.qa-moved" "$A/state/web/users"
flip DIARY_RUST_STANDALONE 1 -
check "#3483: once every legacy owner is app-managed the switch goes through" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_STANDALONE)" = 1 ]'

# ---- #3515: the same legacy-owner check as a release/preflight step (check-diary-legacy.sh) ----
U3=0f0f0f0f-0000-4000-8000-000000000a03
setup s6legacycheck
run bash "$K/check-diary-legacy.sh" --conf "$K/kit.conf"
check "#3515: check-diary-legacy.sh passes with no legacy owner" '[ $rc = 0 ] && grep -qx "diary_legacy_owners=0" <<<"$out"'
mkdir -p "$A/state/web/users/$U3"; printf '{"qa":"synthetic"}\n' >"$A/state/web/users/$U3/migration.json"
run bash "$K/check-diary-legacy.sh" --conf "$K/kit.conf"
check "#3515: a migration.json owner without managed-diary.active fails the check (exit 2, count only)" \
  '[ $rc = 2 ] && grep -qx "diary_legacy_owners=1" <<<"$out" && ! grep -q "$U3" <<<"$out"'
mkdir -p "$A/state/diary/users/$U3"; printf '%s' "$U3" >"$A/state/diary/users/$U3/managed-diary.active"
printf 'DIARY_LEGACY_USER_ID=%s\n' "$(tr a-f A-F <<<"$U2")" >>"$A/config/.env"
run bash "$K/check-diary-legacy.sh" --conf "$K/kit.conf"
check "#3515: DIARY_LEGACY_USER_ID naming an unmanaged tenant fails the check (any case)" \
  '[ $rc = 2 ] && grep -qx "diary_legacy_owners=1" <<<"$out" && ! grep -qi "$U2" <<<"$out"'
drop_lines_re '^DIARY_LEGACY_USER_ID=' "$A/config/.env"; mv "$A/state/web/users" "$A/state/web/users.qa-moved"
run bash "$K/check-diary-legacy.sh" --conf "$K/kit.conf"
check "#3515: an unreadable web users directory is unknown, never none (exit 3)" '[ $rc = 3 ] && grep -q "diary_legacy_owners=unknown" <<<"$out"'
mv "$A/state/web/users.qa-moved" "$A/state/web/users"
run bash "$K/check-diary-legacy.sh" --conf "$K/kit.conf" --env "$S/no-such.env"
check "#3515: an unreadable .env is unknown (exit 3)" '[ $rc = 3 ] && grep -q "diary_legacy_owners=unknown" <<<"$out"'
run bash "$K/check-diary-legacy.sh" --bogus
check "#3515: an unknown option is a usage error (exit 64)" '[ $rc = 64 ]'
printf 'COMPOSE_DIR=%s\n' "$C" >"$S/no-appdata.conf"; run bash "$K/check-diary-legacy.sh" --conf "$S/no-appdata.conf"
check "#3515: a kit.conf without APPDATA is refused, never a built-in path (exit 64)" '[ $rc = 64 ] && grep -q conf_appdata_missing <<<"$out"'

# ---- #3559 N2: normalise DIARY_LEGACY_USER_ID (quotes, whitespace, CRLF, export, last-wins) ----
setup s6legacynorm
cp "$A/config/.env" "$S/env.base"
U2_UP=$(tr a-f A-F <<<"$U2")
for raw in   "DIARY_LEGACY_USER_ID=\"$U2\""   "DIARY_LEGACY_USER_ID='$U2'"   "DIARY_LEGACY_USER_ID=\"  $U2_UP  \"$(printf '\r')"   "export DIARY_LEGACY_USER_ID=$U2$(printf '\r')"   "DIARY_LEGACY_USER_ID=\nDIARY_LEGACY_USER_ID=\"$U2\""; do
  cp "$S/env.base" "$A/config/.env"; printf "%b\n" "$raw" >>"$A/config/.env"
  run bash "$K/check-diary-legacy.sh" --conf "$K/kit.conf"
  check "#3559 N2: check-diary-legacy.sh normalises quoted/CRLF/export DIARY_LEGACY_USER_ID"     '[ $rc = 2 ] && grep -qx "diary_legacy_owners=1" <<<"$out" && ! grep -qi "$U2" <<<"$out"'
done
cp "$S/env.base" "$A/config/.env"; printf 'DIARY_MAIN=rust\nDIARY_LEGACY_USER_ID=" %s "\r\n' "$U2_UP" >>"$A/config/.env"
run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_STANDALONE 1 -
check "#3559 N2: diary-switch.sh refuses DIARY_RUST_STANDALONE=1 when quoted/CRLF DIARY_LEGACY_USER_ID is unmanaged"   '[ $rc != 0 ] && grep -q "switch_error=standalone_legacy_owner_present:1" <<<"$out" && ! grep -qi "$U2" <<<"$out"'
for clear in   "DIARY_LEGACY_USER_ID=\"\""   "DIARY_LEGACY_USER_ID=\"   \"$(printf '\r')"   "DIARY_LEGACY_USER_ID=$U2\nDIARY_LEGACY_USER_ID=\"\""; do
  cp "$S/env.base" "$A/config/.env"; printf "%b\n" "$clear" >>"$A/config/.env"
  run bash "$K/check-diary-legacy.sh" --conf "$K/kit.conf"
  check "#3559 N2: empty/cleared DIARY_LEGACY_USER_ID reports 0 legacy owners"     '[ $rc = 0 ] && grep -qx "diary_legacy_owners=0" <<<"$out"'
done
run bash -c '. "$1/lib.sh"; diary_legacy_owners "$2" "$3" "$4"' _ "$K" "$A/state/web/users" "$A/state/diary/users" "$(printf '"%s"\r' "$U2_UP")"
check "#3559 N2: diary_legacy_owners normalises direct quoted/CRLF argument" '[ $rc = 0 ] && [ "$out" = 1 ]'

# ---- PB25 SIGPIPE regression: rollback-diary.sh:47 with production-size (>128 KB) override ----
setup rbd_sigpipe
flip DIARY_RUST_ANSWER shadow -
check "PB25 SIGPIPE setup: DIARY_RUST_ANSWER flipped to shadow and present in override" '[ $rc = 0 ] && grep -qF "DIARY_RUST_ANSWER:" "$C/docker-compose.override.yml"'
python3 - "$C/docker-compose.override.yml" <<'PYPAD'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
src = p.read_text()
anchor = "      DIARY_RUST_ANSWER: ${DIARY_RUST_ANSWER:-}\n"
assert anchor in src, "DIARY_RUST_ANSWER anchor missing in override"
pad = "".join(f"      # padding_line_{i:05d}_0123456789abcdef0123456789abcdef0123456789abcdef\n" for i in range(2500))
p.write_text(src.replace(anchor, anchor + pad, 1))
PYPAD
check "PB25 SIGPIPE setup: diary override inflated past 128KB" '[ "$(wc -c < "$C/docker-compose.override.yml")" -gt 131072 ]'
mkdir -p "$S/bak_sp"
cp -a "$A/state/diary" "$S/bak_sp/state-diary"
(cd "$S/bak_sp/state-diary" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0r sha256sum) >"$S/bak_sp/manifest-stop.sha"
run bash "$K/rollback-diary.sh" "$S/bak_sp"
check "PB25 SIGPIPE: rollback-diary.sh removes diary override switch line on >128KB override under pipefail+trap-PIPE" \
  '[ $rc = 0 ] && ! grep -qF "DIARY_RUST_ANSWER:" "$C/docker-compose.override.yml" && ! grep -q "^DIARY_RUST_ANSWER=" "$A/config/.env" && grep -q "rollback-diary=verified" <<<"$out"'

# ---------------- #3251: Diary switch values in the live .env are checked like the web ones ----------------
setup v3251; cp "$A/config/.env" "$S/env.keep"
check "#3253: the DIARY_RUST_EMBEDDING row is read by both sides" 'grep -qxF "DIARY_RUST_EMBEDDING ^on\$ both" "$K/diary-switches.txt"'
check "#3253: every diary-switches.txt row has a known side" '! awk "!/^[[:space:]]*(#|\$)/ && \$3 !~ /^(diary-rs|diary-py|entrypoint|both)\$/ { print; bad=1 } END { exit !bad }" "$K/diary-switches.txt"'
for good in "DIARY_MAIN=rust" "DIARY_MAIN=" "DIARY_RUST_ANSWER=shadow" "DIARY_RUST_WRITES=$U1" "DIARY_RUST_WRITES=*" "DIARY_RUST_ROUTES=/api/health,/api/day" "DIARY_RUST_INDEX_SUPPORT=1\nDIARY_MAIN=rust" "DIARY_BACKUP_IMPL=rust" "export DIARY_RUST_ANSWER=on"; do
  cp "$S/env.keep" "$A/config/.env"; printf "$good\n" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "#3251: check-env-values.sh accepts Diary [${good%%=*}=...] (allowed by its row)" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
done
for bad in "DIARY_MAIN=1" "DIARY_MAIN=python" "DIARY_RUST_ANSWER=true" "DIARY_RUST_ANSWER= on" 'DIARY_RUST_ANSWER="on"' "DIARY_RUST_WRITES=$U1,$U1" "DIARY_RUST_WRITES=all" "DIARY_RUST_INDEX_SUPPORT=on" "DIARY_BACKUP_IMPL=python3" "DIARY_RUST_EMBEDDING=qa-bad-diary-value"; do
  cp "$S/env.keep" "$A/config/.env"; printf '%s\n' "$bad" >>"$A/config/.env"; k=${bad%%=*}; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "#3251: check-env-values.sh refuses Diary [$k=<bad>] by key name, never printing a value" '[ $rc = 1 ] && grep -qF "env_values=REFUSED keys=[$k]" <<<"$out" && ! grep -qF -e qa-bad-diary-value -e "$SECRET" <<<"$out"'
done
cp "$S/env.keep" "$A/config/.env"; printf 'DIARY_MAIN=1\nNOEVIA_RUST_DRIVE_TOOLS=true\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3251: a bad web and a bad Diary value are named together" '[ $rc = 1 ] && grep -qF "keys=[NOEVIA_RUST_DRIVE_TOOLS DIARY_MAIN]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; printf 'DIARY_RUST_CONFIG=on\nDIARY_RUST_INDEX=on\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3251/#3252: a Diary switch on without the one it needs is refused by name" '[ $rc = 1 ] && grep -qF "dependencies=[DIARY_RUST_CONFIG>DIARY_MAIN DIARY_RUST_INDEX>DIARY_RUST_WRITES]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; printf 'DIARY_RUST_LEGACY_STORAGE=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3251: a native Diary switch without a Rust Diary process is refused" '[ $rc = 1 ] && grep -qF "dependencies=[DIARY_RUST_LEGACY_STORAGE>rust_process]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; mv "$K/diary-switches.txt" "$K/ds.off"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3251: check-env-values.sh without diary-switches.txt refuses (exit 64)" '[ $rc = 64 ] && grep -q diary_table_or_env_unreadable <<<"$out"'
mv "$K/ds.off" "$K/diary-switches.txt"
cp "$S/env.keep" "$A/config/.env"; printf 'DIARY_RUST_EXCHANGE=qa-bad-diary-value\n' >>"$A/config/.env"; eh=$(envh); run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_ANSWER shadow -
check "#3251: a forward Diary flip refuses a .env with a non-strict Diary switch value (key name only)" '[ $rc != 0 ] && grep -q "switch_error=env_diary_switch_value_not_strict:DIARY_RUST_EXCHANGE" <<<"$out" && ! grep -qF qa-bad-diary-value <<<"$out" && [ "$(envh)" = "$eh" ]'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_EXCHANGE
check "#3251: the bad Diary line still rolls back (rollbacks are never refused on a value)" '[ $rc = 0 ] && [ "$(h "$A/config/.env")" = "$(h "$S/env.keep")" ]'

# ---------------- #3252: a Diary rollback that others depend on warns (exit 3) and still removes ----------------
setup g3252; before=$(envh); flip DIARY_MAIN rust -; flip DIARY_RUST_CONFIG shadow -
run bash "$K/diary-rollback-switch.sh" DIARY_MAIN
check "#3252: rolling back DIARY_MAIN while DIARY_RUST_CONFIG is set removes it, names the gap and exits 3" '[ $rc = 3 ] && grep -q "^WARN remaining_dependency_gap:DIARY_RUST_CONFIG>DIARY_MAIN" <<<"$out" && grep -q "^switch=verified_with_warnings DIARY_MAIN=\[-\].*warnings=\[remaining_dependency_gap:DIARY_RUST_CONFIG>DIARY_MAIN" <<<"$out" && ! grep -q "^DIARY_MAIN=" "$A/config/.env" && [ "$(cval DIARY_MAIN)" = - ]'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_CONFIG
check "#3252: rolling the dependent back next ends clean (exit 0) and both files are as before" '[ $rc = 0 ] && ! grep -q remaining_dependency_gap <<<"$out" && [ "$(envh)" = "$before" ]'
flip DIARY_MAIN rust -; flip DIARY_RUST_STANDALONE 1 -; run bash "$K/diary-rollback-switch.sh" DIARY_MAIN
check "#3252: rolling back DIARY_MAIN under DIARY_RUST_STANDALONE warns (exit 3), never refuses" '[ $rc = 3 ] && grep -q "remaining_dependency_gap:DIARY_RUST_STANDALONE>DIARY_MAIN" <<<"$out" && [ "$(cval DIARY_MAIN)" = - ]'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_STANDALONE; check "#3252: then DIARY_RUST_STANDALONE rolls back clean" '[ $rc = 0 ] && [ "$(envh)" = "$before" ]'
flip DIARY_MAIN rust -; flip DIARY_RUST_EMBEDDING on -; flip DIARY_RUST_WRITES "$U1" -; flip DIARY_RUST_RECOVERY on -; flip DIARY_RUST_EXCHANGE on -
check "#3252 setup: MAIN, EMBEDDING, WRITES, RECOVERY and EXCHANGE on" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_EXCHANGE)" = on ]'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_EMBEDDING
check "#3252: rolling back DIARY_RUST_EMBEDDING while RECOVERY is set warns and names RECOVERY (exit 3)" '[ $rc = 3 ] && grep -q "^WARN remaining_dependency_gap:DIARY_RUST_RECOVERY>DIARY_RUST_EMBEDDING" <<<"$out" && [ "$(cval DIARY_RUST_EMBEDDING)" = - ]'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_WRITES
check "#3252/#3254: rolling back DIARY_RUST_WRITES under RECOVERY warns, never refuses" '[ $rc = 3 ] && grep -q "remaining_dependency_gap:DIARY_RUST_RECOVERY>DIARY_RUST_EMBEDDING,DIARY_RUST_RECOVERY>DIARY_RUST_WRITES" <<<"$out" && [ "$(cval DIARY_RUST_WRITES)" = - ]'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_RECOVERY
check "#3252: rolling back DIARY_RUST_RECOVERY while EXCHANGE is set names EXCHANGE (exit 3)" '[ $rc = 3 ] && grep -q "^WARN remaining_dependency_gap:DIARY_RUST_EXCHANGE>DIARY_RUST_RECOVERY " <<<"$out" && [ "$(cval DIARY_RUST_RECOVERY)" = - ]'
run bash "$K/diary-rollback-switch.sh" DIARY_RUST_EXCHANGE; r1=$rc; run bash "$K/diary-rollback-switch.sh" DIARY_MAIN
check "#3252: once the dependents are gone the last rollbacks end clean and the files are as before" '[ $r1 = 0 ] && [ $rc = 0 ] && [ "$(envh)" = "$before" ]'
flip DIARY_RUST_ANSWER shadow -; flip DIARY_RUST_WORKSPACE_OPS 1 -; run bash "$K/diary-rollback-switch.sh" DIARY_RUST_ANSWER
check "#3252: rolling back the only Rust-process switch under a native switch names it (exit 3)" '[ $rc = 3 ] && grep -q "remaining_dependency_gap:DIARY_RUST_WORKSPACE_OPS>rust_process" <<<"$out" && [ "$(cval DIARY_RUST_ANSWER)" = - ]'

# ---------------- #3255: an unreadable .env is never "not set" ----------------
setup u3255; flip DIARY_RUST_ANSWER shadow -; chmod 000 "$A/config/.env"
if [ -r "$A/config/.env" ]; then echo "skip - #3255 tests need a non-root run (root reads a mode-000 file)"
else
  run bash "$K/diary-rollback-switch.sh" DIARY_RUST_ANSWER
  check "#3255: diary-rollback-switch.sh says the .env is unreadable, not not_set (exit 64)" '[ $rc = 64 ] && grep -q "^switch_error=env_unreadable" <<<"$out" && ! grep -q not_set <<<"$out" && ! grep -qF "$SECRET" <<<"$out"'
  run env ROLLBACK=1 bash "$K/diary-switch.sh" DIARY_RUST_ANSWER - shadow
  check "#3255: diary-switch.sh ROLLBACK=1 on an unreadable .env refuses by name (exit 64)" '[ $rc = 64 ] && grep -q "^switch_error=env_unreadable" <<<"$out"'
  run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_INDEX shadow -
  check "#3255: a forward Diary flip on an unreadable .env refuses by name (exit 64)" '[ $rc = 64 ] && grep -q "^switch_error=env_unreadable" <<<"$out"'
  mkdir -p "$S/b"; : >"$S/b/manifest-stop.sha"; run bash "$K/rollback-diary.sh" "$S/b"
  check "#3255: rollback-diary.sh on an unreadable .env refuses by name (exit 64)" '[ $rc = 64 ] && grep -q "^rollback_error=env_unreadable" <<<"$out"'
  run bash "$K/check-env-values.sh" "$A/config/.env"
  check "#3255: check-env-values.sh on an unreadable .env exits 64" '[ $rc = 64 ] && grep -qx env_values_error=env_unreadable <<<"$out"'
  chmod 600 "$A/config/.env"; run bash "$K/diary-rollback-switch.sh" DIARY_RUST_ANSWER
  check "#3255: readable again, the rollback runs" '[ $rc = 0 ] && [ "$(cval DIARY_RUST_ANSWER)" = - ]'
fi

# ---------------- #3214: Diary switch values are read from the `KEY: value` .env form, the shell and the Compose files too ----------------
setup e3214; cp "$A/config/.env" "$S/env.keep"; cp "$C/docker-compose.override.yml" "$S/ovr.keep"; DV=qa-3214-diary-value
run bash "$K/check-env-values.sh" "$A/config/.env"; check "#3214: the Diary fixture (.env, base and override) passes" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
printf '      DIARY_RUST_ANSWER: %s\n' "$DV" >>"$C/docker-compose.override.yml"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3214 (c): a Diary switch value in the override is refused by name and source" '[ $rc = 1 ] && grep -qF "keys=[DIARY_RUST_ANSWER] where=[DIARY_RUST_ANSWER@compose:docker-compose.override.yml]" <<<"$out" && ! grep -qF "$DV" <<<"$out"'
eh=$(envh); run env DRY=1 bash "$K/diary-switch.sh" DIARY_RUST_INDEX shadow -
check "#3214 (c): a forward Diary flip refuses it, changing nothing" '[ $rc != 0 ] && grep -q "switch_error=env_diary_switch_value_not_strict:DIARY_RUST_ANSWER" <<<"$out" && [ "$(envh)" = "$eh" ] && ! grep -qF "$DV" <<<"$out"'
cp "$S/ovr.keep" "$C/docker-compose.override.yml"; printf '      DIARY_RUST_ANSWER: ${DIARY_RUST_ANSWER:-}\n' >>"$C/docker-compose.override.yml"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3214 (c): a Diary pass-through line passes" '[ $rc = 0 ]'
cp "$S/ovr.keep" "$C/docker-compose.override.yml"; run env DIARY_MAIN="$DV" bash "$K/check-env-values.sh" "$A/config/.env"
check "#3214 (b): a Diary switch exported in the shell with a value its row does not allow is refused" '[ $rc = 1 ] && grep -qF "keys=[DIARY_MAIN] where=[DIARY_MAIN@shell]" <<<"$out" && ! grep -qF "$DV" <<<"$out"'
run env DIARY_MAIN=rust bash "$K/check-env-values.sh" "$A/config/.env"; check "#3214 (b): a shell export its row allows passes" '[ $rc = 0 ]'
printf 'DIARY_RUST_ANSWER: on\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3214 (a): a Diary switch in the \`KEY: value\` .env form is refused" '[ $rc = 1 ] && grep -qF "keys=[DIARY_RUST_ANSWER] where=[DIARY_RUST_ANSWER@env:]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"

echo "release-kit diary: $passes passed, $fails failed"
[ "$fails" = 0 ]
