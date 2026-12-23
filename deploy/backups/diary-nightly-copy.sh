#!/bin/bash
# diary-nightly-copy.sh: a copy of the owner's Diary every night, on the backup drive, for a week. Runs on the server as root.
#
#   diary-nightly-copy.sh            copy, verify, then delete copies older than KEEP_DAYS
#   diary-nightly-copy.sh --check    alert when the last good copy is too old (a second cron line, so a job that never runs is noticed)
#
# Up to three parts, each on its own, so one that fails never stops another:
#   notes   the Markdown folder, as one packed file
#   app     the Diary service's own files for this account: search index and entries still waiting to be saved
#   novie   Novie's home on the engine host, her memory above all. Only when NOVIE_HOST is set. She can write down Diary text, so
#           the same rules hold. The server fetches it: the engine host gets no way to reach or delete a copy
#
# NOBODY READS ANYTHING. Only counts, sizes and fixed words are printed, logged or sent. Tools name files in their errors, so error
# output is closed for the whole script. One packed file per night, never a tree of small files: millions of those once filled a drive.
#
# Settings, read as KEY=VALUE and never run (diary-nightly-copy.conf next to this file, or $DIARY_COPY_CONF):
#   NOTES_GLOB   the notes folder; may hold a *, but must match exactly one folder
#   APP_DIR      the account's folder in the Diary service's state
#   DEST         where the copies go; made with mode 0700. The databases are put together in there too, not in memory
#   DEST_MOUNT   the drive DEST lies on. It must be mounted, or the copy would land in memory and vanish at the next boot
#   NOVIE_HOST   user@host for ssh. The key there may start novie-memory-pack.py and nothing else
#   NOVIE_KEY    the private key's file      NOVIE_MAX_MB  default 4096, more than this is refused
#   KEEP_DAYS    default 7      MAX_AGE_H  default 36, for --check      NOTIFY  a notify script, default Unraid's own
set -uo pipefail
exec 2>/dev/null
umask 077
export LC_ALL=C PATH=$PATH:/usr/local/sbin:/usr/sbin:/sbin
CONF=${DIARY_COPY_CONF:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/diary-nightly-copy.conf}
NOTES_GLOB='' APP_DIR='' NOVIE_HOST='' NOVIE_KEY='' NOVIE_MAX_MB=4096 DEST='' DEST_MOUNT='' KEEP_DAYS=7 MAX_AGE_H=36
NOTIFY=${DIARY_COPY_NOTIFY:-/usr/local/emhttp/webGui/scripts/notify} # known before the settings are read, so a missing file is heard too

ready=false # DEST has been checked and may be written to
say() { printf '%s %s\n' "$(date '+%F %T')" "$1"; ! $ready || printf '%s %s\n' "$(date '+%F %T')" "$1" >>"$DEST/copy.log"; return 0; }
alarm() {
  say "FAILED $1"
  timeout 90 "$NOTIFY" -e 'Diary copy' -s 'The nightly Diary copy failed' -d "$1. Older copies are kept." -i alert >/dev/null
  return 0
}
stop() { alarm "$1"; exit 1; }

[ -r "$CONF" ] || stop 'settings missing'
wrong=false
while IFS='=' read -r k v || [ -n "$k" ]; do
  case $k in NOTES_GLOB | APP_DIR | NOVIE_HOST | NOVIE_KEY | NOVIE_MAX_MB | DEST | DEST_MOUNT | KEEP_DAYS | MAX_AGE_H | NOTIFY) printf -v "$k" '%s' "$v" ;; '' | '#'*) ;; *) wrong=true ;; esac
