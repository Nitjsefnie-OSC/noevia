#!/usr/bin/env bash
# Tests deploy/release-kit/check-cli-homes.sh, its hook in lib.sh kit_conf, and deploy/cli-runner/cli-homes.sh
# (contract §13 of the CLI runner: a release never deletes, recreates or chowns the encrypted CLI homes or their key).
# Temporary directories and fake tools only: no host, no container, no cryptsetup.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"; kit="$(dirname "$here")"; repo="$(cd "$kit/../.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/release-kit-cli-homes.XXXXXX")"; trap 'rm -rf "$work"' EXIT
fails=0; passes=0
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; printf '%s\n' "${out:-}" | sed 's/^/    | /' | tail -25; fi; }
run() { out=$("$@" 2>&1); rc=$?; }
export PATH="$here/fake:$PATH"
CH="$kit/check-cli-homes.sh"

# ---------------- scan ----------------
kitfiles=(); for f in "$kit"/*.sh; do [ "${f##*/}" = check-cli-homes.sh ] || kitfiles+=("$f"); done
run bash "$CH" scan "${kitfiles[@]}" "$repo/deploy/cli-runner/release-hooks.sh"
check "this kit's scripts and the release hooks pass the scan" '[ $rc = 0 ] && grep -q "^cli_homes_scan=ok" <<<"$out"'
# allow marker: only with a reason, never on a line that names the homes
am=$(mktemp -d); printf '%s\n' '#!/bin/bash' 'docker compose -p qa-sandbox down -v   # cli-homes: allow -- QA sandbox project teardown' > "$am/ok.sh"
run bash "$CH" scan "$am/ok.sh"; check "a down -v line with an allow marker and a reason passes" '[ $rc = 0 ]'
printf '%s\n' '#!/bin/bash' 'docker compose -p qa-sandbox down -v   # cli-homes: allow --' > "$am/noreason.sh"
run bash "$CH" scan "$am/noreason.sh"; check "the marker without a reason does not" '[ $rc = 1 ]'
printf '%s\n' '#!/bin/bash' 'rm -rf /mnt/docker/appdata/cowork/cli-homes   # cli-homes: allow -- nope' > "$am/homes.sh"
run bash "$CH" scan "$am/homes.sh"; check "and it never lets a line that names the homes through" '[ $rc = 1 ]'
# the marker is for `compose -p qa-<name> down -v` only, and a quoted `#`, `$#` or a backslash continuation hides nothing
mk() { printf '#!/bin/bash\n%s\n' "$1" > "$am/m.sh"; run bash "$CH" scan "$am/m.sh"; }
mk 'rm -rf /mnt/docker/noevia-secrets'
check "a line that removes the key's directory is refused (T2 C2)" '[ $rc = 1 ]'
mk 'chown -R nobody:users /mnt/user/noevia-secrets/'
check "a line that re-owns the key's directory through another alias is refused" '[ $rc = 1 ]'
mk 'docker compose --project-name qa-x down --volumes   # cli-homes: allow -- QA teardown'
check "the marker passes with --project-name qa-x" '[ $rc = 0 ]'
mk 'docker compose -p=qa-$RUN down -v   # cli-homes: allow -- QA teardown'
check "the marker passes with -p=qa-\$RUN (literal prefix)" '[ $rc = 0 ]'
mk 'docker compose down -v   # cli-homes: allow -- QA teardown'
check "the marker does not cover a down -v with no project name" '[ $rc = 1 ]'
mk 'docker compose -p cowork down -v   # cli-homes: allow -- QA teardown'
check "the marker does not cover the prod project" '[ $rc = 1 ]'
mk 'docker compose -p "$PROJ" down -v   # cli-homes: allow -- QA teardown'
check "the marker does not cover a project name held in a variable" '[ $rc = 1 ]'
mk 'docker compose -p qa-x -p cowork down -v   # cli-homes: allow -- QA teardown'
check "the marker does not cover a line that also names another project (last -p wins)" '[ $rc = 1 ]'
mk 'docker compose -p qa-x down -v && docker compose -p cowork down -v   # cli-homes: allow -- QA teardown'
check "the marker does not cover a chained second down -v" '[ $rc = 1 ]'
mk 'docker compose -p qa-x down -v; docker compose down -v   # cli-homes: allow -- QA teardown'
check "the marker does not cover a chained down -v with no project" '[ $rc = 1 ]'
mk 'docker compose -p qa-x down -v; docker volume rm cowork_data   # cli-homes: allow -- QA teardown'
check "the marker does not cover docker volume rm on the same line" '[ $rc = 1 ]'
mk 'docker system prune -af   # cli-homes: allow -- QA teardown'
check "the marker does not cover system prune" '[ $rc = 1 ]'
mk 'docker compose -p qa-x down -v; rm -rf /mnt/docker/appdata/cowork/cli-homes   # cli-homes: allow -- QA teardown'
check "the marker does not cover a line that names the homes" '[ $rc = 1 ]'
mk 'docker compose -p qa-x down -v   # note # cli-homes: allow -- QA teardown'
check "the marker must open the comment" '[ $rc = 1 ]'
mk 'docker compose -p qa-x down -v "# cli-homes: allow -- QA teardown"'
check "a marker inside a quoted string is not a comment" '[ $rc = 1 ]'
mk 'rm -rf "#" /mnt/docker/appdata/cowork/cli-homes'
check "a quoted # does not hide the rest of the line" '[ $rc = 1 ]'
mk "rm -rf '#' \"\$CLI_HOMES_MNT\"   # cli-homes: allow -- nope"
check "a quoted # does not let a marker through" '[ $rc = 1 ]'
mk '[ $# -gt 0 ] && rm -rf "$CLI_HOMES_MNT"'
check "\$# is not a comment" '[ $rc = 1 ]'
mk 'n=${#files}; rm -rf /mnt/docker/appdata/cowork/cli-homes'
check "\${#x} is not a comment" '[ $rc = 1 ]'
mk 'docker compose -p "#" -p cowork down -v'
check "a quoted # does not hide a down -v" '[ $rc = 1 ]'
mk 'echo ready  # rm -rf /mnt/docker/appdata/cowork/cli-homes'
check "a real comment is still skipped" '[ $rc = 0 ]'
mk "echo \"it's fine\"  # rm -rf /mnt/docker/appdata/cowork/cli-homes"
check "a quote inside the other quote kind does not swallow a real comment" '[ $rc = 0 ]'
printf '%s\n' '#!/bin/bash' 'rm -rf \' '  /mnt/docker/appdata/cowork/cli-homes' > "$am/cont.sh"
run bash "$CH" scan "$am/cont.sh"
check "a backslash continuation is one command (reported at its first line)" '[ $rc = 1 ] && grep -q "cont.sh:2 " <<<"$out"'
printf '%s\n' '#!/bin/bash' 'echo a \' '  b' 'echo c' > "$am/cont-ok.sh"
run bash "$CH" scan "$am/cont-ok.sh"
check "and an innocent continuation passes" '[ $rc = 0 ]'
# a volume flag belongs to its own simple command: split on unquoted ; & | && || (not on 2>&1, >&2, &>)
for line in \
  'docker rm -f X; docker run -d --name Y -v /srv/stub.js:/stub.js:ro img' \
  'docker rm -f X >/dev/null 2>&1; docker run -d -v /a:/b:ro img' \
  'docker rm -f X &> /dev/null; docker run -d -v /a:/b:ro img' \
  'docker rm -f X && docker run -v /a:/b:ro img' \
  'docker rm -f X || docker run -v /a:/b:ro img' \
  'docker rm -f X | docker run -v /a:/b:ro img' \
  'STUB(){ docker rm -f $PJ-stub >/dev/null 2>&1; docker run -d --read-only -v $K/s.js:/s.js:ro img; }' \
  'docker rm -f my-vol-v1'; do
  mk "$line"; check "not a volume removal: $line" '[ $rc = 0 ]'
