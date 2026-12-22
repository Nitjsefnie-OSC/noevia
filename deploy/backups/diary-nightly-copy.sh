#!/bin/bash
# diary-nightly-copy.sh: a copy of the owner's Diary every night, on the backup drive, for a week. Runs on the server as root.
#
#   diary-nightly-copy.sh            copy, verify, then delete copies older than KEEP_DAYS
#   diary-nightly-copy.sh --check    alert when the last good copy is too old (a second cron line, so a job that never runs is noticed)
#
# Two parts, each on its own, so one that fails never stops the other:
#   notes   the Markdown folder, as one packed file
#   app     the Diary service's own files for this account: search index and entries still waiting to be saved
#
# NOBODY READS ANYTHING. Only counts, sizes and fixed words are printed, logged or sent. tar and sqlite3 name files in their
# errors, so their output is thrown away. One packed file per night, never a tree of small files: millions of those once filled a drive.
#
# Settings, read as KEY=VALUE and never run (diary-nightly-copy.conf next to this file, or $DIARY_COPY_CONF):
#   NOTES_GLOB   the notes folder; may hold a *, but must match exactly one folder
#   APP_DIR      the account's folder in the Diary service's state
#   DEST         where the copies go; made with mode 0700
#   DEST_MOUNT   the drive DEST lies on. It must be mounted, or the copy would land in memory and vanish at the next boot
#   KEEP_DAYS    default 7      MAX_AGE_H  default 36, for --check      NOTIFY  a notify script (Unraid's), optional
set -uo pipefail
umask 077
export LC_ALL=C PATH=$PATH:/usr/local/sbin:/usr/sbin:/sbin
CONF=${DIARY_COPY_CONF:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/diary-nightly-copy.conf}
NOTES_GLOB='' APP_DIR='' DEST='' DEST_MOUNT='' KEEP_DAYS=7 MAX_AGE_H=36 NOTIFY=''

say() { printf '%s %s\n' "$(date '+%F %T')" "$1"; [ -d "$DEST" ] && printf '%s %s\n' "$(date '+%F %T')" "$1" >>"$DEST/copy.log"; return 0; }
alarm() {
  say "FAILED $1"
  [ -z "$NOTIFY" ] || timeout 30 "$NOTIFY" -e 'Diary copy' -s 'The nightly Diary copy failed' -d "$1. Older copies are kept." -i alert >/dev/null 2>&1
  return 0
}
stop() { alarm "$1"; exit 1; }

[ -r "$CONF" ] || stop 'settings missing'
while IFS='=' read -r k v || [ -n "$k" ]; do
  case $k in NOTES_GLOB | APP_DIR | DEST | DEST_MOUNT | KEEP_DAYS | MAX_AGE_H | NOTIFY) printf -v "$k" '%s' "$v" ;; '' | '#'*) ;; *) stop 'unknown setting' ;; esac