done <"$CONF"
! $wrong || stop 'unknown setting' # after the last line, so NOTIFY is known
# A slash at the end would hide that a folder is really a link
for k in NOTES_GLOB APP_DIR DEST DEST_MOUNT; do while [[ ${!k} == ?*/ ]]; do printf -v "$k" '%s' "${!k%/}"; done; done
[[ $KEEP_DAYS =~ ^[1-9][0-9]?$ && $MAX_AGE_H =~ ^[1-9][0-9]{0,2}$ ]] || stop 'KEEP_DAYS or MAX_AGE_H is not a number'
parts=(notes app)
if [ -n "$NOVIE_HOST$NOVIE_KEY" ]; then
  parts+=(novie)
  [[ $NOVIE_HOST =~ ^[A-Za-z0-9_][A-Za-z0-9_.-]*@[A-Za-z0-9][A-Za-z0-9_.:-]*$ && $NOVIE_KEY == /* && $NOVIE_MAX_MB =~ ^[1-9][0-9]{0,4}$ ]] || stop 'a NOVIE setting is missing or wrong'
fi
[[ $DEST == /*/* && $DEST != *..* && $DEST_MOUNT == /?* && $DEST == "$DEST_MOUNT"/* ]] || stop 'DEST must be a folder below DEST_MOUNT'
mountpoint -q -- "$DEST_MOUNT" || stop 'the backup drive is not mounted'
[ ! -L "$DEST" ] && mkdir -p -- "$DEST" && [ -O "$DEST" ] && chmod 700 -- "$DEST" || stop 'the backup folder cannot be used'
ready=true

if [ "${1:-}" = --check ]; then
  now=$(date +%s)
  for part in "${parts[@]}"; do
    age=$((now - $(stat -c %Y -- "$DEST/last-good-$part" || echo 0)))
    # A date in the future says nothing about the last copy, so it counts as too old
    [ "$age" -ge -3600 ] && [ "$age" -le $((MAX_AGE_H * 3600)) ] || { alarm "no good copy ($part) in the last $MAX_AGE_H hours"; bad=1; }
  done
  exit "${bad:-0}"
fi
[ $# = 0 ] || stop 'unknown option'

exec 9>>"$DEST/.lock"; flock -n 9 || { echo 'another copy is running'; exit 0; }
# Only one copy runs at a time, so whatever lies here is from one that was killed
rm -rf -- "$DEST"/.work-* "$DEST"/.new-*
work=$(mktemp -d "$DEST/.work-XXXXXX") || stop 'no room to work'
trap 'rm -rf -- "$work"; rm -f -- "$DEST"/.new-*' EXIT
trap 'exit 1' HUP INT TERM
today=$(date +%F)

entries() { find "$1" ! -type d -printf x | wc -c; }
bytes() { find "$@" -type f -printf '%s\n' | awk '{s += $1} END {printf "%.0f", s}'; }
room_for() { # FOLDER: twice its size and 1 GB to spare
  local kb free
  kb=$(du -sk -- "$1" | cut -f1); free=$(df -Pk -- "$DEST" | awk 'NR==2 {print $4}')
  [[ $kb =~ ^[0-9]+$ && $free =~ ^[0-9]+$ ]] && [ "$free" -gt $((kb * 2 + 1048576)) ]
}

# plausible PART COUNT BYTES: much less than last time is more likely an accident than tidying up. A person has to look.
plausible() {
  local had_n had_b had_d
  [ -e "$DEST/last-good-$1" ] || return 0 # the first copy
  read -r had_n had_b had_d <"$DEST/last-good-$1"
  [[ ${had_n:-} =~ ^[0-9]+$ && ${had_b:-} =~ ^[0-9]+$ ]] || { why='the record of the last good copy is damaged'; return 1; }
  # Except for the notes it also lists each database with its size. In the app part every counted file is one
  [ "$1" = notes ] || [ "$(tail -n +2 "$DEST/last-good-$1" | grep -cE '^[0-9]+ \./.')" = "${had_d:-$had_n}" ] || { why='the record of the last good copy is damaged'; return 1; }
  [ $(($2 * 2)) -ge "$had_n" ] || { why="only $2 files, last time $had_n"; return 1; }
  [ $(($3 * 2)) -ge "$had_b" ] || { why="only $(($3 / 1024)) KB, last time $((had_b / 1024)) KB"; return 1; }
  [ "$1" != notes ] || return 0
  # Every database of the last good copy must still be there. Other files come and go.
  why='a database is missing or less than half as big'
  awk '
    {size = $1; sub(/^[0-9]+ /, "")}
    FILENAME == ARGV[1] {now[$0] = size; next} # not NR == FNR: with no database left at all the first file is empty
    FNR > 1 && (!($0 in now) || now[$0] * 2 < size) {bad = 1}
    END {exit bad}' "$work/databases" "$DEST/last-good-$1"
}

# keep PART RECORD-LINE: the finished archive gets today's name, then the record is written
keep() {
  local part=$1 new="$DEST/.new-$1" goal="$DEST/$1-$today.tar.gz"
  why='the copy could not be saved'
  sync -- "$new" && mv -fT -- "$new" "$goal" && [ -f "$goal" ] && sync -- "$DEST" || return 1
  # Without this record the next night could not tell a loss from a first copy, so it has to be on the drive before this counts as good
  { printf '%s\n' "$2" && { [ "$part" = notes ] || cat -- "$work/databases"; }; } >"$DEST/.new-good" && sync -- "$DEST/.new-good" &&
    mv -fT -- "$DEST/.new-good" "$DEST/last-good-$part" && [ -s "$DEST/last-good-$part" ] && sync -- "$DEST" || return 1
  say "OK $part: ${2%% *} files, $(($(stat -c %s -- "$goal") / 1024)) KB"
}

# pack PART FOLDER COUNT BYTES: one verified archive, or a reason in $why. The old copy of today is replaced only by a good one.
pack() {
  local part=$1 src=$2 new="$DEST/.new-$1" try
  room_for "$src" || { why='not enough room on the backup drive'; return 1; }
  why='a file kept changing, or the archive did not match'
  for try in 1 2 3; do
    [ "$try" = 1 ] || sleep "${RETRY_S:-20}"
    rm -f -- "$new"
    # Compared with the folder afterwards, byte by byte; the count catches a file that appeared in between
    tar -czf "$new" -C "$src" . >/dev/null && tar -dzf "$new" -C "$src" >/dev/null || continue
    [ "$(tar -tzf "$new" | grep -vc '/$')" = "$(entries "$src")" ] || continue
    keep "$part" "$3 $4"
    return
  done
  return 1
}

# Only names this script makes, only in DEST, and only after a good copy of the same part.
prune() {
  local part=$1 f day cut gone=0
  cut=$(date -d "$today -$KEEP_DAYS days" +%F) || return
  for f in "$DEST/$part"-*.tar.gz; do
    day=${f##*/"$part"-}; day=${day%.tar.gz}
    [[ $day =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ && -f $f && ! -L $f ]] || continue
    [[ $day > $cut ]] && continue
    rm -f -- "$f" && gone=$((gone + 1))
  done
  [ "$gone" = 0 ] || say "removed $gone old $part copies"
}

