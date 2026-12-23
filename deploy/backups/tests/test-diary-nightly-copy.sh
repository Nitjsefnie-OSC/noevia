#!/bin/bash
# Tests of diary-nightly-copy.sh and novie-memory-pack.py with made-up data only. Needs Linux, sqlite3, python3 and /dev/shm; no root. MUTANTS=1 also breaks the script on purpose.
set -uo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd); S=${SCRIPT:-$here/../diary-nightly-copy.sh} K=${PACKER:-$here/../novie-memory-pack.py}
B=$(mktemp -d /dev/shm/diary-copy-test.XXXXXX); trap 'rm -rf -- "$B"' EXIT
PASS=0; FAIL=0
ok() { PASS=$((PASS + 1)); [ -n "${QUIET:-}" ] || echo "  pass: $1"; }
no() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }
is() { if [ "$2" = "$3" ]; then ok "$1"; else no "$1 (wanted '$3', got '$2')"; fi; }
D=$B/dest; SECRET=QA-MADE-UP-LINE-7731; NAME='QA private title 7731'; T=$(date +%F)
N="$B/users/one/Important Things/Diary"; A=$B/app
conf() { printf '%s\n' "NOTES_GLOB=$B/users/*/Important Things/Diary" "APP_DIR=$A" "DEST_MOUNT=${MNT:-/dev/shm}" "DEST=$D" "NOTIFY=$B/notify" "KEEP_DAYS=7" >"$B/conf"; }
fresh() {
  chmod -R u+rwx "$B" 2>/dev/null; rm -rf "$B"/{users,app,dest,sent,elsewhere,bin,log,home,asked}; mkdir -p "$N/2026" "$A/sub"; conf
  printf '#!/bin/bash\nprintf "%%s\\n" "$*" >>%s/sent\n' "$B" >"$B/notify"; chmod +x "$B/notify"
  for i in 1 2 3 4 5 6; do echo "$SECRET $i" >"$N/2026/$NAME $i.md"; done; : >"$N/empty.md"
  sqlite3 "$A/index.db" "create table t(x); insert into t values('$SECRET'); create virtual table f using fts5(x); insert into f values('$SECRET')"
  # a vector table whose extension this sqlite3 does not have, as in the real index
  sqlite3 -cmd '.dbconfig defensive off' "$A/index.db" "pragma writable_schema=1; insert into sqlite_schema values('table','v','v',0,'CREATE VIRTUAL TABLE v USING vec0(e float[4])')" >/dev/null
  sqlite3 "$A/sub/wal.db" "pragma journal_mode=wal; create table t(x); insert into t values('$SECRET')" >/dev/null
  echo '{}' >"$A/state.json"; : >"$A/writer.lock"
}
run() { OUT=$(DIARY_COPY_CONF=$B/conf DIARY_COPY_NOTIFY=$B/notify RETRY_S=0 PATH=$B/bin:$PATH bash "$S" "$@" 2>&1); RC=$?; }
sent() { if [ -f "$B/sent" ]; then grep -c . "$B/sent"; else echo 0; fi; }
leak() { printf '%s\n' "$OUT" | cat - "$D/copy.log" "$B/sent" 2>/dev/null | grep -cE "$SECRET|QA private|index\.db|Important|2026/"; }
left() { ls -d "$D"/.new-* "$D"/.work-* 2>/dev/null | wc -l; }
bin() { mkdir -p "$B/bin"; printf '#!/bin/bash\n%s\n' "$2" >"$B/bin/$1"; chmod +x "$B/bin/$1"; } # a stand-in for one tool
real() { command -v "$1"; }

echo "== a normal night"
fresh; run
is "it succeeds" "$RC" 0; is "both copies are there" "$(ls "$D" | grep -c "$T.tar.gz")" 2; is "no alert" "$(sent)" 0
mkdir "$B/elsewhere"; tar -xzf "$D/notes-$T.tar.gz" -C "$B/elsewhere"; is "the notes come back identical" "$(diff -r "$N" "$B/elsewhere" >/dev/null && echo same)" same
rm -rf "$B/elsewhere"; mkdir "$B/elsewhere"; tar -xzf "$D/app-$T.tar.gz" -C "$B/elsewhere"
is "the index comes back readable" "$(sqlite3 "$B/elsewhere/index.db" 'select x from t')" "$SECRET"; is "so does the database in WAL mode" "$(sqlite3 "$B/elsewhere/sub/wal.db" 'select x from t')" "$SECRET"
is "with the vector table this sqlite3 does not know" "$(sqlite3 "$B/elsewhere/index.db" "select count(*) from sqlite_schema where name='v'")" 1
is "no helper file of a database is in the copy" "$(tar -tzf "$D/app-$T.tar.gz" | grep -cE -- '-(wal|shm)$')" 0; is "a database keeps its mode" "$(stat -c %a "$B/elsewhere/index.db")" "$(stat -c %a "$A/index.db")"
is "lock files are left out" "$(find "$B/elsewhere" -name '*.lock' | wc -l)" 0; is "other files are in" "$(cat "$B/elsewhere/state.json")" '{}'
is "folder and copies are closed to others" "$(find "$D" -perm /077 | wc -l)" 0; is "no name and no line of the Diary is printed, logged or sent" "$(leak)" 0; is "nothing is left behind" "$(left)" 0
run; is "a second run on the same day keeps one copy each" "$RC $(ls "$D" | grep -c tar.gz)" "0 2"

