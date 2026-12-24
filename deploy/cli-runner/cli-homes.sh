#!/usr/bin/env bash
# The CLI runner's encrypted homes volume on the host (contract §13; plan §D "Encrypted at rest").
# Run as root on the host (the production host), never in a container.
#
#   cli-homes.sh create   once: key (if none), a LUKS2 image, ext4 in it, the marker; leaves it open
#   cli-homes.sh open     unlock and mount (idempotent): the release start, and the array-start hook
#   cli-homes.sh close    unmount and lock (idempotent): the release stop; refuses while cli-runner runs
#   cli-homes.sh status   one line: image, key, open, mounted, marker
#   cli-homes.sh backup-check   refuses (exit 1) unless no backup can hold the plaintext homes or the key (SEC-1 K1/K3);
#                         `create`, `open`, release-hooks.sh `start`, the kit's check-cli-homes.sh `snapshot` and
#                         backup-prerun.sh (the Appdata Backup pre-run script) run it first
#
# Paths (environment, defaults for the production host's appdata root):
#   CLI_HOMES_IMG    /mnt/docker/appdata/cowork/cli-homes.img   the LUKS2 image (not backed up: see README "Backup")
#   CLI_HOMES_MNT    /mnt/docker/appdata/cowork/cli-homes       its mount point = compose.cli-runner.yaml's bind
#   CLI_HOMES_KEY    /mnt/docker/noevia-secrets/cli-homes.key  the key: on the persistent pool, outside appdata and off the
#                                                                flash (both are backed up), never in an image, a
#                                                                compose file or the kit
#   CLI_HOMES_BACKUP_CONFIG  /boot/config/plugins/appdata.backup/config.json   the Appdata Backup settings (read only)
#   CLI_HOMES_NO_APPDATA_BACKUP=1   say that no Appdata Backup plugin runs (backup-check then needs no config)
#   CLI_HOMES_NAME   noevia-cli-homes                           the device-mapper name
#   CLI_HOMES_SIZE   4G                                         create only
#
# What it never does: delete, overwrite, re-format or chown an existing image, key or home. `create` refuses
# when the image or the key already exists. No other command writes to the image except by mounting it.
set -euo pipefail
IMG=${CLI_HOMES_IMG:-/mnt/docker/appdata/cowork/cli-homes.img}
MNT=${CLI_HOMES_MNT:-/mnt/docker/appdata/cowork/cli-homes}
KEY=${CLI_HOMES_KEY:-/mnt/docker/noevia-secrets/cli-homes.key}
BACKUP_CONF=${CLI_HOMES_BACKUP_CONFIG:-/boot/config/plugins/appdata.backup/config.json}
NAME=${CLI_HOMES_NAME:-noevia-cli-homes}
SIZE=${CLI_HOMES_SIZE:-4G}
MARKER=.noevia-cli-homes
DEV=/dev/mapper/$NAME
# Test hooks only (deploy/release-kit/tests): replace the privileged tools.
CRYPTSETUP=${CLI_HOMES_CRYPTSETUP:-cryptsetup}
MOUNT=${CLI_HOMES_MOUNT:-mount}
UMOUNT=${CLI_HOMES_UMOUNT:-umount}
MKFS=${CLI_HOMES_MKFS:-mkfs.ext4}
MOUNTPOINT=${CLI_HOMES_MOUNTPOINT:-mountpoint}
DOCKER=${CLI_HOMES_DOCKER:-docker}
JQ=${CLI_HOMES_JQ:-jq}
# The executable Appdata Backup pre-run entry that array-hooks.sh installs at every boot (T2 #3949 R2-4).
PRERUN=${CLI_HOMES_PRERUN:-/usr/local/emhttp/plugins/noevia-cli/backup-prerun}
# The host's own backup guard. The plugin has room for one pre-run script, so when that guard sits there it must call
# $PRERUN itself, which its settings file (next to it) says as OPS_NEXT_PRERUN=<path>.
GUARD=${CLI_HOMES_BACKUP_GUARD:-/usr/local/sbin/ops-safety/backup-guard.sh}
# Test hooks only (deploy/release-kit/tests): the owner the key and its directory must have (root on the host).
export CLI_HOMES_ROOT_UID=${CLI_HOMES_ROOT_UID:-0} CLI_HOMES_ROOT_GID=${CLI_HOMES_ROOT_GID:-0}

