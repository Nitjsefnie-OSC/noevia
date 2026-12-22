#!/bin/bash
# Novie's Place over the server's existing SSH service: stores one pushed page. See INSTALL.md.
# Standard input: line 1 is the byte count, the rest is the JSON envelope, kept exactly as it came.
# The input is only counted and stored, never parsed or run. The page is swapped in one step, so a
# push that fails for any reason leaves the old page in place.
set -euo pipefail
export LC_ALL=C
max=8388608
dir=${1:-/mnt/user/appdata/novies-place}
keep() { echo "novies-place: $1; the old page is kept" >&2; exit 1; }

want=
IFS= read -r -t 30 -n 9 want || true
[[ $want =~ ^[1-9][0-9]*$ ]] || keep "line 1 must be the byte count"
[ "$want" -le "$max" ] || keep "the page is over the limit of $max bytes (8 MiB); nothing was cut"
[ -d "$dir" ] || keep "the folder $dir does not exist"
# Left behind only if an earlier push was killed outright.
find "$dir" -maxdepth 1 -type f -name '.incoming.*' -mmin +60 -delete || true
tmp=$(mktemp "$dir/.incoming.XXXXXX") || keep "cannot write to $dir"
trap 'rm -f "$tmp"' EXIT
timeout 120 head -c "$((want + 1))" > "$tmp" || keep "the transfer timed out or the disk is full"
[ "$(stat -c %s "$tmp")" = "$want" ] || keep "the transfer does not have the announced $want bytes"
# The web container reads as uid 10001 and mounts the folder read-only.
if [ "$(id -u)" = 0 ]; then chown 10001:10001 "$tmp"; fi
chmod 0440 "$tmp"
sync "$tmp"
mv -fT "$tmp" "$dir/snapshot.json" || keep "cannot replace the page"
echo "stored $want bytes"