echo "== while the app is writing"
fresh; (exec 8> >(sqlite3 "$A/sub/wal.db" >/dev/null 2>&1); for i in $(seq 200); do echo "insert into t values($i);" >&8; done; sleep 2) & run; wait
is "the copy is good" "$RC" 0; rm -rf "$B/elsewhere"; mkdir "$B/elsewhere"; tar -xzf "$D/app-$T.tar.gz" -C "$B/elsewhere"; is "and passes its check" "$(sqlite3 "$B/elsewhere/sub/wal.db" 'pragma integrity_check')" ok

fresh; mkfifo "$B/in"; sqlite3 "$A/sub/wal.db" <"$B/in" >/dev/null 2>&1 & exec 8>"$B/in"; echo "pragma wal_autocheckpoint=0; insert into t values('only in the WAL file');" >&8; sleep 0.5
bin sqlite3 "printf '%s\\n' \"\$*\" >>$B/log; exec $(real sqlite3) \"\$@\""; run; exec 8>&-; wait; rm -f "$B/in"; mkdir "$B/elsewhere"; tar -xzf "$D/app-$T.tar.gz" -C "$B/elsewhere"
is "what is not yet in the main file comes along" "$(sqlite3 "$B/elsewhere/sub/wal.db" "select count(*) from t where x='only in the WAL file'")" 1; is "live databases are opened read-only" "$(grep "$A" "$B/log" | grep -vc -- -readonly)" 0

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
fresh; bin tar "$(real tar) \"\$@\"; r=\$?; case \"\$1\$*\" in -czf*users*) echo later >>'$N/2026/$NAME 1.md' ;; esac; exit \$r"
run; is "a note that changes during every try: no copy that does not match" "$RC $(ls -A "$D" | grep -c notes-20)" "1 0"; is "after three tries" "$(grep -c later "$N/2026/$NAME 1.md")" 3
fresh; bin tar "$(real tar) \"\$@\"; r=\$?; case \"\$1\$*\" in -dzf*users*) : >\"$N/new \$\$.md\" ;; esac; exit \$r"
run; is "a note that appears during every try: not called complete" "$RC $(ls -A "$D" | grep -c notes-20)" "1 0"
fresh; dd if=/dev/urandom of="$A/sub/wal.db" bs=4096 count=4 2>/dev/null; run; is "a broken database is a failure" "$RC $(ls "$D" | grep -c ^app-)" "1 0"; is "the notes are still copied" "$(ls "$D" | grep -c ^notes-)" 1; is "nothing is left behind" "$(left)" 0
fresh; MNT=$B conf; run; is "backup drive not mounted: nothing is written" "$RC $([ -e "$D" ] && echo there || echo none)" "1 none"; is "with an alert" "$(sent)" 1
fresh; mkdir -p "$D"; exec 7>>"$D/.lock"; flock 7; run; is "a second copy at the same time does nothing" "$RC $(ls "$D" | wc -l)" "0 0"; exec 7>&-
fresh; echo 'EVIL=$(touch /dev/shm/x)' >>"$B/conf"; run; is "an unknown setting stops it" "$RC" 1

