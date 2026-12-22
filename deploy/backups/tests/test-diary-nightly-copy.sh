#!/bin/bash
# Tests of diary-nightly-copy.sh with made-up data only. Needs Linux, sqlite3 and /dev/shm; no root. MUTANTS=1 also breaks the script on purpose.
set -uo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd); S=${SCRIPT:-$here/../diary-nightly-copy.sh}
B=$(mktemp -d /dev/shm/diary-copy-test.XXXXXX); trap 'rm -rf -- "$B"' EXIT
PASS=0; FAIL=0
ok() { PASS=$((PASS + 1)); [ -n "${QUIET:-}" ] || echo "  pass: $1"; }
no() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }
is() { if [ "$2" = "$3" ]; then ok "$1"; else no "$1 (wanted '$3', got '$2')"; fi; }
D=$B/dest; SECRET=QA-MADE-UP-LINE-7731; NAME='QA private title 7731'; T=$(date +%F)
N="$B/users/one/Important Things/Diary"; A=$B/app
conf() { printf '%s\n' "NOTES_GLOB=$B/users/*/Important Things/Diary" "APP_DIR=$A" "DEST_MOUNT=${MNT:-/dev/shm}" "DEST=$D" "NOTIFY=$B/notify" "KEEP_DAYS=7" >"$B/conf"; }
fresh() {
  chmod -R u+rwx "$B" 2>/dev/null; rm -rf "$B"/{users,app,dest,sent,elsewhere}; mkdir -p "$N/2026" "$A/sub"; conf
  printf '#!/bin/bash\nprintf "%%s\\n" "$*" >>%s/sent\n' "$B" >"$B/notify"; chmod +x "$B/notify"
  for i in 1 2 3 4 5 6; do echo "$SECRET $i" >"$N/2026/$NAME $i.md"; done; : >"$N/empty.md"
  sqlite3 "$A/index.db" "create table t(x); insert into t values('$SECRET'); create virtual table f using fts5(x); insert into f values('$SECRET')"
  # a vector table whose extension this sqlite3 does not have, as in the real index
  sqlite3 -cmd '.dbconfig defensive off' "$A/index.db" "pragma writable_schema=1; insert into sqlite_schema values('table','v','v',0,'CREATE VIRTUAL TABLE v USING vec0(e float[4])')" >/dev/null
  sqlite3 "$A/sub/wal.db" "pragma journal_mode=wal; create table t(x); insert into t values('$SECRET')" >/dev/null
  echo '{}' >"$A/state.json"; : >"$A/writer.lock"
}
run() { OUT=$(DIARY_COPY_CONF=$B/conf RETRY_S=0 bash "$S" "$@" 2>&1); RC=$?; }
sent() { if [ -f "$B/sent" ]; then grep -c . "$B/sent"; else echo 0; fi; }
leak() { printf '%s\n' "$OUT" | cat - "$D/copy.log" "$B/sent" 2>/dev/null | grep -cE "$SECRET|QA private|index\.db|Important|2026/"; }
# only what appeared since this test began: another run may be going on
before=$(ls -d /dev/shm/diary-copy.?????? 2>/dev/null)
left() { { ls -d /dev/shm/diary-copy.?????? 2>/dev/null | grep -vxF "${before:-none}"; ls -d "$D"/.new-* 2>/dev/null; } | wc -l; }

echo "== a normal night"
fresh; run
is "it succeeds" "$RC" 0; is "both copies are there" "$(ls "$D" | grep -c "$T.tar.gz")" 2; is "no alert" "$(sent)" 0
mkdir "$B/elsewhere"; tar -xzf "$D/notes-$T.tar.gz" -C "$B/elsewhere"; is "the notes come back identical" "$(diff -r "$N" "$B/elsewhere" >/dev/null && echo same)" same
rm -rf "$B/elsewhere"; mkdir "$B/elsewhere"; tar -xzf "$D/app-$T.tar.gz" -C "$B/elsewhere"
is "the index comes back readable" "$(sqlite3 "$B/elsewhere/index.db" 'select x from t')" "$SECRET"; is "so does the database in WAL mode" "$(sqlite3 "$B/elsewhere/sub/wal.db" 'select x from t')" "$SECRET"
is "with the vector table this sqlite3 does not know" "$(sqlite3 "$B/elsewhere/index.db" "select count(*) from sqlite_schema where name='v'")" 1
is "lock files are left out" "$(find "$B/elsewhere" -name '*.lock' | wc -l)" 0; is "other files are in" "$(cat "$B/elsewhere/state.json")" '{}'
is "folder and copies are closed to others" "$(find "$D" -perm /077 | wc -l)" 0; is "no name and no line of the Diary is printed, logged or sent" "$(leak)" 0; is "nothing is left behind" "$(left)" 0
run; is "a second run on the same day keeps one copy each" "$RC $(ls "$D" | grep -c tar.gz)" "0 2"