done
for line in \
  'docker run -v /a:/b:ro img; docker rm -fv X' \
  'docker rm -fv X' \
  'docker rm -f --volumes X' \
  'docker container rm -v X' \
  'echo "a;b"; docker volume rm x' \
  'docker compose -p cowork down "-v"' \
  'docker compose -p cowork down -fv' \
  'x=$(docker compose -p cowork down --volumes)' \
  'docker volume ls -q | xargs docker volume rm' \
  'if true; then docker compose down -v; fi' \
  'true && docker volume prune -f'; do
  mk "$line"; check "refused: $line" '[ $rc = 1 ]'
done
# the marker with a provable $PJ: readonly PJ=qa-<literal prefix> is the file's only assignment and comes before the line
mkf() { printf '#!/bin/bash\n' > "$am/pj.sh"; printf '%s\n' "$@" >> "$am/pj.sh"; run bash "$CH" scan "$am/pj.sh"; }
RM='for v in $(docker volume ls -q | grep -E "^${PJ}_v[0-9]+$"); do docker volume rm $v >/dev/null 2>&1; done   # cli-homes: allow -- QA sandbox: its own volumes'
DN='docker compose -p $PJ -f $R down --timeout 5 --volumes   # cli-homes: allow -- QA sandbox: its own project'
mkf 'ID=1; readonly PJ=qa-live-$ID; D=$KIT/$PJ' "$RM"; check "PJ proven (readonly, qa- prefix, only assignment): docker volume rm of \${PJ}_vN passes" '[ $rc = 0 ]'
mkf 'readonly PJ=qa-live-$ID' "$DN"; check "PJ proven: compose -p \$PJ down --volumes passes" '[ $rc = 0 ]'
mkf 'readonly PJ=qa-live-$ID' 'docker rm -fv $PJ-web   # cli-homes: allow -- QA sandbox: its own container'; check "PJ proven: docker rm -fv \$PJ-web passes" '[ $rc = 0 ]'
mkf "$RM"; check "no PJ assignment in the file: refused" '[ $rc = 1 ]'
mkf 'PJ=qa-live-$ID' "$RM"; check "PJ assigned but not readonly: refused" '[ $rc = 1 ]'
mkf 'readonly PJ=cowork' "$RM"; check "readonly PJ that is not qa-: refused" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'PJ=cowork' "$RM"; check "a second assignment to PJ: refused" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'export PJ=cowork' "$RM"; check "a second assignment through export: refused" '[ $rc = 1 ]'
mkf 'PJ=cowork' 'readonly PJ=qa-x' "$RM"; check "an earlier assignment to PJ: refused" '[ $rc = 1 ]'
mkf "$RM" 'readonly PJ=qa-x'; check "the proof must come above the line it excuses" '[ $rc = 1 ]'
mkf '# readonly PJ=qa-x (a comment, not a proof)' "$RM"; check "a commented-out proof is no proof" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'docker volume rm cowork_data   # cli-homes: allow -- nope'; check "a marker line that does not use PJ: refused" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'docker volume rm ${PJ}_v1 cowork_data   # cli-homes: allow -- nope'; check "a marker line that names cowork: refused" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'docker volume prune -f   # cli-homes: allow -- QA sandbox $PJ'; check "prune is never excused" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'docker system prune -af   # cli-homes: allow -- QA sandbox $PJ'; check "system prune is never excused" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'docker volume rm ${PJ}_v1'; check "PJ proven but no marker: refused" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'docker volume rm ${PJ}_v1   # cli-homes: allow --'; check "PJ proven, marker without a reason: refused" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'docker compose -p cowork down -v   # cli-homes: allow -- QA $PJ'; check "PJ proven does not excuse another project" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'docker compose -p $PJ -p cowork down -v   # cli-homes: allow -- QA $PJ'; check "PJ proven does not excuse a second -p" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'docker compose -p $PJ down -v; docker volume rm cowork_data   # cli-homes: allow -- QA $PJ'; check "PJ proven: a chained removal of something else is refused" '[ $rc = 1 ]'
mkf 'readonly PJ=qa-x' 'rm -rf /mnt/docker/appdata/cowork/cli-homes; docker volume rm ${PJ}_v1   # cli-homes: allow -- QA $PJ'; check "PJ proven does not excuse a line that names the homes" '[ $rc = 1 ]'
mkf 'docker compose -p $PJ down -v   # cli-homes: allow -- QA'; check "-p \$PJ with no proof: refused" '[ $rc = 1 ]'
rm -rf "$am"
bad=(
  'rm -rf /mnt/docker/appdata/cowork/cli-homes'
  'rm -f "$A/cli-homes.img"'
  'chown -R 1000:1000 "$A/cli-homes"'
  'chmod 0755 /mnt/docker/appdata/cowork/cli-homes'
  'mv /mnt/docker/appdata/cowork/cli-homes /mnt/docker/appdata/cowork/cli-homes.old'
  'bash deploy/cli-runner/cli-homes.sh create'
  'cryptsetup luksFormat --batch-mode /mnt/docker/appdata/cowork/cli-homes.img'
  'mkdir -p "$CLI_HOMES_MNT"'
  'rm -f /boot/config/noevia/cli-homes.key'
  'tar -cf /tmp/x.tar -C /mnt/docker/appdata/cowork cli-homes'
  'rsync -a --delete src/ /mnt/docker/appdata/cowork/cli-homes/'
  'echo x > /mnt/docker/appdata/cowork/cli-homes/.noevia-cli-homes'
  'docker compose -p cowork down -v'
  'docker compose -f compose.yaml down --volumes --remove-orphans'
  'docker volume rm cowork_cli-run'
  'docker system prune -af'
)
for line in "${bad[@]}"; do
  printf '#!/usr/bin/env bash\necho start\n%s\n' "$line" >"$work/bad.sh"
  run bash "$CH" scan "$work/bad.sh"
  check "refused: $line" '[ $rc = 1 ] && grep -q "^cli_homes_unsafe=$work/bad.sh:3 " <<<"$out"'
