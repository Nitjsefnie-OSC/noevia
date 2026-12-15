#!/usr/bin/env bash
# The CLI runner's encrypted homes volume on the host (contract §13; plan §D "Encrypted at rest").
# Run as root on the host (the production host), never in a container.
#
#   cli-homes.sh create   once: key (if none), a LUKS2 image, ext4 in it, the marker; leaves it open
#   cli-homes.sh open     unlock and mount (idempotent): the release start, and the array-start hook
#   cli-homes.sh close    unmount and lock (idempotent): the release stop; refuses while cli-runner runs
#   cli-homes.sh status   one line: image, key, open, mounted, marker
#   cli-homes.sh backup-check   refuses (exit 1) unless no backup can hold the plaintext homes or the key (SEC-1 K1/K3);
#                         `create` and release-hooks.sh `start` run it first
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

die() { echo "cli-homes: $*" >&2; exit 1; }
is_open() { [ -e "$DEV" ] || "$CRYPTSETUP" status "$NAME" >/dev/null 2>&1; }
is_mounted() { "$MOUNTPOINT" -q "$MNT"; }
# `$1` is `$2` or inside it (path components, not string prefixes).
under() { case "${1%/}/" in "${2%/}"/*) return 0 ;; esac; return 1; }

# SEC-1 K1/K3: no backup may hold the plaintext homes, and none may hold the key (a backup set with the key next to
# the image would make the encryption worthless). The image itself is not backed up either: losing the disk means
# signing in again. Reads the Appdata Backup settings; prints no value from them.
backup_check() {
  for bad in /boot /mnt/docker/appdata /mnt/user/appdata /mnt/cache/appdata; do
    under "$KEY" "$bad" && die "refused: the key $KEY is under $bad, which a backup covers (flash or appdata); put it in a root-only directory outside both (README \"Key\")"
  done
  if [ ! -e "$BACKUP_CONF" ]; then
    [ "${CLI_HOMES_NO_APPDATA_BACKUP:-}" = 1 ] \
      || die "refused: no Appdata Backup settings at $BACKUP_CONF (set CLI_HOMES_NO_APPDATA_BACKUP=1 only when no backup plugin runs)"
    echo "cli-homes: backup_check=ok (no Appdata Backup)"; return 0
  fi
  command -v "$JQ" >/dev/null 2>&1 || die "refused: jq is needed to read $BACKUP_CONF"
  local excl incl line
  excl=$("$JQ" -r '.globalExclusions // "" | if type == "string" then . else join("\n") end' "$BACKUP_CONF" 2>/dev/null | tr -d '\r') \
    || die "refused: cannot read the exclusions in $BACKUP_CONF"
  incl=$("$JQ" -r '.includeFiles // "" | if type == "string" then . else join("\n") end' "$BACKUP_CONF" 2>/dev/null | tr -d '\r') \
    || die "refused: cannot read the extra files in $BACKUP_CONF"
  local found=0
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    if [ "${line%/}" = "${MNT%/}" ] || under "$MNT" "$line"; then found=1; fi
  done <<<"$excl"
  [ "$found" = 1 ] || die "refused: add $MNT to Appdata Backup's global exclusions first (the plugin backs up container mappings, and this one is the plaintext homes)"
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    for p in "$MNT" "$IMG" "$KEY"; do
      under "$p" "$line" && die "refused: $p is inside the backed-up extra path $line"
    done
    under "$line" "$MNT" && die "refused: the backed-up extra path $line is inside the homes"
    under "$line" "$(dirname "$KEY")" && die "refused: the backed-up extra path $line is inside the key's directory"
  done <<<"$incl"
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
    [ -f "$IMG" ] || die "no image at $IMG (run create once)"
    [ -r "$KEY" ] || die "no key at $KEY: the homes stay locked (a person restores the key; see README)"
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