done <"$CONF"
[[ $KEEP_DAYS =~ ^[1-9][0-9]?$ && $MAX_AGE_H =~ ^[1-9][0-9]{0,2}$ ]] || stop 'KEEP_DAYS or MAX_AGE_H is not a number'
[[ $DEST == /*/* && $DEST != *..* && $DEST_MOUNT == /?* && $DEST == "$DEST_MOUNT"/* ]] || stop 'DEST must be a folder below DEST_MOUNT'
mountpoint -q -- "$DEST_MOUNT" || { D=$DEST; DEST=''; stop "the backup drive is not mounted"; }
[ ! -L "$DEST" ] && mkdir -p -- "$DEST" && [ -O "$DEST" ] && chmod 700 -- "$DEST" || { DEST=''; stop 'the backup folder cannot be used'; }

if [ "${1:-}" = --check ]; then
  for part in notes app; do
    t=$(stat -c %Y -- "$DEST/last-good-$part" 2>/dev/null || echo 0)
    [ $(($(date +%s) - t)) -le $((MAX_AGE_H * 3600)) ] || { alarm "no good copy ($part) in the last $MAX_AGE_H hours"; bad=1; }
  done
  exit "${bad:-0}"
fi
[ $# = 0 ] || stop 'unknown option'

exec 9>>"$DEST/.lock"; flock -n 9 || { echo 'another copy is running'; exit 0; }
work=$(mktemp -d /dev/shm/diary-copy.XXXXXX) || stop 'no room to work in memory'
trap 'rm -rf -- "$work"; rm -f -- "$DEST"/.new-*' EXIT
trap 'exit 1' HUP INT TERM
today=$(date +%F)

files_in() { find "$1" -type f -printf x 2>/dev/null | wc -c; }

# pack PART FOLDER: one verified archive, or a reason in $why. The old copy of today is replaced only by a good one.
pack() {
  local part=$1 src=$2 new="$DEST/.new-$1" n had try kb free
  n=$(files_in "$src"); had=$(cat "$DEST/last-good-$part" 2>/dev/null); [[ $had =~ ^[0-9]+$ ]] || had=0
  [ "$n" -gt 0 ] || { why='the folder is empty or cannot be read'; return 1; }
  # Half of it gone overnight is more likely an accident than tidying up. Keep the old copies and let a person look.
  [ $((n * 2)) -ge "$had" ] || { why="only $n files, last time $had"; return 1; }
  kb=$(du -sk -- "$src" 2>/dev/null | cut -f1); free=$(df -Pk -- "$DEST" | awk 'NR==2 {print $4}')
  [ "${free:-0}" -gt $((${kb:-0} * 2 + 1048576)) ] || { why='not enough room on the backup drive'; return 1; }
  why='a file kept changing, or the archive did not match'
  for try in 1 2 3; do
    [ "$try" = 1 ] || sleep "${RETRY_S:-20}"
    rm -f -- "$new"
    # Compared with the folder afterwards, byte by byte; the count catches a file that appeared in between
    tar -czf "$new" -C "$src" . >/dev/null 2>&1 && tar -dzf "$new" -C "$src" >/dev/null 2>&1 || continue
    [ "$(tar -tzf "$new" 2>/dev/null | grep -vc '/$')" = "$(files_in "$src")" ] || continue
    sync -- "$new" && mv -f -- "$new" "$DEST/$part-$today.tar.gz" && sync -- "$DEST" || { why='the copy could not be saved'; return 1; }
    printf '%s\n' "$n" >"$DEST/last-good-$part"
    say "OK $part: $n files, $(($(stat -c %s -- "$DEST/$part-$today.tar.gz") / 1024)) KB"
    return 0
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
  mapfile -t found < <(compgen -G "$NOTES_GLOB")
  [ "${#found[@]}" = 1 ] && [ -d "${found[0]}" ] && [ ! -L "${found[0]}" ] || { why="expected one notes folder, found ${#found[@]}"; return 1; }
  pack notes "${found[0]}"
}

# The databases are in use, so SQLite makes the copy itself: a plain copy of a live file can be torn.
app() {
  local f rel out
  [ -d "$APP_DIR" ] && [ ! -L "$APP_DIR" ] || { why='the app folder is missing'; return 1; }
  mkdir "$work/app" || { why='no room to work in memory'; return 1; }
  why='a database could not be copied, or its check failed'
  while IFS= read -r -d '' rel; do
    f=$APP_DIR/$rel; out=$work/app/$rel
    case $rel in
      *.lock | *-wal | *-shm | *-journal) continue ;; # belong to the running program; SQLite already merged them
      *[\'\"\\]*) return 1 ;;
    esac
    mkdir -p -- "$(dirname -- "$out")" || return 1
    case $rel in
      *.db)
        timeout 300 sqlite3 -batch -readonly -cmd '.timeout 30000' "$f" ".backup '$out'" >/dev/null 2>&1 &&
          [ "$(timeout 300 sqlite3 -batch -readonly "$out" 'PRAGMA integrity_check' 2>/dev/null)" = ok ] || return 1 ;;
      *) cp -p -- "$f" "$out" 2>/dev/null || return 1 ;;
    esac
  done < <(cd -- "$APP_DIR" && find . -type f -print0 2>/dev/null)
  pack app "$work/app"
}

rc=0
for part in notes app; do
  why=''
  if "$part"; then prune "$part"; else alarm "$part: $why"; rc=1; fi
done
tail -n 400 "$DEST/copy.log" >"$DEST/.new-log" 2>/dev/null && mv -f -- "$DEST/.new-log" "$DEST/copy.log"
exit "$rc"