die() { echo "cli-homes: $*" >&2; exit 1; }
is_open() { [ -e "$DEV" ] || "$CRYPTSETUP" status "$NAME" >/dev/null 2>&1; }
is_mounted() { "$MOUNTPOINT" -q "$MNT"; }
# `$1` is `$2` or inside it, by whole path components (never a string prefix: /bootstrap is not under /boot).
under() { case "${1%/}/" in "${2%/}"/*) return 0 ;; esac; return 1; }

# A path as the host resolves it (T2 F5): surrounding blanks trimmed, `..`, `.` and `//` folded and symlinks of existing
# components followed (`realpath -m`). Empty input fails.
canon() {
  local p
  p=$(printf '%s' "$1" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
  [ -n "$p" ] || return 1
  realpath -m -- "$p"
}

# The Unraid name of a canonical path, so aliases compare equal (T2 F5): the same file is
# /mnt/user/<share>/r, /mnt/user0/<share>/r, /mnt/cache/<share>/r, /mnt/diskN/<share>/r and /mnt/<pool>/<share>/r.
#   share:<share>/r   a path inside a share, under any of those roots
#   root:<name>       a root itself (/mnt/user, /mnt/cache, /mnt/disk1, a pool): it holds every share
#   all:              /mnt itself
#   abs:<path>        anything else (/boot/..., /var/...)
share_rel() {
  case "$1" in
    /mnt) echo "all:" ;;
    /mnt/*/*) local r=${1#/mnt/}; echo "share:${r#*/}" ;;
    /mnt/*) echo "root:${1#/mnt/}" ;;
    *) echo "abs:$1" ;;
  esac
}

# Whether a backed-up path `$1` (canonical) holds `$2` (canonical), across aliases.
covers() {
  local a b; a=$(share_rel "$1"); b=$(share_rel "$2")
  case "$a" in
    all:) case "$b" in share:*|root:*|all:) return 0 ;; esac; return 1 ;;
    root:*) case "$b" in share:*) return 0 ;; root:*) [ "$a" = "$b" ]; return ;; esac; return 1 ;;
  esac
  [ "${a%%:*}" = "${b%%:*}" ] || return 1
  under "${b#*:}" "${a#*:}"
}

# A path as Appdata Backup compares it: trailing `/` stripped (PHP rtrim($p, '/')), nothing else; no trimming of blanks,
# no folding of `.`, `..` or `//` (T2 #3949 R2-1: the plugin matches exclusions as text).
plugin_path() { local p=$1; while [ "${p%/}" != "$p" ]; do p=${p%/}; done; printf '%s' "$p"; }

# One of the plugin's list settings, one entry per line, split as the plugin splits it (/\r?\n|\r/: a lone CR separates
# entries too). Strings and arrays are both read.
plugin_list() {
  "$JQ" -r --arg k "$1" '.[$k] // "" | if type == "string" then . else join("\n") end' "$BACKUP_CONF" 2>/dev/null | tr '\r' '\n'
}

# Whether the exclusion list on stdin holds exactly the mount point, as the plugin will match it.
excludes_homes() {
  local want line
  want=$(plugin_path "$MNT")
  while IFS= read -r line; do
    [ -n "${line//[[:space:]]/}" ] || continue
    [ "$(plugin_path "$line")" = "$want" ] && return 0
  done
  return 1
}

# Owner uid, group uid and mode (octal) of a path; the test suite may set the owner it expects (CLI_HOMES_ROOT_UID).
ident_of() { stat -c '%u %g %a' -- "$1" 2>/dev/null; }

# Whether only root can change `$1`: it exists, is no symlink, belongs to root, and is not group- or world-writable.
root_only() {
  local u g m
  [ -e "$1" ] && [ ! -L "$1" ] || return 1
  read -r u g m < <(ident_of "$1") || return 1
  [ "$u" = "${CLI_HOMES_ROOT_UID:-0}" ] && ! (( 8#$m & 8#022 ))
}

# Whether the pre-run script `$1` named in the plugin's settings really runs the nightly check: it is $PRERUN, or it is
# the backup guard and that one is set to call $PRERUN. The guard is only believed when nobody but root can change it,
# its directory or its settings, and when the settings name the next script exactly once.
runs_prerun() {
  local dir conf
  [ "$1" = "$PRERUN" ] && return 0
  [ "$1" = "$GUARD" ] || return 1
  dir=$(dirname "$GUARD"); conf=$dir/ops-safety.conf
  root_only "$dir" && root_only "$GUARD" && root_only "$conf" || return 1
  [ -f "$GUARD" ] && [ -x "$GUARD" ] && [ -f "$conf" ] || return 1
  [ "$(grep '^OPS_NEXT_PRERUN=' "$conf")" = "OPS_NEXT_PRERUN=$PRERUN" ]
}

# SEC-1 K1/K3, T2 F5-F8: no backup may hold the plaintext homes, and none may hold the key (a backup set with the key
# next to the image would make the encryption worthless). The image itself is not backed up either: losing the disk
# means signing in again. Reads the Appdata Backup settings; prints paths from them, never anything else.
backup_check() {
  local root_uid=${CLI_HOMES_ROOT_UID:-0} cmnt cimg ckey kdir line c
  cmnt=$(canon "$MNT") && cimg=$(canon "$IMG") && ckey=$(canon "$KEY") || die "refused: an empty path"
  kdir=$(dirname "$ckey")
  # The key: never on the flash (flash backup copies all of /boot; Unraid Connect may copy it off the host), never in
  # the appdata share on any /mnt root (array disk, cache or pool).
  under "$ckey" /boot && die "refused: the key $KEY is on the flash (/boot), which a backup covers"
  case "$(share_rel "$ckey")" in share:appdata|share:appdata/*) die "refused: the key $KEY is in the appdata share, which a backup covers" ;; esac
  # T2 F6: the key's directory is a user share on this host, so New Permissions or a share export could open it up.
  # Root-only it must be, every time (a file that exists must be root:root 0400, its directory root 0700).
  if [ -e "$kdir" ]; then
    case "$(ident_of "$kdir")" in "$root_uid "*" 700") ;; *) die "refused: $kdir must be owned by root with mode 0700 (it is $(ident_of "$kdir"))" ;; esac
  fi
  if [ -e "$ckey" ]; then
    [ "$(ident_of "$ckey")" = "$root_uid ${CLI_HOMES_ROOT_GID:-0} 400" ] || die "refused: the key must be root:root 0400 (it is $(ident_of "$ckey"))"
  fi
  if [ ! -e "$BACKUP_CONF" ]; then
    [ "${CLI_HOMES_NO_APPDATA_BACKUP:-}" = 1 ] \
      || die "refused: no Appdata Backup settings at $BACKUP_CONF (set CLI_HOMES_NO_APPDATA_BACKUP=1 only when no backup plugin runs)"
    echo "cli-homes: backup_check=ok (no Appdata Backup)"; return 0
  fi
  command -v "$JQ" >/dev/null 2>&1 || die "refused: jq is needed to read $BACKUP_CONF"
  "$JQ" -e 'type == "object"' "$BACKUP_CONF" >/dev/null 2>&1 || die "refused: cannot read $BACKUP_CONF"
  local excl incl own name src
  # T2 F8, #3949 R2-1: the plugin skips a container mapping only when its host path is, as text, one of the exclusions
  # (trailing `/` stripped). A parent, an alias, a padded or dotted spelling is not excluded, so only the exact mount
  # point counts. The `extra` schedule has its own exclusions when extraGlobalExclusionsOwn is yes (R2-3).
  excl=$(plugin_list globalExclusions)
  excludes_homes <<<"$excl" || die "refused: add exactly $MNT to Appdata Backup's global exclusions first (the plugin backs up container mappings as written, and this one is the plaintext homes)"
  own=$("$JQ" -r '.extraGlobalExclusionsOwn // ""' "$BACKUP_CONF")
  if [ "$own" = yes ]; then
    plugin_list extraGlobalExclusions | excludes_homes \
      || die "refused: the extra schedule keeps its own exclusions: add exactly $MNT to them too"
  fi
  # The mount point must be the path the running runner's bind really uses, as text (the plugin compares that path).
  name=$("$DOCKER" ps --format '{{.Names}}' 2>/dev/null | grep -m1 'cli-runner' || true)
  if [ -n "$name" ]; then
    src=$("$DOCKER" inspect -f '{{range .Mounts}}{{if eq .Destination "/homes"}}{{.Source}}{{end}}{{end}}' "$name" 2>/dev/null || true)
    [ "$(plugin_path "$src")" = "$(plugin_path "$MNT")" ] \
      || die "refused: the running cli-runner binds /homes from [$src], not $MNT: the exclusion would not match it"
  fi
  # Extra backed-up paths (both schedules) compare canonically: conservative, any spelling that reaches them counts.
  incl=$(plugin_list includeFiles; echo; plugin_list extraIncludeFiles)
  while IFS= read -r line; do
    c=$(canon "$line") || continue
    for p in "$cmnt" "$cimg" "$ckey"; do
      covers "$c" "$p" && die "refused: $p is inside the backed-up extra path $line"
    done
    covers "$cmnt" "$c" && die "refused: the backed-up extra path $line is inside the homes"
    covers "$kdir" "$c" && die "refused: the backed-up extra path $line is inside the key's directory"
  done <<<"$incl"
  # T2 #3949 R2-4: the nightly guard runs only if the plugin names the installed, executable entry. Not asked when the
  # entry itself is running the check (it is plainly configured then).
  if [ "${CLI_HOMES_FROM_PRERUN:-}" != 1 ]; then
    runs_prerun "$("$JQ" -r '.preRunScript // ""' "$BACKUP_CONF")" \
      || die "refused: Appdata Backup's pre-run script must be $PRERUN (the nightly check of these settings), or $GUARD set to call it"
    # T2 prod-prep R1: the plugin skips a pre-run script that is not an executable file. Loud, not a refusal: the
    # exclusion still keeps the homes out, and a failed boot install must not lock the sign-ins away.
    if [ ! -f "$PRERUN" ] || [ ! -x "$PRERUN" ]; then
      local warn="the pre-run entry $PRERUN is not an executable file: nightly backups run without their check (run array-hooks.sh install)"
      echo "cli-homes: WARNING: $warn" >&2
      local notify=${CLI_HOOKS_NOTIFY:-/usr/local/emhttp/webGui/scripts/notify}
      if [ -x "$notify" ]; then timeout 10 "$notify" -e "Noevia CLI homes" -s "CLI homes need attention" -d "$warn" -i alert >/dev/null 2>&1 || true; fi
    fi
    if [ "$("$JQ" -r '.extraScripts // ""' "$BACKUP_CONF")" = own ]; then
      runs_prerun "$("$JQ" -r '.extraPreRunScript // ""' "$BACKUP_CONF")" \
        || die "refused: the extra schedule has its own scripts: its pre-run script must be $PRERUN too (or $GUARD set to call it)"
    fi
  fi
  echo "cli-homes: backup_check=ok"
}

case "${1:-}" in
  create)
    [ ! -e "$IMG" ] || die "refused: $IMG exists (create never re-formats; use open)"
    [ ! -e "$KEY" ] || die "refused: $KEY exists without an image (the image is not backed up: move the stale key aside by hand)"
    backup_check
    mkdir -p "$MNT"
    ( umask 077; mkdir -p "$(dirname "$KEY")" ); chmod 0700 "$(dirname "$KEY")"
    ( umask 077; head -c 64 /dev/urandom > "$KEY" )
    chmod 0400 "$KEY"
    ( umask 077; truncate -s "$SIZE" "$IMG" )
    "$CRYPTSETUP" luksFormat --type luks2 --batch-mode --key-file "$KEY" "$IMG"
    "$CRYPTSETUP" open --type luks2 --key-file "$KEY" "$IMG" "$NAME"
    "$MKFS" -q -L noevia-cli-homes "$DEV"
    "$MOUNT" -o nodev,nosuid "$DEV" "$MNT"
    : > "$MNT/$MARKER"; chmod 0644 "$MNT/$MARKER"; chmod 0711 "$MNT"
    echo "cli-homes: created and open at $MNT"
    ;;
  open)
    # T2 F7: the array-start hook runs this too; Docker restarts cli-runner as soon as the homes are mounted.
    backup_check
    [ -f "$IMG" ] || die "no image at $IMG (run create once)"
    [ -r "$KEY" ] || die "no key at $KEY: the homes stay locked (a person restores the key; see README)"
    # A mapping left with a deferred close (backup-prerun after a lazy detach) still exists: it is reused as is, and the
    # pending removal fires only once nothing holds it, i.e. at the next full close (T2 #3966: harmless, not cancelled).
    is_open || "$CRYPTSETUP" open --type luks2 --key-file "$KEY" "$IMG" "$NAME"
    [ -d "$MNT" ] || die "no mount point $MNT (it is never made here: a missing one means the wrong path)"
    is_mounted || "$MOUNT" -o nodev,nosuid "$DEV" "$MNT"
    [ -f "$MNT/$MARKER" ] || die "mounted, but $MNT has no $MARKER: not the homes volume"
    echo "cli-homes: open at $MNT"
    ;;
  close)
    if "$DOCKER" ps --format '{{.Names}}' 2>/dev/null | grep -q 'cli-runner'; then
      die "refused: a cli-runner container is running (stop it first)"
    fi
    if is_mounted; then "$UMOUNT" "$MNT"; fi
    if is_open; then "$CRYPTSETUP" close "$NAME"; fi
    echo "cli-homes: closed"
    ;;
  backup-check)
    backup_check
    ;;
  status)
    printf 'cli-homes: image=%s key=%s open=%s mounted=%s marker=%s\n' \
      "$([ -f "$IMG" ] && echo yes || echo no)" "$([ -r "$KEY" ] && echo yes || echo no)" \
      "$(is_open && echo yes || echo no)" "$(is_mounted && echo yes || echo no)" \
      "$([ -f "$MNT/$MARKER" ] && echo yes || echo no)"
    ;;
  *) echo "usage: cli-homes.sh create|open|close|status|backup-check" >&2; exit 2 ;;
esac