fresh; run; for f in "$N"/2026/*.md; do : >"$f"; done; run; is "all notes emptied, same number of files: refused" "$RC $(sent) $(tar -xzOf "$D/notes-$T.tar.gz" | grep -c "$SECRET")" "1 1 6"
fresh; for f in "$N"/2026/*.md; do : >"$f"; done; run; is "only empty notes on the very first night: refused" "$RC $(ls "$D" | grep -c ^notes-)" "1 0"
fresh; head -c 90000 /dev/urandom >"$N/big.md"; run; rm -f "$N"/2026/*; run; is "most files gone, but the big one is there: refused" "$RC $(sent)" "1 1"
fresh; for i in 1 2 3; do head -c 90000 /dev/urandom >"$N/big$i.md"; done; run; for i in 1 2 3; do echo x >"$N/big$i.md"; done; run; is "most of the text gone: refused" "$RC $(sent)" "1 1"
fresh; run; rm -f "$A/index.db"; run; is "a database missing: refused, today's earlier copy kept" "$RC $(sent) $(tar -tzf "$D/app-$T.tar.gz" | grep -c index.db)" "1 1 1"; is "its name does not get out" "$(leak)" 0
big() { sqlite3 "$1" "create table if not exists big(x); with recursive c(n) as (select 1 union all select n+1 from c where n<$2) insert into big select randomblob(1000) from c"; }
fresh; big "$A/index.db" 900; big "$A/diary.db" 90; run; : >"$A/diary.db"; run; is "one database emptied, a much bigger one is still there: refused" "$RC $(sent) $(printf '%s' "$OUT" | grep -c 'half as big')" "1 1 1"
fresh; big "$A/index.db" 900; big "$A/diary.db" 90; run; rm "$A/diary.db"; sqlite3 "$A/diary.db" 'create table big(x)'; run; is "one database made anew: refused" "$RC $(sent)" "1 1"; is "today's earlier copy still has it" "$(tar -xzOf "$D/app-$T.tar.gz" ./diary.db | wc -c)" "$(awk '/diary.db/ {print $1}' "$D/last-good-app")"
fresh; big "$A/index.db" 90; run; big "$A/index.db" 400; run; is "a database that grows is normal" "$RC" 0
fresh; run; for i in 1 2 3 4 5; do : >"$N/2026/$NAME $i.md"; done; head -c 9000 /dev/urandom >"$N/2026/$NAME 6.md"; run; is "most notes emptied while one grew: refused" "$RC $(sent)" "1 1"
for how in ':' 'echo garbage' 'echo 3'; do fresh; run; eval "$how" >"$D/last-good-notes"; run; is "a damaged record ($how): refused, not taken for a first night" "$RC $(sent) $(printf '%s' "$OUT" | grep -c damaged)" "1 1 1"; done
fresh; run; head -n 1 "$D/last-good-app" >"$B/x"; cat "$B/x" >"$D/last-good-app"; run; is "a record without its list of databases: refused" "$RC $(sent) $(printf '%s' "$OUT" | grep -c damaged)" "1 1 1"
fresh; bin mv "case \"\$*\" in *new-good*) exit 1 ;; esac; exec $(real mv) \"\$@\""; run; is "the record cannot be put in place: not called good" "$RC $(sent) $(printf '%s' "$OUT" | grep -c OK)" "1 2 0"
fresh; bin sync "case \"\$*\" in *new-good*) exit 1 ;; esac; exec $(real sync) \"\$@\""; run; is "the record does not reach the drive: not called good" "$RC $(sent) $(printf '%s' "$OUT" | grep -c OK)" "1 2 0"
fresh; sed -i -E 's#^(DEST|APP_DIR|NOTES_GLOB)=.*#&//#' "$B/conf"; mkdir -p "$D"; : >"$D/notes-$(date -d '-9 days' +%F).tar.gz"; run; is "slashes at the end of the settings change nothing" "$RC $(ls "$D" | grep -c '^notes-')" "0 1"
fresh; sed -i -E 's#^APP_DIR=.*#&/#' "$B/conf"; mv "$A" "$B/elsewhere"; ln -s "$B/elsewhere" "$A"; run; is "and do not hide a link" "$RC $(ls "$D" | grep -c ^app-)" "1 0"; rm -f "$A"
fresh; rm -f "$A/index.db" "$A/sub/wal.db"; run; is "no database at all: refused, also the first time" "$RC $(ls "$D" | grep -c ^app-)" "1 0"
fresh; for i in $(seq 30); do echo x >"$A/waiting-$i"; done; run; rm -f "$A"/waiting-*; run; is "waiting entries that were saved meanwhile are normal" "$RC $(sent)" "0 0"
fresh; echo x >"$A/a-waiting"; bin cp "rm -f '$A/a-waiting'; exec $(real cp) \"\$@\""; run; is "one that goes while copying, too" "$RC $(ls "$D" | grep -c ^app-)" "0 1"
fresh; ln -s x "$N/a link"; run; is "a link among the notes does not stop the copy" "$RC $(ls "$D" | grep -c ^notes-)" "0 1"
fresh; ln -s x "$A/a link"; run; is "a link in the app folder is reported" "$RC $(sent)" "1 1"
fresh; mv "$A" "$B/elsewhere"; ln -s "$B/elsewhere" "$A"; run; is "a link in place of the app folder is refused" "$RC $(ls "$D" | grep -c ^app-) $(printf '%s' "$OUT" | grep -c 'folder is missing')" "1 0 1"; rm -f "$A"
fresh; mkdir -p "$D" "$A/corpus/QA private folder"; echo x >"$A/corpus/QA private folder/c.md"; bin mkdir "case \"\$*\" in *'QA private'*) echo \"mkdir: cannot create '\$3'\" >&2; exit 1 ;; esac; exec $(real mkdir) \"\$@\""; run; is "a tool that names a folder in its error" "$RC $(leak)" "1 0"
fresh; bin df 'echo h; echo "x 1 1 5000 1% /"'; run; is "no room on the backup drive: both refused" "$RC $(sent) $(ls "$D" | grep -c gz)" "1 2 0"
fresh; mkdir -p "$D/notes-$T.tar.gz"; run; is "a folder in the way of today's name: not called good, nothing put into it" "$RC $(printf '%s' "$OUT" | grep -c 'OK notes') $(ls -A "$D/notes-$T.tar.gz" | wc -l)" "1 0 0"
fresh; mkdir -p "$B/elsewhere"; ln -s "$B/elsewhere" "$D"; run; is "a link in place of the backup folder is refused" "$RC $(ls -A "$B/elsewhere" | wc -l)" "1 0"; rm -f "$D"
fresh; mkdir -p "$D"; chmod 755 "$D"; run; is "a backup folder that was open is closed" "$(stat -c %a "$D")" 700
kill_at() { fresh; bin tar "case \"\$*\" in *work-*) touch $B/log; sleep 3 ;; esac; exec $(real tar) \"\$@\""; DIARY_COPY_CONF=$B/conf DIARY_COPY_NOTIFY=$B/notify RETRY_S=0 PATH=$B/bin:$PATH bash "$S" >/dev/null 2>&1 & p=$!; until [ -e "$B/log" ]; do sleep 0.1; done; kill "-$1" $p; wait $p 2>/dev/null; rm -rf "$B/bin"; }
kill_at TERM; sleep 3; is "stopped politely: nothing is left behind" "$(left)" 0
kill_at KILL; is "killed hard: something is left, in the closed folder" "$([ "$(left)" -gt 0 ] && echo yes)" yes; sleep 3; run; is "and the next copy removes it" "$RC $(left)" "0 0"
is "nothing is ever put into memory" "$(ls -d /dev/shm/diary-copy.* 2>/dev/null | wc -l)" 0

echo "== alarms that somebody hears"
fresh; rm -f "$B/conf"; run; is "settings gone: alert" "$RC $(sent)" "1 1"; run --check; is "from the second look too" "$RC $(sent)" "1 2"
fresh; sed -i '1i KEEPDAYS=7' "$B/conf"; bin nobody ''; OUT=$(DIARY_COPY_CONF=$B/conf DIARY_COPY_NOTIFY=$B/bin/nobody bash "$S"); is "a misspelt setting above NOTIFY: alert where NOTIFY says" "$(sent)" 1

echo "== the second look"
fresh; run --check; is "never copied: alert for both" "$RC $(sent)" "1 2"
fresh; run; run --check; is "copied today: quiet" "$RC $(sent)" "0 0"; touch -d '-40 hours' "$D/last-good-notes"; run --check; is "40 hours old: alert" "$RC $(sent)" "1 1"; touch -d '+3 days' "$D/last-good-notes"; run --check; is "a date in the future: alert" "$RC $(sent)" "1 2"

echo "== Novie's home, fetched from the other machine"
H=$B/home
home() { # a made-up home, and an ssh that starts the packer here, as the forced command would over there
  fresh; mkdir -p "$H/memories/QA private folder" "$H/mac" "$H/x/node_modules" "$H/empty"; printf '%s\n' "NOVIE_HOST=${1:-her@engine}" "NOVIE_KEY=${2:-/root/key}" >>"$B/conf"
  for i in 1 2 3 4 5 6; do echo "$SECRET $i" >"$H/memories/QA private folder/$i.md"; done; echo no >"$H/mac/his.txt"; echo no >"$H/x/node_modules/lib.js"; mkdir "$H/keys"; echo no >"$H/keys/id"; echo no >"$H/.env"; echo no >"$H/x/.env"; echo yes >"$H/x/env"; for i in .env.bak x/.env.before-1222 auth.json x/auth.json; do echo no >"$H/$i"; done; ln -s /etc/hostname "$H/a link"
  sqlite3 "$H/state.db" "pragma journal_mode=wal; create table t(x); insert into t values('$SECRET')" >/dev/null; big "$H/second" 50; echo mine >"$H/.copy-record"; chmod 640 "$H/state.db"
  bin ssh "printf '%s\\n' \"\$*\" >>$B/asked; exec python3 '$K' --home '$H' --skip mac --skip keys --skip-name node_modules --skip-name '.env*' --skip-name auth.json"
}
her() { ls "$D" | grep -c '^novie-'; }
out() { rm -rf "$B/elsewhere"; mkdir "$B/elsewhere"; tar -xzf "$D/novie-$T.tar.gz" -C "$B/elsewhere"; }
work() { find "$H" -maxdepth 1 -name '.copy-work-*' | wc -l; }
home; run; is "three copies, no alert" "$RC $(ls "$D" | grep -c "$T.tar.gz") $(sent)" "0 3 0"; out; E=$B/elsewhere
is "her files come back identical" "$(diff -r "$H/memories" "$E/memories" >/dev/null && echo same)" same; is "her database comes back readable" "$(sqlite3 "$E/state.db" 'select x from t; pragma integrity_check' | tr '\n' ' ')" "$SECRET ok "
is "a database without .db in its name is known too" "$(sqlite3 "$E/second" 'select count(*) from big')" 50; is "with its mode" "$(stat -c %a "$E/state.db")" 640; is "a link stays a link" "$(readlink "$E/a link")" /etc/hostname; is "empty folders come along" "$([ -d "$E/empty" ] && echo yes)" yes
is "the Mac, what can be built again, keys and .env files stay out, wherever they are" "$(ls -d "$E/mac" "$E/x/node_modules" "$E/keys" "$E"/.env* "$E"/x/.env* "$E"/{,x/}auth.json 2>/dev/null | wc -l) $(cat "$E/x/env") $(tar -tzf "$D/novie-$T.tar.gz" | grep -cE "^\./(mac|keys)")" "0 yes 0"
is "no name and no line of hers is printed, logged or sent" "$(leak)$(printf '%s' "$OUT" | grep -c 'state.db')" 00; is "nor kept in the record" "$(grep -cE 'state|second|QA' "$D/last-good-novie")" 0
is "closed to others" "$(find "$D" -perm /077 | wc -l)" 0; is "nothing is left behind, here or there" "$(left) $(work)" "0 0"; is "only this key, a known machine, never a question" "$(grep -c -- '-i /root/key .*IdentitiesOnly=yes .*BatchMode=yes .*StrictHostKeyChecking=yes .*-- her@engine pack' "$B/asked")" 1
run; is "a second run on the same day keeps one" "$RC $(her)" "0 1"; run --check; is "the second look is quiet" "$RC" 0; rm "$D/last-good-novie"; run --check; is "and speaks up when her copy is missing" "$RC $(sent)" "1 1"
fresh; run; is "without NOVIE_HOST nothing is asked for" "$RC $(her)" "0 0"
home; mkfifo "$B/in"; sqlite3 "$H/state.db" <"$B/in" >/dev/null 2>&1 & exec 8>"$B/in"; echo "pragma wal_autocheckpoint=0; insert into t values('only in the WAL file');" >&8; sleep 0.5; run; exec 8>&-; wait; rm -f "$B/in"; out
is "what is only in the WAL file comes along, the helper files do not" "$RC $(sqlite3 "$B/elsewhere/state.db" "select count(*) from t where x like 'only%'") $(tar -tzf "$D/novie-$T.tar.gz" | grep -cE -- '-(wal|shm)$')" "0 1 0"
home; ln "$H/memories/QA private folder/1.md" "$H/same"; mkfifo "$H/pipe"; run; out; is "a second name for a file is a whole file, a pipe is left out" "$RC $(cat "$B/elsewhere/same") $(ls "$B/elsewhere" | grep -c pipe)" "0 $SECRET 1 0"
home; touch "$H/$(printf 'odd\377name\nline')"; run; is "a name that is no proper text does not stop it" "$RC $(her)" "0 1"
home; mkdir "$H/.copy-work-old" "$H/.copy-work-new"; touch -d '-3 hours' "$H/.copy-work-old"; run; is "a killed run's leftovers go, a fresh one stays, none is copied" "$RC $(ls -d "$H"/.copy-work-* | grep -c new)$(work) $(tar -tzf "$D/novie-$T.tar.gz" | grep -c copy-work)" "0 11 0"

old9() { : >"$D/novie-$(date -d '-9 days' +%F).tar.gz"; }
home; run; old9; run; is "her copies too are kept seven days" "$RC $(her)" "0 1"
home; run; old9; bin ssh 'exit 255'; run; is "she cannot be reached: failure, copies kept, the others still run" "$RC $(sent) $(her) $(grep -c 'OK app' "$D/copy.log")" "1 1 2 2"
home; run; old9; cp "$D/novie-$T.tar.gz" "$B/x"; bin ssh "head -c 3000 $B/x"; run; is "half a copy is refused" "$RC $(her)" "1 2"
home; run; old9; bin ssh "cat $B/x; exit 1"; run; is "a whole copy with a failure at the end, too" "$RC $(her)" "1 2"
home; run; old9; mkdir "$B/elsewhere"; bin ssh "tar -czf - -C $H/memories ."; run; is "an archive without a record, too" "$RC $(her)" "1 2"
rec() { home; mkdir -p "$B/elsewhere/a"; echo 123456789 >"$B/elsewhere/a/f"; printf "$1" >"$B/elsewhere/.copy-record"; bin ssh "tar -czf - -C $B/elsewhere ./a .copy-record"; run; is "$2" "$RC $(her)" "$3"; }
rec '1 10 0\n' "a true record is taken" "0 1"; rec '2 10 0\n' "a file too few is refused" "1 0"; rec '1 11 0\n' "a byte too few is refused" "1 0"; rec '1 10 1\n' "a database that is not listed is refused" "1 0"
rec '1 10 0\nrubbish\n' "a line too many is refused" "1 0"; rec '' "an empty record is refused" "1 0"; rec '0 0 0\n' "an empty home is refused" "1 0"; rec "1 10 0 \$(touch $B/ran) \`touch $B/ran\`\\n" "a record with more in it is refused" "1 0"; rec '1 10 1\nrubbish\n' "a database line that says nothing is refused" "1 0"; is "and nothing in it is ever run" "$([ -e "$B/ran" ] && echo ran || echo no)" no
home; mkdir -p "$B/elsewhere/a"; echo 123456789 >"$B/elsewhere/a/f"; echo '1 10 0' >"$B/elsewhere/.copy-record"; bin ssh "tar -czf - -C $B/elsewhere .copy-record ./a"; run; is "a record that isn't the last thing is refused" "$RC $(her)" "1 0"
home; echo NOVIE_MAX_MB=1 >>"$B/conf"; head -c 1500000 /dev/urandom >"$H/huge"; run; is "too much is refused, with the reason" "$RC $(her) $(printf '%s' "$OUT" | grep -c 'more than 1 MB')" "1 0 1"
home; bin df 'echo h; echo "x 1 1 5000 1% /"'; run; is "no room: she is not even asked" "$RC $([ -e "$B/asked" ] && echo asked || echo no)" "1 no"
home; run; rm "$H/state.db" "$H/second"; for i in 1 2; do head -c 60000 /dev/urandom >"$H/f$i"; done; run; is "all databases gone while the rest grew: refused" "$RC $(sent) $(printf '%s' "$OUT" | grep -c 'half as big')" "1 1 1"
home; run; rm "$H/second"; big "$H/second" 3; head -c 90000 /dev/urandom >"$H/f"; run; is "one database made anew: refused" "$RC $(printf '%s' "$OUT" | grep -c 'half as big')" "1 1"
home; for i in $(seq 9); do echo x >"$H/n$i"; done; run; rm "$H"/n* "$H"/memories/*/*; run; is "most files gone: refused" "$RC $(printf '%s' "$OUT" | grep -c 'last time')" "1 1"
home; dd if=/dev/urandom of="$H/state.db" bs=1 seek=4096 count=3000 conv=notrunc 2>/dev/null; run; is "a broken database: refused, nothing left in her home" "$RC $(her) $(work)" "1 0 0"; is "and no name gets out" "$(leak)" 0
home; sqlite3 -cmd '.dbconfig defensive off' "$H/state.db" "create table n(x); insert into n values(null); pragma writable_schema=1; update sqlite_schema set sql='create table n(x not null)' where name='n'"; run; is "a database that can be copied but fails its check: refused" "$RC $(her) $(work)" "1 0 0"
home; mkdir "$H/drive"; bin ssh "exec unshare -Urm sh -c 'mount -t tmpfs none \"$H/drive\" && echo other >\"$H/drive/f\" && exec python3 \"$K\" --home \"$H\" --skip mac'"; run; is "another drive inside her home stays out" "$RC $(her) $(tar -tzf "$D/novie-$T.tar.gz" | grep -c drive)" "0 1 0"
home; chmod 000 "$H/memories/QA private folder/3.md"; run; is "a file she cannot read: refused" "$RC $(her)" "1 0"; is "without its name" "$(leak)$(python3 "$K" --home "$H" --skip mac 2>&1 >/dev/null | grep -cE 'QA|md')" 00
home; chmod 000 "$H/memories/QA private folder"; run; is "a folder she cannot read: refused" "$RC $(her)" "1 0"; is "without its name, too" "$(leak)" 0
# 600 MB of nothing that keeps growing, and only 300 MB of memory for the packer
home; truncate -s 600M "$H/huge"; sed -i '2i ulimit -v 300000' "$B/bin/ssh"; while :; do echo more >>"$H/huge"; sleep 0.01; done & p=$!; run; kill $p; wait $p 2>/dev/null
got=$(tar -tvzf "$D/novie-$T.tar.gz" ./huge | awk '{print $3}'); is "a huge file that grows comes along without lying in memory" "$RC $(her) $([ "${got:-0}" -ge 629145600 ] && [ "$got" -lt "$(stat -c %s "$H/huge")" ] && echo whole)" "0 1 whole"
for bad in '-oProxyCommand=x|/k' 'her@-x|/k' 'her@engine|key' 'engine|/k' '|/k' 'her@engine|'; do home; sed -i '/^NOVIE/d' "$B/conf"; printf '%s\n' "NOVIE_HOST=${bad%|*}" "NOVIE_KEY=${bad#*|}" >>"$B/conf"; run; is "a wrong setting ($bad) stops it" "$RC $([ -e "$B/asked" ] && echo asked || echo no)" "1 no"; done
home; bin notified 'sleep 40; echo x >>'"$B"'/sent'; sed -i "s#^NOTIFY=.*#NOTIFY=$B/bin/notified#" "$B/conf"; bin ssh 'exit 255'; [ -n "${QUIET:-}" ] && [ -z "${SLOW:-}" ] || { run; is "an alarm that takes 40 seconds still arrives" "$(sent)" 1; }

