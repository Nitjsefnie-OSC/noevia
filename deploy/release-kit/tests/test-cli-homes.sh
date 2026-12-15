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
export CLI_HOMES_IMG=$H/cli-homes.img CLI_HOMES_MNT=$H/cli-homes CLI_HOMES_KEY=$H/boot/cli-homes.key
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
unset CLI_HOMES_IMG CLI_HOMES_MNT CLI_HOMES_KEY

# ---------------- cli-homes.sh never re-formats, and stays locked without its key ----------------
L=$work/luks; mkdir -p "$L/bin" "$L/mnt"; log=$L/calls
for t in cryptsetup mount umount mkfs mountpoint; do
  # Nothing is open or mounted yet: `cryptsetup status` and `mountpoint` say no.
  printf '#!/usr/bin/env bash\necho "%s $*" >>"%s"\n[ "%s" != mountpoint ] || exit 1\n[ "%s $1" != "cryptsetup status" ] || exit 4\nexit 0\n' "$t" "$log" "$t" "$t" >"$L/bin/$t"; chmod +x "$L/bin/$t"
done
printf '#!/usr/bin/env bash\n[ -f "%s/running" ] && echo cowork-cli-runner-1\nexit 0\n' "$L" >"$L/bin/docker"; chmod +x "$L/bin/docker"
lenv=(env CLI_HOMES_IMG="$L/cli-homes.img" CLI_HOMES_MNT="$L/mnt" CLI_HOMES_KEY="$L/key" CLI_HOMES_CRYPTSETUP="$L/bin/cryptsetup"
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
printf k >"$L/key"; : >"$L/mnt/.noevia-cli-homes"
run "${lenv[@]}" bash "$CHS" open
check "open unlocks and mounts" '[ $rc = 0 ] && grep -q "^cryptsetup open --type luks2 --key-file $L/key $L/cli-homes.img noevia-cli-homes" "$log" && grep -q "^mount -o nodev,nosuid" "$log"'
: >"$L/running"; run "${lenv[@]}" bash "$CHS" close
check "close refuses while cli-runner runs" '[ $rc = 1 ] && grep -q "refused" <<<"$out"'
rm -f "$L/running"; run "${lenv[@]}" bash "$CHS" close
check "close works once it stopped" '[ $rc = 0 ]'
check "no step re-formatted anything" '! grep -qE "luksFormat|^mkfs" "$log"'

# ---------------- backup-check (SEC-1 K1/K3): no backup holds the plaintext homes or the key ----------------
command -v jq >/dev/null || { fails=$((fails+1)); echo "FAIL - jq is needed for the backup-check tests"; }
B=$work/backup; mkdir -p "$B/secrets"
benv=(env CLI_HOMES_IMG=/mnt/docker/appdata/cowork/cli-homes.img CLI_HOMES_MNT=/mnt/docker/appdata/cowork/cli-homes
  CLI_HOMES_KEY=/mnt/docker/noevia-secrets/cli-homes.key CLI_HOMES_BACKUP_CONFIG="$B/config.json")
conf() { # $1 = globalExclusions, $2 = includeFiles, $3 = flashBackup (CRLF-separated, as the plugin stores them)
  jq -n --arg e "$1" --arg i "$2" --arg f "${3:-yes}" '{flashBackup:$f, globalExclusions:$e, includeFiles:$i}' >"$B/config.json"; }
HOMES=/mnt/docker/appdata/cowork/cli-homes
LIVE_INCL=$'/mnt/docker/appdata/cowork/config\r\n/boot/config/plugins/compose.manager/projects/Cowork\r\n/boot/config/plugins/appdata.backup/config.json'
conf $'/mnt/docker/appdata/cowork/config/hermes-dashboard.token\r\n/mnt/docker/appdata/cowork/config/n8n-api.env' "$LIVE_INCL"
run "${benv[@]}" bash "$CHS" backup-check
check "backup-check refuses the live settings: the plaintext mount point is not excluded" '[ $rc = 1 ] && grep -q "global exclusions" <<<"$out"'
conf $'/mnt/docker/appdata/cowork/config/n8n-api.env\r\n'"$HOMES" "$LIVE_INCL"
run "${benv[@]}" bash "$CHS" backup-check
check "with the mount point excluded (CRLF list) and the key off flash and appdata, it passes" '[ $rc = 0 ] && grep -qx "cli-homes: backup_check=ok" <<<"$out"'
conf "$HOMES/" "$LIVE_INCL"; run "${benv[@]}" bash "$CHS" backup-check
check "a trailing slash on the exclusion still counts" '[ $rc = 0 ]'
conf "/mnt/docker/appdata/cowork" "$LIVE_INCL"; run "${benv[@]}" bash "$CHS" backup-check
check "an excluded parent of the mount point counts" '[ $rc = 0 ]'
conf "$HOMES-old" "$LIVE_INCL"; run "${benv[@]}" bash "$CHS" backup-check
check "a look-alike exclusion ($HOMES-old) does not count" '[ $rc = 1 ]'
for key in /boot/config/noevia/cli-homes.key /mnt/docker/appdata/cowork/config/cli-homes.key /mnt/user/appdata/k; do
  conf "$HOMES" "$LIVE_INCL"; run "${benv[@]}" CLI_HOMES_KEY="$key" bash "$CHS" backup-check
  check "a key at $key (flash or appdata) is refused" '[ $rc = 1 ] && grep -q "which a backup covers" <<<"$out"'
done
conf "$HOMES" "$LIVE_INCL"$'\r\n/mnt/docker/noevia-secrets'; run "${benv[@]}" bash "$CHS" backup-check
check "an extra backed-up path holding the key is refused" '[ $rc = 1 ] && grep -q "inside the backed-up extra path" <<<"$out"'
conf "$HOMES" "$LIVE_INCL"$'\r\n/mnt/docker/appdata/cowork/cli-homes.img'; run "${benv[@]}" bash "$CHS" backup-check
check "the image as an extra file is refused (it is never backed up)" '[ $rc = 1 ]'
conf "$HOMES" "$LIVE_INCL"$'\r\n'"$HOMES/20001"; run "${benv[@]}" bash "$CHS" backup-check
check "an extra path inside the homes is refused" '[ $rc = 1 ] && grep -q "inside the homes" <<<"$out"'
conf "$HOMES" "$LIVE_INCL"$'\r\n/mnt/docker'; run "${benv[@]}" bash "$CHS" backup-check
check "an extra path holding the whole pool (homes and key) is refused" '[ $rc = 1 ]'
rm -f "$B/config.json"; run "${benv[@]}" bash "$CHS" backup-check
check "no settings file: refused unless the operator says no backup plugin runs" '[ $rc = 1 ] && grep -q "CLI_HOMES_NO_APPDATA_BACKUP" <<<"$out"'
run "${benv[@]}" CLI_HOMES_NO_APPDATA_BACKUP=1 bash "$CHS" backup-check
check "and passes when told so" '[ $rc = 0 ]'
printf '{broken' >"$B/config.json"; run "${benv[@]}" bash "$CHS" backup-check
check "unreadable settings are refused" '[ $rc = 1 ]'
conf "$HOMES" "$LIVE_INCL"; run "${benv[@]}" CLI_HOMES_JQ=/nonexistent/jq bash "$CHS" backup-check
check "without jq it refuses rather than guess" '[ $rc = 1 ] && grep -q "jq is needed" <<<"$out"'
# create runs the check before it makes anything
rm -f "$L/cli-homes.img" "$L/key"; : >"$log"; conf "nothing" "$LIVE_INCL"
run "${lenv[@]}" CLI_HOMES_BACKUP_CONFIG="$B/config.json" bash "$CHS" create
check "create refuses before making a key or an image while the homes are not excluded" '[ $rc = 1 ] && [ ! -e "$L/key" ] && [ ! -e "$L/cli-homes.img" ] && [ ! -s "$log" ]'
# release-hooks start checks before it unlocks
grep -n 'backup-check' "$repo/deploy/cli-runner/release-hooks.sh" >"$B/hooks" || true
check "release-hooks.sh start runs backup-check before cli-homes.sh open" '[ -s "$B/hooks" ] && awk "/backup-check/{b=NR} /cli-homes.sh\" open/{o=NR} END{exit !(b && o && b<o)}" "$repo/deploy/cli-runner/release-hooks.sh"'

echo "test-cli-homes: $passes passed, $fails failed"
[ "$fails" = 0 ]