notes() {
  local -a found
  local n b
  mapfile -t found < <(compgen -G "$NOTES_GLOB")
  [ "${#found[@]}" = 1 ] && [ -d "${found[0]}" ] && [ ! -L "${found[0]}" ] || { why="expected one notes folder, found ${#found[@]}"; return 1; }
  n=$(find "${found[0]}" ! -type d ! -size 0 -printf x | wc -c) # empty notes hold nothing, so they do not count
  b=$(bytes "${found[0]}")
  [ "$n" -gt 0 ] && [ "$b" -gt 0 ] || { why='the notes are empty or cannot be read'; return 1; }
  plausible notes "$n" "$b" && pack notes "${found[0]}" "$n" "$b"
}

# The databases are in use, so SQLite makes the copy itself: a plain copy of a live file can be torn.
app() {
  local f rel out n b
  [ -d "$APP_DIR" ] && [ ! -L "$APP_DIR" ] || { why='the app folder is missing'; return 1; }
  [ -z "$(find "$APP_DIR" ! -type d ! -type f -printf x)" ] || { why='the app folder holds a link or a special file'; return 1; }
  room_for "$APP_DIR" || { why='not enough room on the backup drive'; return 1; }
  why='there is no database' # other files come and go: entries wait in them only until they are saved
  (cd -- "$APP_DIR" && find . -type f -name '*.db' -printf '%s %p\n' | sort -k2) >"$work/databases" && [ -s "$work/databases" ] || return 1
  n=$(wc -l <"$work/databases"); b=$(bytes "$APP_DIR" -name '*.db')
  plausible app "$n" "$b" || return 1
  why='a database could not be copied, or its check failed'
  mkdir -- "$work/app" || return 1
  while IFS= read -r -d '' rel; do
    f=$APP_DIR/$rel; out=$work/app/$rel
    case $rel in
      *.lock | *-wal | *-shm | *-journal) continue ;; # belong to the running program; SQLite merges what is in them
      *[\'\"\\]*) return 1 ;;
    esac
    mkdir -p -- "$(dirname -- "$out")" || return 1
    case $rel in
      *.db)
        timeout 300 sqlite3 -batch -readonly -cmd '.timeout 30000' "$f" ".backup '$out'" >/dev/null &&
          [ "$(timeout 300 sqlite3 -batch -readonly "$out" 'PRAGMA integrity_check')" = ok ] || return 1
        # The check may leave empty helper files beside the copy. One with something in it would mean the copy is not whole.
        [ ! -s "$out-wal" ] && rm -f -- "$out-wal" "$out-shm" && chown --reference="$f" -- "$out" && chmod --reference="$f" -- "$out" || return 1 ;;
      *) cp -p -- "$f" "$out" || [ ! -e "$f" ] || return 1 ;; # saved and gone since the list was made: fine
    esac
  done < <(cd -- "$APP_DIR" && find . -type f -print0)
  pack app "$work/app" "$n" "$b"
}