done
good=(
  '# rm -rf /mnt/docker/appdata/cowork/cli-homes (a comment)'
  'docker compose --profile cli-runner up -d --force-recreate --no-deps cli-runner'
  'bash deploy/cli-runner/cli-homes.sh open'
  'bash deploy/cli-runner/cli-homes.sh status'
  'docker compose up -d --no-deps web'
  'rm -rf "$WORK"'
)
for line in "${good[@]}"; do
  printf '#!/usr/bin/env bash\n%s\n' "$line" >"$work/good.sh"
  run bash "$CH" scan "$work/good.sh"
  check "allowed: $line" '[ $rc = 0 ]'
done

# ---------------- the kit refuses a run (lib.sh kit_conf) ----------------
K=$work/kit; mkdir -p "$K"; cp "$kit"/*.sh "$kit"/*.txt "$K/"; cp "$kit/kit.conf.example" "$K/kit.conf"
run bash -c ". '$K/lib.sh'; kit_conf '$K/kit.conf' && echo conf_ok"
check "a clean kit reads its kit.conf" '[ $rc = 0 ] && grep -qx conf_ok <<<"$out"'
printf '#!/usr/bin/env bash\n# a step someone added\nrm -rf /mnt/docker/appdata/cowork/cli-homes\n' >"$K/cleanup-extra.sh"
run bash -c ". '$K/lib.sh'; kit_conf '$K/kit.conf' && echo conf_ok"
check "a kit with a script that deletes the homes refuses at kit_conf" '[ $rc = 1 ] && grep -qx kit_error=cli_homes_unsafe <<<"$out" && grep -q "cleanup-extra.sh:3" <<<"$out" && ! grep -q conf_ok <<<"$out"'
run env KIT_CONF="$K/kit.conf" bash "$K/switch.sh" NOEVIA_CODE_EXECUTOR rust -
check "so does a real kit step (switch.sh), before anything else" '[ $rc != 0 ] && grep -qx kit_error=cli_homes_unsafe <<<"$out"'
run env KIT_CONF="$K/kit.conf" bash "$K/rollback-web.sh" "$work/no-backup"
check "and a rollback (rollback-web.sh)" '[ $rc != 0 ] && grep -qx kit_error=cli_homes_unsafe <<<"$out"'
rm -f "$K/cleanup-extra.sh"
printf '#!/usr/bin/env bash\ndocker compose -p cowork down -v\n' >"$K/teardown.sh"
run bash -c ". '$K/lib.sh'; kit_conf '$K/kit.conf'"
check "a kit script that removes Compose volumes refuses too" '[ $rc = 1 ] && grep -q "teardown.sh:2 (removes volumes)" <<<"$out"'
rm -f "$K/teardown.sh" "$K/check-cli-homes.sh"
run bash -c ". '$K/lib.sh'; kit_conf '$K/kit.conf'"
check "a kit without the checker refuses" '[ $rc = 1 ] && grep -qx kit_error=cli_homes_check_missing <<<"$out"'

# ---------------- snapshot / verify (the cutover's before and after) ----------------
H=$work/host; mkdir -p "$H/boot" "$H/cli-homes"; printf x >"$H/cli-homes.img"; printf k >"$H/boot/cli-homes.key"; chmod 0400 "$H/boot/cli-homes.key"
printf '#!/bin/bash\nexit 0\n' >"$work/okcheck.sh"
export CLI_HOMES_IMG=$H/cli-homes.img CLI_HOMES_MNT=$H/cli-homes CLI_HOMES_KEY=$H/boot/cli-homes.key CLI_HOMES_TOOL=$work/okcheck.sh
run bash "$CH" snapshot "$work/no-such-dir/snap"
check "a snapshot that cannot be written fails (the cutover must not go on without one)" '[ $rc = 1 ]'
run bash "$CH" snapshot "$work/snap"; run bash "$CH" verify "$work/snap"
check "verify after an untouched run passes" '[ $rc = 0 ] && grep -qx cli_homes_verify=ok <<<"$out"'
chmod 0600 "$CLI_HOMES_KEY"; run bash "$CH" verify "$work/snap"
check "a re-moded key is refused" '[ $rc = 1 ] && grep -q cli_homes_changed=REFUSED <<<"$out"'
chmod 0400 "$CLI_HOMES_KEY"; cp "$CLI_HOMES_IMG" "$H/copy"; rm -f "$CLI_HOMES_IMG"; mv "$H/copy" "$CLI_HOMES_IMG"
run bash "$CH" verify "$work/snap"
check "a recreated image (same bytes, new inode) is refused" '[ $rc = 1 ] && grep -q "image" <<<"$out"'
run bash "$CH" snapshot "$work/snap"; rmdir "$CLI_HOMES_MNT"; run bash "$CH" verify "$work/snap"
check "a deleted mount point is refused" '[ $rc = 1 ]'
rm -rf "$H"; run bash "$CH" snapshot "$work/snap0"; run bash "$CH" verify "$work/snap0"
check "with the profile off (nothing there) and nothing made, verify passes" '[ $rc = 0 ]'
mkdir -p "$H"; printf x >"$CLI_HOMES_IMG"; run bash "$CH" verify "$work/snap0"
check "but an image that appears during a release is refused too" '[ $rc = 1 ]'
unset CLI_HOMES_IMG CLI_HOMES_MNT CLI_HOMES_KEY CLI_HOMES_TOOL

# ---------------- cli-homes.sh never re-formats, and stays locked without its key ----------------
L=$work/luks; mkdir -p "$L/bin" "$L/mnt"; log=$L/calls
for t in cryptsetup mount umount mkfs mountpoint; do
  # Nothing is open or mounted yet: `cryptsetup status` and `mountpoint` say no.
  printf '#!/usr/bin/env bash\necho "%s $*" >>"%s"\n[ "%s" != mountpoint ] || exit 1\n[ "%s $1" != "cryptsetup status" ] || exit 4\nexit 0\n' "$t" "$log" "$t" "$t" >"$L/bin/$t"; chmod +x "$L/bin/$t"
done
printf '#!/usr/bin/env bash\n[ -f "%s/running" ] && echo cowork-cli-runner-1\nexit 0\n' "$L" >"$L/bin/docker"; chmod +x "$L/bin/docker"
chmod 700 "$L"
lenv=(env CLI_HOMES_NO_APPDATA_BACKUP=1 CLI_HOMES_ROOT_UID="$(id -u)" CLI_HOMES_ROOT_GID="$(id -g)" CLI_HOMES_IMG="$L/cli-homes.img" CLI_HOMES_MNT="$L/mnt" CLI_HOMES_KEY="$L/key" CLI_HOMES_CRYPTSETUP="$L/bin/cryptsetup"
  CLI_HOMES_MOUNT="$L/bin/mount" CLI_HOMES_UMOUNT="$L/bin/umount" CLI_HOMES_MKFS="$L/bin/mkfs" CLI_HOMES_MOUNTPOINT="$L/bin/mountpoint"
  CLI_HOMES_DOCKER="$L/bin/docker")
CHS="$repo/deploy/cli-runner/cli-homes.sh"
printf existing >"$L/cli-homes.img"; : >"$log"
run "${lenv[@]}" bash "$CHS" create
check "create refuses when the image exists, and touches nothing" '[ $rc = 1 ] && grep -q "refused" <<<"$out" && [ ! -s "$log" ] && [ "$(cat "$L/cli-homes.img")" = existing ] && [ ! -e "$L/key" ]'
rm -f "$L/cli-homes.img"; printf k >"$L/key"
run "${lenv[@]}" bash "$CHS" create
check "create refuses when a key exists without an image" '[ $rc = 1 ] && [ ! -e "$L/cli-homes.img" ] && [ "$(cat "$L/key")" = k ]'
printf existing >"$L/cli-homes.img"; rm -f "$L/key"
run "${lenv[@]}" bash "$CHS" open
check "open without its key stays locked and says so" '[ $rc = 1 ] && grep -q "stay locked" <<<"$out" && ! grep -q "cryptsetup open" "$log"'
printf k >"$L/key"; chmod 400 "$L/key"; : >"$L/mnt/.noevia-cli-homes"
run "${lenv[@]}" bash "$CHS" open
check "open unlocks and mounts" '[ $rc = 0 ] && grep -q "^cryptsetup open --type luks2 --key-file $L/key $L/cli-homes.img noevia-cli-homes" "$log" && grep -q "^mount -o nodev,nosuid" "$log"'
: >"$L/running"; run "${lenv[@]}" bash "$CHS" close
check "close refuses while cli-runner runs" '[ $rc = 1 ] && grep -q "refused" <<<"$out"'
rm -f "$L/running"; run "${lenv[@]}" bash "$CHS" close
check "close works once it stopped" '[ $rc = 0 ]'
check "no step re-formatted anything" '! grep -qE "luksFormat|^mkfs" "$log"'

# ---------------- backup-check (SEC-1 K1/K3, T2 F5-F8): no backup holds the plaintext homes or the key ----------------
command -v jq >/dev/null || { fails=$((fails+1)); echo "FAIL - jq is needed for the backup-check tests"; }
command -v realpath >/dev/null || { fails=$((fails+1)); echo "FAIL - realpath is needed for the backup-check tests"; }
B=$work/backup; mkdir -p "$B"
ENTRY=/usr/local/emhttp/plugins/noevia-cli/backup-prerun
# A docker that knows no container (the bind-source check only runs when a cli-runner is running).
printf '#!/bin/bash\nexit 0\n' >"$B/nodocker"; chmod +x "$B/nodocker"
benv=(env CLI_HOMES_IMG=/mnt/docker/appdata/cowork/cli-homes.img CLI_HOMES_MNT=/mnt/docker/appdata/cowork/cli-homes
  CLI_HOMES_KEY=/mnt/docker/noevia-secrets/cli-homes.key CLI_HOMES_BACKUP_CONFIG="$B/config.json" CLI_HOMES_DOCKER="$B/nodocker")
conf() { # $1 = globalExclusions, $2 = includeFiles, $3 = flashBackup (CRLF-separated, as the plugin stores them); the
         # pre-run script is the installed entry (R2-4)
  jq -n --arg e "$1" --arg i "$2" --arg f "${3:-yes}" --arg p "$ENTRY" \
    '{flashBackup:$f, globalExclusions:$e, includeFiles:$i, preRunScript:$p}' >"$B/config.json"; }
cset() { jq "$1" "$B/config.json" >"$B/c2" && mv "$B/c2" "$B/config.json"; }  # cset <jq filter>: change the settings
HOMES=/mnt/docker/appdata/cowork/cli-homes
LIVE_EXCL=$'/mnt/docker/appdata/cowork/config/hermes-dashboard.token\r\n/mnt/docker/appdata/cowork/config/n8n-api.env'
LIVE_INCL=$'/mnt/docker/appdata/cowork/config\r\n/boot/config/plugins/compose.manager/projects/Cowork\r\n/boot/config/plugins/appdata.backup/config.json'
bc() { run "${benv[@]}" "$@" bash "$CHS" backup-check; }
conf "$LIVE_EXCL" "$LIVE_INCL"; bc
check "backup-check refuses the live settings: the plaintext mount point is not excluded" '[ $rc = 1 ] && grep -q "global exclusions" <<<"$out"'
# T2 B1: the match FIRST (or in the middle) of the CRLF list, so its own line ends in \r.
conf "$HOMES"$'\r\n'"$LIVE_EXCL" "$LIVE_INCL"; bc
check "the exact mount point first in a CRLF list (its line ends in CR) counts" '[ $rc = 0 ] && grep -qx "cli-homes: backup_check=ok" <<<"$out"'
conf $'/x\r\n'"$HOMES"$'\r\n/y' "$LIVE_INCL"; bc
check "and in the middle of the list" '[ $rc = 0 ]'
conf $'/x\r'"$HOMES" "$LIVE_INCL"; bc
check "a lone CR separates exclusions, as the plugin splits them (/\\r?\\n|\\r/)" '[ $rc = 0 ]'
conf "$HOMES" "$LIVE_INCL"$'\r/mnt/docker'; bc
check "an extra path after a lone CR (/mnt/docker, covering everything) is still seen and refused" '[ $rc = 1 ] && grep -q "inside the backed-up" <<<"$out"'
# T2 #3949 R2-1: the plugin compares exclusions as text with only trailing '/' stripped. A trailing slash counts; padding,
# a tab, '.', '..' or '//' do not (the plugin would back the homes up), so the check refuses them.
for e in "$HOMES/" "$HOMES//"; do
  conf "$e" "$LIVE_INCL"; bc
  check "exclusion [$e]: a trailing slash is stripped by the plugin too, so it counts" '[ $rc = 0 ]'
done
for e in " $HOMES" "$HOMES " "$HOMES"$'\t' /mnt/docker/appdata/cowork/./cli-homes /mnt/docker/appdata//cowork/cli-homes \
         /mnt/docker/appdata/cowork/config/../cli-homes; do
  conf "$e" "$LIVE_INCL"; bc
  check "exclusion [$e] (padded, tab, dotted or doubled: the plugin would not match it) is refused" '[ $rc = 1 ] && grep -q "add exactly" <<<"$out"'
done
conf $'  \r\n'"$HOMES" "$LIVE_INCL"; bc
check "a blank line before the exact path is skipped, as the plugin skips it" '[ $rc = 0 ]'
# R2-3: the extra schedule.
conf "$HOMES" "$LIVE_INCL"; cset '.extraGlobalExclusionsOwn = "yes" | .extraGlobalExclusions = "/x"'; bc
check "the extra schedule with its own exclusions lacking the mount point is refused" '[ $rc = 1 ] && grep -q "extra schedule" <<<"$out"'
cset '.extraGlobalExclusions = "/x\r\n'"$HOMES"'"'; bc
check "and passes once they hold it exactly" '[ $rc = 0 ]'
cset '.extraGlobalExclusionsOwn = "no" | .extraGlobalExclusions = "/x"'; bc
check "extra exclusions that are not in use (Own = no) are not asked for" '[ $rc = 0 ]'
cset '.extraIncludeFiles = "/mnt/docker/noevia-secrets"'; bc
check "an extra-schedule backed-up path holding the key is refused" '[ $rc = 1 ] && grep -q "inside the backed-up" <<<"$out"'
# R2-4: the nightly guard must be configured.
conf "$HOMES" "$LIVE_INCL"; cset 'del(.preRunScript)'; bc
check "no pre-run script: refused (the nightly check would never run)" '[ $rc = 1 ] && grep -q "pre-run script must be $ENTRY" <<<"$out"'
cset '.preRunScript = "/boot/config/noevia-cli/backup-prerun.sh"'; bc
check "a pre-run script other than the installed executable entry is refused" '[ $rc = 1 ] && grep -q "pre-run script must be" <<<"$out"'
bc CLI_HOMES_FROM_PRERUN=1
check "the entry itself running the check is not asked" '[ $rc = 0 ]'
conf "$HOMES" "$LIVE_INCL"; cset '.extraScripts = "own" | .extraPreRunScript = ""'; bc
check "the extra schedule's own scripts must name the entry too" '[ $rc = 1 ] && grep -q "extra schedule has its own scripts" <<<"$out"'
cset '.extraPreRunScript = "'"$ENTRY"'"'; bc
check "and pass when they do" '[ $rc = 0 ]'
# The host's backup guard may sit in the plugin's one pre-run place, but only when it really calls the entry.
G=$B/guard; mkdir -p "$G"; chmod 755 "$G"
gset() { rm -rf "$G"/*; printf '#!/bin/bash\n' >"$G/backup-guard.sh"; chmod 755 "$G/backup-guard.sh"; printf '%s\n' "$@" >"$G/ops-safety.conf"; chmod 600 "$G/ops-safety.conf"; }
gbc() { bc CLI_HOMES_BACKUP_GUARD="$G/backup-guard.sh" CLI_HOMES_ROOT_UID="$(id -u)" "$@"; }
gno() { gbc; check "$1" '[ $rc = 1 ] && grep -q "pre-run script must be" <<<"$out"'; }
conf "$HOMES" "$LIVE_INCL"; cset '.preRunScript = "'"$G/backup-guard.sh"'"'
gset OPS_STATE=/x "OPS_NEXT_PRERUN=$ENTRY" OPS_NEXT_POSTRUN=/y; gbc
check "the backup guard that calls the entry: ok" '[ $rc = 0 ] && grep -qx "cli-homes: backup_check=ok" <<<"$out"'
cp -p "$G/backup-guard.sh" "$G/other.sh"; cset '.preRunScript = "'"$G/other.sh"'"'; gbc
check "another script next to it is refused, whatever the settings there say" '[ $rc = 1 ] && grep -q "pre-run script must be" <<<"$out"'
cset '.preRunScript = "'"$G/backup-guard.sh"'"'; bc CLI_HOMES_ROOT_UID="$(id -u)"
check "a guard at another path than the known one is refused" '[ $rc = 1 ] && grep -q "pre-run script must be" <<<"$out"'
if [ "$(id -u)" != 4242 ]; then gbc CLI_HOMES_ROOT_UID=4242; check "a guard that is not root's is refused" '[ $rc = 1 ] && grep -q "pre-run script must be" <<<"$out"'; fi
gset OPS_STATE=/x; gno "a guard that calls nothing is refused"
gset "#OPS_NEXT_PRERUN=$ENTRY"; gno "a commented-out setting does not count"
gset "OPS_NEXT_PRERUN=$ENTRY.old"; gno "a guard that calls something else is refused"
gset OPS_NEXT_PRERUN= "OPS_NEXT_PRERUN=$ENTRY"; gno "a setting given twice is refused (the guard takes the first one)"
gset "OPS_NEXT_PRERUN=$ENTRY"; rm "$G/ops-safety.conf"; gno "a guard without settings is refused"
gset "OPS_NEXT_PRERUN=$ENTRY"; chmod 644 "$G/backup-guard.sh"; gno "a guard the plugin would skip (not executable) is refused"
gset "OPS_NEXT_PRERUN=$ENTRY"; chmod 775 "$G/backup-guard.sh"; gno "a guard others can change is refused"
gset "OPS_NEXT_PRERUN=$ENTRY"; chmod 622 "$G/ops-safety.conf"; gno "settings others can change are refused"
gset "OPS_NEXT_PRERUN=$ENTRY"; mv "$G/ops-safety.conf" "$G/c"; ln -s c "$G/ops-safety.conf"; gno "settings behind a symlink are refused"
gset "OPS_NEXT_PRERUN=$ENTRY"; chmod 777 "$G"; gno "a guard in a directory others can change is refused"; chmod 755 "$G"
cset '.preRunScript = "'"$ENTRY"'" | .extraScripts = "own" | .extraPreRunScript = "'"$G/backup-guard.sh"'"'
gset "OPS_NEXT_PRERUN=$ENTRY"; gbc; check "the extra schedule may name the guard too" '[ $rc = 0 ]'
gset OPS_STATE=/x; gbc; check "but not one that calls nothing" '[ $rc = 1 ] && grep -q "extra schedule has its own scripts" <<<"$out"'
# T2 prod-prep R1: the named entry must exist and be executable, or the plugin skips it: a loud warning, not a refusal
# (the exclusion still protects the homes; a missing boot install must not lock everyone out).
NE=$B/notify; printf '#!/bin/bash\necho "$*" >>"%s"\n' "$B/notify.log" >"$NE"; chmod +x "$NE"; : >"$B/notify.log"
printf '#!/bin/bash\n' >"$B/entry"; chmod 755 "$B/entry"
conf "$HOMES" "$LIVE_INCL"; cset '.preRunScript = "'"$B/entry"'"'; bc CLI_HOMES_PRERUN="$B/entry" CLI_HOOKS_NOTIFY="$NE"
check "an executable pre-run entry: ok, no warning" '[ $rc = 0 ] && ! grep -q "not an executable" <<<"$out" && [ ! -s "$B/notify.log" ]'
chmod 644 "$B/entry"; bc CLI_HOMES_PRERUN="$B/entry" CLI_HOOKS_NOTIFY="$NE"
check "a pre-run entry that is not executable: ok, but a warning and an alert" '[ $rc = 0 ] && grep -q "not an executable" <<<"$out" && grep -q -- "-i alert" "$B/notify.log"'
# The mount point must be what the running runner really binds (the plugin compares that text).
D=$B/dk; printf '#!/bin/bash\ncase "$1" in ps) echo cowork-cli-runner-1 ;; inspect) echo "$SRC" ;; esac\n' >"$D"; chmod +x "$D"
conf "$HOMES" "$LIVE_INCL"; bc CLI_HOMES_DOCKER="$D" SRC="$HOMES"
check "the running runner binds the excluded path: ok" '[ $rc = 0 ]'
bc CLI_HOMES_DOCKER="$D" SRC=/mnt/user/appdata/cowork/cli-homes
check "the running runner binds the homes through another alias: refused" '[ $rc = 1 ] && grep -q "binds /homes from" <<<"$out"'
# T2 F8: only the exact path; a parent or an alias of the mount point is not proven to exclude the mapping.
for e in /mnt/docker/appdata/cowork /mnt/user/appdata/cowork/cli-homes "$HOMES-old" /mnt/docker/appdata/cowork/cli-home; do
  conf "$e" "$LIVE_INCL"; bc
  check "exclusion [$e] (parent, alias, longer or shorter look-alike) does not count" '[ $rc = 1 ] && grep -q "add exactly" <<<"$out"'
done
# T2 F5: the 9 probes. Unraid aliases, padding, // and .. in extra files and in the key path are all refused.
for inc in /mnt/user/appdata/cowork /mnt/user/noevia-secrets /mnt/cache/appdata/cowork/cli-homes.img " /mnt/docker/noevia-secrets" \
           /mnt/docker//noevia-secrets /mnt/docker/appdata/../noevia-secrets /mnt/disk1/appdata/cowork/cli-homes /mnt/user /mnt/docker; do
  conf "$HOMES" "$LIVE_INCL"$'\r\n'"$inc"; bc
  check "extra backed-up path [$inc] holding the homes, image or key is refused" '[ $rc = 1 ] && grep -qE "inside the backed-up|inside the homes|inside the key" <<<"$out"'
done
for key in /mnt/docker/x/../../../boot/k //boot/config/k /mnt/disk1/appdata/k /boot/config/noevia/cli-homes.key \
           /mnt/docker/appdata/cowork/config/cli-homes.key /mnt/user/appdata/k /mnt/cache/appdata/k; do
  conf "$HOMES" "$LIVE_INCL"; bc CLI_HOMES_KEY="$key"
  check "a key at [$key] (flash or appdata on any /mnt root) is refused" '[ $rc = 1 ] && grep -qE "on the flash|appdata share" <<<"$out"'
done
# T2 B2: shorter look-alikes are not inside (whole components, never a string prefix).
conf "$HOMES" "$LIVE_INCL"$'\r\n/mnt/docker/noevia-secret\r\n/mnt/user/appdat'; bc CLI_HOMES_KEY=/bootstrap/k
check "look-alikes (/bootstrap for /boot, noevia-secret, appdat) are not mistaken for the key's places" '[ $rc = 0 ]'
conf "$HOMES" "$LIVE_INCL"$'\r\n/mnt/docker/appdata/cowork/cli-homes/20001'; bc
check "an extra path inside the homes is refused" '[ $rc = 1 ] && grep -q "inside the homes" <<<"$out"'
# T2 F6: the key and its directory must be root-only, every time (the test runs as itself, so it names its own ids).
K=$work/keyhome; mkdir -p "$K/secrets"; chmod 700 "$K/secrets"; printf k >"$K/secrets/k"; chmod 400 "$K/secrets/k"
kenv=(CLI_HOMES_KEY="$K/secrets/k" CLI_HOMES_ROOT_UID="$(id -u)" CLI_HOMES_ROOT_GID="$(id -g)")
conf "$HOMES" "$LIVE_INCL"; bc "${kenv[@]}"
check "a key 0400 in a 0700 directory, both owned by the expected owner, passes" '[ $rc = 0 ]'
chmod 755 "$K/secrets"; bc "${kenv[@]}"
check "the key's directory opened up (0755, e.g. by New Permissions) is refused" '[ $rc = 1 ] && grep -q "mode 0700" <<<"$out"'
chmod 700 "$K/secrets"; chmod 444 "$K/secrets/k"; bc "${kenv[@]}"
check "a key readable by others (0444) is refused" '[ $rc = 1 ] && grep -q "root:root 0400" <<<"$out"'
chmod 400 "$K/secrets/k"; bc CLI_HOMES_KEY="$K/secrets/k" CLI_HOMES_ROOT_UID=0 CLI_HOMES_ROOT_GID=0
check "a key not owned by root is refused" '[ $rc = 1 ]'
# settings problems fail closed
rm -f "$B/config.json"; bc
check "no settings file: refused unless the operator says no backup plugin runs" '[ $rc = 1 ] && grep -q "CLI_HOMES_NO_APPDATA_BACKUP" <<<"$out"'
bc CLI_HOMES_NO_APPDATA_BACKUP=1
check "and passes when told so" '[ $rc = 0 ]'
printf '{broken' >"$B/config.json"; bc
check "unreadable settings are refused" '[ $rc = 1 ]'
conf "$HOMES" "$LIVE_INCL"; bc CLI_HOMES_JQ=/nonexistent/jq
check "without jq it refuses rather than guess" '[ $rc = 1 ] && grep -q "jq is needed" <<<"$out"'
jq -n --arg e "$HOMES" '{globalExclusions:[$e], includeFiles:["/mnt/docker/noevia-secrets"]}' >"$B/config.json"; bc
check "array-shaped settings are read too (an extra path holding the key is refused)" '[ $rc = 1 ] && grep -q "inside the backed-up" <<<"$out"'
# create and open run the check before they touch anything (T2 F7)
rm -f "$L/cli-homes.img" "$L/key"; : >"$log"; conf "nothing" "$LIVE_INCL"
run "${lenv[@]}" CLI_HOMES_BACKUP_CONFIG="$B/config.json" bash "$CHS" create
check "create refuses before making a key or an image while the homes are not excluded" '[ $rc = 1 ] && [ ! -e "$L/key" ] && [ ! -e "$L/cli-homes.img" ] && [ ! -s "$log" ]'
printf existing >"$L/cli-homes.img"; printf k >"$L/key"; chmod 400 "$L/key"; : >"$log"
run "${lenv[@]}" CLI_HOMES_BACKUP_CONFIG="$B/config.json" bash "$CHS" open
check "open refuses before unlocking while the homes are not excluded (Docker would restart the runner on the mount)" '[ $rc = 1 ] && grep -q "global exclusions" <<<"$out" && ! grep -q "cryptsetup open" "$log"'
rm -f "$L/cli-homes.img" "$L/key"
grep -n 'backup-check' "$repo/deploy/cli-runner/release-hooks.sh" >"$B/hooks" || true
check "release-hooks.sh start runs backup-check before cli-homes.sh open" '[ -s "$B/hooks" ] && awk "/backup-check/{b=NR} /cli-homes.sh\" open/{o=NR} END{exit !(b && o && b<o)}" "$repo/deploy/cli-runner/release-hooks.sh"'
# the kit's snapshot runs the host's check once the homes exist (T2 F7)
S=$work/kitsnap; mkdir -p "$S"; printf x >"$S/img"; printf '#!/bin/bash\necho fake-check; exit %s\n' 0 >"$S/ok.sh"; printf '#!/bin/bash\necho fake-check; exit 1\n' >"$S/bad.sh"
run env CLI_HOMES_IMG="$S/img" CLI_HOMES_MNT="$S/mnt" CLI_HOMES_KEY="$S/key" CLI_HOMES_TOOL="$S/ok.sh" bash "$CH" snapshot "$S/snap"
check "kit snapshot with the homes present and the host check passing: snapshot written" '[ $rc = 0 ] && grep -q fake-check <<<"$out" && [ -s "$S/snap" ]'
run env CLI_HOMES_IMG="$S/img" CLI_HOMES_MNT="$S/mnt" CLI_HOMES_KEY="$S/key" CLI_HOMES_TOOL="$S/bad.sh" bash "$CH" snapshot "$S/snap2"
check "kit snapshot refuses when the host check refuses (the cutover stops)" '[ $rc = 1 ] && grep -q "cli_homes_backup=REFUSED" <<<"$out"'
run env CLI_HOMES_IMG="$S/img" CLI_HOMES_MNT="$S/mnt" CLI_HOMES_KEY="$S/key" CLI_HOMES_TOOL="$S/none.sh" bash "$CH" snapshot "$S/snap3"
check "kit snapshot refuses when the homes exist but the host has no check tool" '[ $rc = 1 ]'
run env CLI_HOMES_IMG="$S/noimg" CLI_HOMES_MNT="$S/mnt" CLI_HOMES_KEY="$S/key" CLI_HOMES_TOOL="$S/bad.sh" bash "$CH" snapshot "$S/snap4"
check "kit snapshot without homes on the host does not ask the check (profile off)" '[ $rc = 0 ] && ! grep -q fake-check <<<"$out"'
# the Appdata Backup pre-run script (T2 F7)
PR="$repo/deploy/cli-runner/backup-prerun.sh"; P=$work/prerun; mkdir -p "$P"; : >"$P/compose.log"
printf '#!/bin/bash\necho "$*" >>"%s"\n' "$P/compose.log" >"$P/compose"; chmod +x "$P/compose"
penv=(env "${lenv[@]:1}" CLI_HOMES_BACKUP_CONFIG="$B/config.json" CLI_RUNNER_COMPOSE="$P/compose")
run "${penv[@]}" bash "$PR"
check "pre-run: no homes image on the host, the backup runs (exit 0, nothing stopped)" '[ $rc = 0 ] && [ ! -s "$P/compose.log" ]'
printf existing >"$L/cli-homes.img"; conf "nothing" "$LIVE_INCL"; run "${penv[@]}" bash "$PR"
check "pre-run: a refused check stops cli-egress and cli-runner, locks the homes and aborts the backup (exit 1)" '[ $rc = 1 ] && grep -q "stop cli-egress cli-runner" "$P/compose.log"'
: >"$P/compose.log"; conf "$L/mnt" "$LIVE_INCL"; run "${penv[@]}" bash "$PR"
check "pre-run: a passing check lets the backup run and stops nothing" '[ $rc = 0 ] && [ ! -s "$P/compose.log" ]'
# T2 #3949 R2-2: the plugin runs it from its own directory with no Compose setting, so the compose stop fails there:
# the containers are stopped by name and the homes closed anyway, and it says when they are still mounted.
mkdir -p "$P/bin"; : >"$P/docker.log"
printf '#!/bin/bash\necho "$*" >>"%s"\ncase "$1" in compose) echo "no such file compose.yaml" >&2; exit 1 ;; ps) [[ " $* " == *" -q "* ]] && printf "id1\\nid2\\n" ;; esac\nexit 0\n' "$P/docker.log" >"$P/bin/docker"; chmod +x "$P/bin/docker"
conf "nothing" "$LIVE_INCL"; : >"$log"
run env -C / PATH="$P/bin:$PATH" "${lenv[@]:1}" CLI_HOMES_DOCKER="$P/bin/docker" CLI_HOMES_BACKUP_CONFIG="$B/config.json" bash "$PR"
check "pre-run from / with no Compose setting: the containers are stopped by name, the homes closed, exit 1" \
  '[ $rc = 1 ] && grep -q "stop -t 10 id1 id2" "$P/docker.log" && grep -q "stopping the containers by name" <<<"$out"'
printf '#!/bin/bash\nexit 0\n' >"$P/bin/mounted"; printf '#!/bin/bash\nexit 1\n' >"$P/bin/stuck"; chmod +x "$P/bin/mounted" "$P/bin/stuck"
printf '#!/bin/bash\necho "$*" >>"%s"\n' "$P/notify.log" >"$P/bin/notify"; chmod +x "$P/bin/notify"; : >"$P/notify.log"
run env -C / PATH="$P/bin:$PATH" "${lenv[@]:1}" CLI_HOMES_DOCKER="$P/bin/docker" CLI_HOMES_BACKUP_CONFIG="$B/config.json" CLI_HOMES_MOUNTPOINT="$P/bin/mounted" \
  CLI_HOMES_UMOUNT="$P/bin/stuck" CLI_HOOKS_NOTIFY="$P/bin/notify" bash "$PR"
check "pre-run: homes still mounted after every try: exit 2 and an alert" '[ $rc = 2 ] && grep -q "STILL OPEN" <<<"$out" && grep -q -- "-i alert" "$P/notify.log"'
# A mount that refuses a normal umount is detached lazily as the last resort: the backup then sees an empty directory.
: >"$P/mounted.state"; : >"$P/umount.log"; : >"$P/notify.log"
printf '#!/bin/bash\n[ -e "%s" ]\n' "$P/mounted.state" >"$P/bin/mp-state"
printf '#!/bin/bash\necho "$*" >>"%s"\nif [ "$1" = -l ]; then rm -f "%s"; exit 0; fi\nexit 1\n' "$P/umount.log" "$P/mounted.state" >"$P/bin/umount-lazy-only"
chmod +x "$P/bin/mp-state" "$P/bin/umount-lazy-only"
run env -C / PATH="$P/bin:$PATH" "${lenv[@]:1}" CLI_HOMES_DOCKER="$P/bin/docker" CLI_HOMES_BACKUP_CONFIG="$B/config.json" CLI_HOMES_MOUNTPOINT="$P/bin/mp-state" \
  CLI_HOMES_UMOUNT="$P/bin/umount-lazy-only" CLI_HOOKS_NOTIFY="$P/bin/notify" bash "$PR"
check "pre-run: a stuck mount is detached lazily (umount -l), so the backup sees an empty dir; still exit 2 and an alert" \
  '[ $rc = 2 ] && grep -q "^-l " "$P/umount.log" && [ ! -e "$P/mounted.state" ] && grep -q "detached lazily" <<<"$out" && grep -q -- "-i alert" "$P/notify.log"'
# Detached lazily, but whatever holds the mount still holds the mapping: a deferred close is asked for, and the alert
# says the mapping is still open.
: >"$P/mounted.state"; : >"$P/umount.log"; : >"$P/notify.log"; : >"$P/crypt.log"
printf '#!/bin/bash\necho "$*" >>"%s"\nexit 0\n' "$P/crypt.log" >"$P/bin/crypt-held"; chmod +x "$P/bin/crypt-held"
run env -C / PATH="$P/bin:$PATH" "${lenv[@]:1}" CLI_HOMES_DOCKER="$P/bin/docker" CLI_HOMES_BACKUP_CONFIG="$B/config.json" CLI_HOMES_MOUNTPOINT="$P/bin/mp-state" \
  CLI_HOMES_UMOUNT="$P/bin/umount-lazy-only" CLI_HOMES_CRYPTSETUP="$P/bin/crypt-held" CLI_HOOKS_NOTIFY="$P/bin/notify" bash "$PR"
check "pre-run: detached lazily with the mapping still held: a deferred close, exit 2 and an alert saying it is still open" \
  '[ $rc = 2 ] && grep -q "^close --deferred noevia-cli-homes" "$P/crypt.log" && grep -q "detached lazily" <<<"$out" && grep -q "mapping is STILL OPEN" <<<"$out" && grep -q -- "-i alert" "$P/notify.log"'
rm -f "$L/cli-homes.img"

echo "test-cli-homes: $passes passed, $fails failed"
[ "$fails" = 0 ]