echo "== while the app is writing"
fresh; (exec 8> >(sqlite3 "$A/sub/wal.db" >/dev/null 2>&1); for i in $(seq 200); do echo "insert into t values($i);" >&8; done; sleep 2) & run; wait
is "the copy is good" "$RC" 0; rm -rf "$B/elsewhere"; mkdir "$B/elsewhere"; tar -xzf "$D/app-$T.tar.gz" -C "$B/elsewhere"; is "and passes its check" "$(sqlite3 "$B/elsewhere/sub/wal.db" 'pragma integrity_check')" ok

echo "== seven days"
fresh; mkdir -p "$D"; for i in 1 5 6 7 8 30; do : >"$D/notes-$(date -d "-$i days" +%F).tar.gz"; : >"$D/app-$(date -d "-$i days" +%F).tar.gz"; done
echo mine >"$D/notes-holiday.tar.gz"; echo mine >"$D/letter.txt"; ln -s "$N/empty.md" "$D/notes-2001-01-01.tar.gz"; mkdir "$D/notes-2001-01-02.tar.gz"; run
is "today and the six days before stay" "$(ls "$D" | grep -cE "^notes-20[2-9].*gz$")" 4; is "for the app part too" "$(ls "$D" | grep -c '^app-20')" 4
is "nothing else is touched" "$(cat "$D/notes-holiday.tar.gz" "$D/letter.txt" | grep -c mine)$([ -L "$D/notes-2001-01-01.tar.gz" ] && [ -d "$D/notes-2001-01-02.tar.gz" ] && [ -f "$N/empty.md" ] && echo ok)" 2ok