# Packed over there by her own user, checked here without unpacking: whole to its end, and as much in it as its own record says.
novie() {
  local new="$DEST/.new-novie" n b d max=$((NOVIE_MAX_MB * 1048576)) free
  free=$(df -Pk -- "$DEST" | awk 'NR==2 {print $4}')
  [[ $free =~ ^[0-9]+$ ]] && [ "$free" -gt $((max / 1024 + 1048576)) ] || { why='not enough room on the backup drive'; return 1; }
  why='the engine host did not answer, or the copy did not arrive whole'
  timeout 3600 ssh -T -i "$NOVIE_KEY" -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=20 -o ServerAliveInterval=30 \
    -- "$NOVIE_HOST" pack </dev/null | head -c $((max + 1)) >"$new"
  [ "${PIPESTATUS[*]}" = '0 0' ] || { [ "$(stat -c %s -- "$new")" -le "$max" ] || why="more than $NOVIE_MAX_MB MB"; return 1; }
  tar -tvzf "$new" >"$work/list" && [ "$(tail -n 1 "$work/list" | awk '{print $NF}')" = .copy-record ] || return 1
  tar -xOzf "$new" .copy-record >"$work/record" && read -r n b d <"$work/record" || return 1
  tail -n +2 "$work/record" >"$work/databases" || return 1
  [[ $n =~ ^[1-9][0-9]*$ && $b =~ ^[1-9][0-9]*$ && $d =~ ^[0-9]+$ ]] && [ "$(grep -cE '^[0-9]+ \./[0-9a-f]{16}$' "$work/databases")" = "$d" ] &&
    [ "$(wc -l <"$work/databases")" = "$d" ] || { why='its record is damaged'; return 1; }
  # What lies in the archive, without folders and without the record itself
  [ "$(awk '!/^d/ {c++; s += $3} END {printf "%d %.0f", c - 1, s}' "$work/list")" = "$n $((b + $(stat -c %s -- "$work/record")))" ] || return 1
  plausible novie "$n" "$b" && keep novie "$n $b $d"
}

rc=0
for part in "${parts[@]}"; do
  why=''
  if "$part"; then prune "$part"; else alarm "$part: $why"; rc=1; fi
done
tail -n 400 "$DEST/copy.log" >"$DEST/.new-log" && mv -fT -- "$DEST/.new-log" "$DEST/copy.log"
exit "$rc"