echo "RESULT diary nightly copy: passed $PASS, failed $FAIL"
if [ -n "${MUTANTS:-}" ]; then
  n=0; mkdir "$B/m"
  # One broken copy of the script each, eight at a time; the tests above must fail on every one of them
  m() {
    n=$((n + 1)); local one=$B/m/$n
    local from=${F:-$S} sc=$one.sh pa=$K; [ "$from" = "$S" ] || { sc=$S pa=$one.sh; } # F names the packer when that one is to be broken
    python3 - "$from" "$one.sh" "$1" "$2" <<'P' || { echo "NOT FOUND: ${1%%$'\n'*}" >"$one.out"; return; }
import sys
s=open(sys.argv[1]).read(); a,b=sys.argv[3:]
if s.count(a)<1: sys.exit(1)
open(sys.argv[2],'w').write(s.replace(a,b))
P
    while [ "$(jobs -rp | wc -l)" -ge 8 ]; do wait -n; done
    { if MUTANTS='' QUIET=1 SCRIPT=$sc PACKER=$pa timeout 300 bash "$0" >/dev/null 2>&1 </dev/null; then echo "SURVIVED: ${1%%$'\n'*}"; else echo "caught: ${1%%$'\n'*}"; fi >"$one.out"; } &
  }
  # Not in the list, because nothing would change: !($0 in now) (a missing database counts as size 0) and [ "$b" -gt 0 ] (only files with something in them are counted)
  m 'exec 2>/dev/null' 'true'; m 'umask 077' 'umask 022'; m '[ $(($2 * 2)) -ge "$had_n" ] ||' 'true ||'; m '[ $(($3 * 2)) -ge "$had_b" ] ||' 'true ||'
  m '&& tar -dzf "$new" -C "$src" >/dev/null ||' '||'; m "[ \"\$(tar -tzf \"\$new\" | grep -vc '/\$')\" = \"\$(entries \"\$src\")\" ] ||" 'true ||'; m '[[ $day > $cut ]] && continue' 'true'; m '&& ! -L $f ]]' ']]'
  m 'if "$part"; then prune "$part"; else' 'prune "$part"; if "$part"; then :; else'; m '[ "${#found[@]}" = 1 ] &&' ''; m "= ok ] || return 1" '= ok ] || true'; m '*.lock | *-wal' '*-wal'
  m 'mountpoint -q -- "$DEST_MOUNT" ||' 'true ||'; m 'flock -n 9 ||' 'true ||'; m '*) wrong=true ;;' '*) ;;'; m 'rm -rf -- "$DEST"/.work-* "$DEST"/.new-*' 'true'; m "trap 'rm -rf -- \"\$work\"; " "trap '"
  m '-le $((MAX_AGE_H * 3600))' '-ge 0'; m '[ "$age" -ge -3600 ] &&' ''; m '|| now[$0] * 2 < size' ''; m '! -size 0 ' ''; m "{ why='the record of the last good copy is damaged'; return 1; }
  # Except" 'return 0; }
  # Except'; m '[ "$1" = notes ] || [ "$(tail' 'true || [ "$(tail'; m '&& sync -- "$DEST/.new-good" &&' '&&'; m '"$DEST/last-good-$part" && [ -s "$DEST/last-good-$part" ] && sync -- "$DEST" || return 1' '"$DEST/last-good-$part"'; m 'while [[ ${!k} == ?*/ ]]' 'while false'
  m '&& [ -s "$work/databases" ] ||' '||'; m '|| [ ! -e "$f" ] || return 1' '|| return 1'
  m '[ -d "$APP_DIR" ] && [ ! -L "$APP_DIR" ] ||' '[ -d "$APP_DIR" ] ||'; m '[ ! -L "$DEST" ] && mkdir' 'mkdir'; m '&& chmod 700 -- "$DEST" ||' '||'; m '&& [ "$free" -gt $((kb * 2 + 1048576)) ]' ''; m 'mv -fT -- "$new"' 'mv -f -- "$new"'
  m "sqlite3 -batch -readonly -cmd '.timeout 30000' \"\$f\"" "sqlite3 -batch -cmd '.timeout 30000' \"\$f\""; m "timeout 300 sqlite3 -batch -readonly -cmd '.timeout 30000' \"\$f\" \".backup '\$out'\"" 'cp -- "$f" "$out"'
  m '&& rm -f -- "$out-wal" "$out-shm"' ''; m '! -type d ! -type f -printf' '-name nothing -printf'; m 'NOTIFY=${DIARY_COPY_NOTIFY:-' "NOTIFY='' x=\${DIARY_COPY_NOTIFY:-"; m '&& chmod --reference="$f" -- "$out"' ''
  m "FILENAME == ARGV[1]" 'NR == FNR'; m "[ \"\${PIPESTATUS[*]}\" = '0 0' ] ||" 'true ||'; m '| head -c $((max + 1))' ''; m '= .copy-record ] || return 1' '= .copy-record ] || true'; m '"$n $((b + $(stat -c %s -- "$work/record")))" ] || return 1' '"" ] || true'
  m '[ "$(wc -l <"$work/databases")" = "$d" ] ||' 'true ||'; m "\"\$work/databases\")\" = \"\$d\" ] &&" '"$work/databases")" != x ] &&'; m 'plausible novie "$n" "$b" &&' ''; m '-gt $((max / 1024 + 1048576)) ]' '-gt 0 ]'; m "parts+=(novie)" 'true'; m '$NOVIE_KEY == /* &&' ''; m '-o StrictHostKeyChecking=yes ' ''
  m '[[ $NOVIE_HOST =~ ^[A-Za-z0-9_][A-Za-z0-9_.-]*@[A-Za-z0-9]' '[[ $NOVIE_HOST =~ ^.*'
  F=$K
  m 'info.st_dev != drive' 'False'; m 'path in skip or ' ''; m 'any(fnmatch.fnmatchcase(e.name, n) for n in names) or ' ''; m 'any(fnmatch.fnmatchcase(e.name, n) for n in names)' 'e.name in names'; m 'before.st_size > BIG' 'False'
  m $'except FileNotFoundError:\n            continue  # gone' $'except OSError:\n            continue  # gone'; m $'except FileNotFoundError:\n                continue\n            data.seek' $'except OSError:\n                continue\n            data.seek'; m 'e.name.startswith(WORK)' 'False'; m '> 7200' '> 0'; m 'shutil.rmtree(old, ignore_errors=True)' 'pass'; m 'raise Broken' 'pass'; m 'source.backup(target)' 'target.executescript("create table t(x)")'
  m '                    continue  # SQLite' '                    pass  # SQLite'; m '(tarfile.REGTYPE, "") if entry.islnk() else ' ''; m '== b"SQLite format 3\0"' '== b""'; m 'hexdigest()[:16]' 'hexdigest()[:16] + rel'; m '{type(e).__name__}' '{e}'; m '{len(databases)}' '0'
  wait; cat "$B"/m/*.out; alive=$(cat "$B"/m/*.out | grep -vc '^caught')
  echo "RESULT mutants: $n, not caught: $alive"; [ "$alive" = 0 ] || FAIL=1
fi
[ "$FAIL" = 0 ] && [ "$PASS" -gt 0 ]