echo "== trouble: old copies stay, one alert, the other part still runs"
old() { for i in 2 9; do : >"$D/notes-$(date -d "-$i days" +%F).tar.gz"; done; }
fresh; run; rm -rf "$D/notes-$T.tar.gz"; old; rm -rf "$N"; run
is "notes folder gone: failure, old ones kept" "$RC $(ls "$D" | grep -c ^notes-)" "1 2"; is "one alert" "$(sent)" 1; is "the app part was still copied" "$(grep -c 'OK app' "$D/copy.log")" 2; is "no leak" "$(leak)" 0
fresh; run; old; rm -f "$N"/2026/*[1-4].md; run; is "more than half of the notes gone: refused, today's earlier copy and the old ones kept" "$RC $(ls "$D" | grep -c ^notes-) $(tar -tzf "$D/notes-$T.tar.gz" | grep -c md)" "1 3 7"
fresh; run; rm -f "$N"/2026/*[1-3].md; run; is "a few notes gone is normal" "$RC" 0
fresh; rm -f "$N"/2026/* "$N/empty.md"; run; is "an empty folder is refused" "$RC $(ls "$D" | grep -c ^notes-)" "1 0"
fresh; mkdir -p "$B/users/two/Important Things/Diary"; run; is "two matching folders are refused" "$RC $(ls "$D" | grep -c ^notes-)" "1 0"
fresh; mv "$N" "$B/elsewhere"; ln -s "$B/elsewhere" "$N"; run; is "a link in place of the folder is refused" "$RC $(ls "$D" | grep -c ^notes-)" "1 0"
fresh; chmod 000 "$N/2026/$NAME 3.md"; run; is "an unreadable note is a failure" "$RC $(ls "$D" | grep -c ^notes-)" "1 0"; is "its name does not get out" "$(leak)" 0
fresh; mkdir -p "$B/bin"; printf '#!/bin/bash\n%s "$@"; r=$?; case "$1$*" in -czf*users*) echo later >>"%s/2026/%s 1.md" ;; esac; exit $r\n' "$(command -v tar)" "$N" "$NAME" >"$B/bin/tar"; chmod +x "$B/bin/tar"
PATH=$B/bin:$PATH run; is "a note that changes during every try: no copy that does not match" "$RC $(ls -A "$D" | grep -c notes-20)" "1 0"; is "after three tries" "$(grep -c later "$N/2026/$NAME 1.md")" 3
fresh; dd if=/dev/urandom of="$A/sub/wal.db" bs=4096 count=4 2>/dev/null; run; is "a broken database is a failure" "$RC $(ls "$D" | grep -c ^app-)" "1 0"; is "the notes are still copied" "$(ls "$D" | grep -c ^notes-)" 1; is "nothing is left behind" "$(left)" 0
fresh; MNT=$B conf; run; is "backup drive not mounted: nothing is written" "$RC $([ -e "$D" ] && echo there || echo none)" "1 none"; is "with an alert" "$(sent)" 1
fresh; mkdir -p "$D"; exec 7>>"$D/.lock"; flock 7; run; is "a second copy at the same time does nothing" "$RC $(ls "$D" | wc -l)" "0 0"; exec 7>&-
fresh; echo 'EVIL=$(touch /dev/shm/x)' >>"$B/conf"; run; is "an unknown setting stops it" "$RC" 1

echo "== the second look"
fresh; run --check; is "never copied: alert for both" "$RC $(sent)" "1 2"
fresh; run; run --check; is "copied today: quiet" "$RC $(sent)" "0 0"; touch -d '-40 hours' "$D/last-good-notes"; run --check; is "40 hours old: alert" "$RC $(sent)" "1 1"

echo "RESULT diary nightly copy: passed $PASS, failed $FAIL"
if [ -n "${MUTANTS:-}" ]; then
  n=0; alive=0
  m() { n=$((n + 1)); python3 - "$S" "$B/mutant.sh" "$1" "$2" <<'P' || { echo "NOT FOUND: $1"; alive=$((alive + 1)); return; }
import sys
s=open(sys.argv[1]).read(); a,b=sys.argv[3:]
if s.count(a)<1: sys.exit(1)
open(sys.argv[2],'w').write(s.replace(a,b))
P
    cp "$B/mutant.sh" /dev/shm/mutant-diary.$$; if MUTANTS='' QUIET=1 SCRIPT=/dev/shm/mutant-diary.$$ timeout 170 bash "$0" >/dev/null 2>&1; then echo "SURVIVED: $1"; alive=$((alive + 1)); else echo "caught: $1"; fi; rm -f /dev/shm/mutant-diary.$$; }
  m 'umask 077' 'umask 022'; m '[ "$n" -gt 0 ] ||' 'true ||'; m '[ $((n * 2)) -ge "$had" ] ||' 'true ||'
  m '&& tar -dzf "$new" -C "$src" >/dev/null 2>&1 ||' '||'; m '[[ $day > $cut ]] && continue' 'true'; m '&& ! -L $f ]]' ']]'
  m 'if "$part"; then prune "$part"; else' 'prune "$part"; if "$part"; then :; else'; m '[ "${#found[@]}" = 1 ] &&' ''
  m "= ok ] || return 1 ;;" "= ok ] || true ;;"; m '*.lock | *-wal' '*-wal'; m "mountpoint -q -- \"\$DEST_MOUNT\" ||" 'true ||'
  m 'flock -n 9 ||' 'true ||'; m ">/dev/null 2>&1 && tar -dzf" "&& tar -dzf"; m "stop 'unknown setting'" 'true'
  m 'rm -rf -- "$work"; ' ''; m '-le $((MAX_AGE_H * 3600))' '-ge 0'
  echo "RESULT mutants: $n, not caught: $alive"; [ "$alive" = 0 ] || FAIL=1
fi
[ "$FAIL" = 0 ] && [ "$PASS" -gt 0 ]
