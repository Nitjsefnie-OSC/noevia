#!/usr/bin/env bash
# Tests the noevia#3586 backup encryption (deploy/backups/*.sh, deploy/release-kit/seal-backup.sh, seal-render.py) on
# synthetic data in a temporary directory: plugin-shaped Appdata Backup sets, a borg stub, a notify stub, throwaway
# post-quantum identities (tests/crypt-fixture.sh; /dev/shm when writable, removed at exit). No host, no real key.
# Needs age v1.3.x (AGE_BIN_DIR or PATH). AGE_TARBALL=<age-v1.3.2-linux-amd64.tar.gz> adds the installer cases.
set -u; umask 027   # the plugin writes 0640 files and 0750 folders
here="$(cd -- "$(dirname -- "$0")" && pwd)"; bk="$(dirname "$here")"; kit="$(dirname "$bk")/release-kit"
work="$(mktemp -d "${TMPDIR:-/tmp}/crypt-test.XXXXXX")"
. "$here/crypt-fixture.sh"
trap 'crypt_fixture_cleanup; chmod -R u+rwX "${work:?}" 2>/dev/null; rm -rf -- "${work:?}"' EXIT
fails=0; passes=0; skips=0
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; printf '%s\n' "${out:-}" | sed 's/^/    | /' | tail -25; fi; }
skip() { skips=$((skips+1)); echo "skip - $1"; }
run() { out=$("$@" 2>&1); rc=$?; }
del() { local p; for p in "$@"; do [ -n "$p" ] && [ "$p" != / ] && rm -rf -- "${p:?}"; done; }
crypt_fixture_tools || { echo "test-backup-crypt: age not found"; exit 1; }
export TMPDIR="$work/tmp"; mkdir -p "$TMPDIR"
# Pin the migrate clock to 12:00Z (outside the 07:20-09:30Z window) so CI at any hour is stable; the window cases below pin their own.
export CRYPT_TEST=1 CRYPT_FAKE_NOW=1796990400
MARK=qa-plaintext-marker-never-on-disk-unencrypted
SET1=ab_20261208_041000; SET2=ab_20261209_041000

# env_ <name> [delete]: a fresh fixture in $work/<name>: D (dir), R (backup root), ST (state), H (the hook scripts as
# installed: a copy, like /mnt/docker/appdata/media-stack-maintenance/backup-crypt).
env_() {
  D=$work/$1; crypt_fixture "$D" "${2:-1}" || exit 1; R=$D/backups; ST=$D/state; H=$D/hooks; mkdir -p "$H"
  cp "$bk"/*.sh "$H/"
}
lib() { ( . "$bk/encrypt-lib.sh"; crypt_load_conf || { echo "conf:$CRYPT_WHY"; exit 9; }; "$@" ); }
# libx <snippet> [args]: runs the snippet with encrypt-lib.sh loaded ($1.. are the args).
libx() { local s=$1; shift; ( . "$bk/encrypt-lib.sh"; crypt_load_conf || { echo "conf:$CRYPT_WHY"; exit 9; }; eval "$s" ); }
# mkset <name> [big bytes]: a plugin-shaped set (0700): container archives, the flash zip, extra files, the
# container XML, the plugin's debug log. Every plain file carries $MARK.
mkset() {
  local s=$R/$1 big=${2:-300000}
  mkdir -m 700 "$s"
  for c in radarr noevia-web cowork-diary-1; do { echo "$MARK $c"; head -c 70000 /dev/urandom; } >"$s/$c.tar.zst"; done
  { echo "$MARK jellyfin"; head -c "$big" /dev/urandom; } >"$s/jellyfin.tar.zst"
  { echo "$MARK flash"; head -c 5000 /dev/urandom; } >"$s/flashhost-flash-backup.zip"
  echo "$MARK <Container><Env>QA_PASSWORD=x</Env></Container>" >"$s/my-radarr.xml"
  { echo "$MARK extra"; head -c 3000 /dev/urandom; } >"$s/extra_files.tar.zst"
  echo "$MARK debug log" >"$s/backup.debug.log"
}
# finish <name>: what the plugin writes at the end: backup.log, config.json, checksums.sha256 over every file (plain names).
finish() {
  local s=$R/$1; echo "[$1] backup done" >"$s/backup.log"; echo '{"destination":"/mnt/disk3/noevia-backups"}' >"$s/config.json"
  (cd "$s" && for f in *; do [ "$f" = checksums.sha256 ] || sha256sum "$f"; done >checksums.sha256)
}
plainleft() { (cd "$R/$1" && ls -1A | grep -vE '\.age$|^(backup\.log|checksums\.sha256|checksums\.plain\.sha256|config\.json|encrypt\.log)$' | tr '\n' ' '); }
# decall <set> <identity>: decrypt every .age of the set into $work/dec-<set>-<id>, then check checksums.plain.sha256 there.
decall() { local s=$R/$1 o=$work/dec-$1-$(basename "$2"); del "$o"; mkdir -p "$o"
  for f in "$s"/*.age; do "$FIX_AGE" -d -i "$2" -o "$o/$(basename "${f%.age}")" "$f" || return 1; done
  (cd "$o" && sha256sum -c --quiet "$s/checksums.plain.sha256"); }
nolog_leak() { ! grep -rlaF "$MARK" "$ST" | grep . && ! grep -rla "AGE-SECRET-KEY" "$ST" "$R" "$D"/*.log 2>/dev/null | grep . ; }

# ================= encrypt-lib.sh =================
env_ u1
run lib crypt_preflight; check "preflight passes the fixture (pinned age, 2 pinned pq recipients)" '[ $rc = 0 ]'
for n in 0 1 65535 65536 65537 200000; do
  head -c "$n" /dev/urandom >"$D/f$n"; touch -d '2026-12-01 00:00:00' "$D/f$n"; h0=$(sha256sum <"$D/f$n" | cut -c1-64)
  run libx 'crypt_file "$1" "$2"; r=$?; echo "rc=$r done=$CRYPT_DONE del=$CRYPT_DELETED why=$CRYPT_WHY"' "$D/f$n" "$D/enc.log"
  sz=$(stat -c %s "$D/f$n.age" 2>/dev/null || echo 0); hl=$(lib crypt_hdr_len "$D/f$n.age"); exp=$(lib crypt_expected_size "$n" "${hl:-0}")
  check "crypt_file $n bytes: encrypted, plaintext deleted (DELETE=1), size = header+16+n+16*chunks" \
    'grep -q "rc=0 done=encrypted del=1" <<<"$out" && [ ! -e "$D/f$n" ] && [ "$sz" = "$exp" ] && [ -z "$(ls -A "$D" | grep "age.part")" ]'
  check "  ... both recipients decrypt it to the same bytes, the record names the plaintext hash" \
    '[ "$("$FIX_AGE" -d -i "$FIX_ID1" "$D/f$n.age" | sha256sum | cut -c1-64)" = "$h0" ] && [ "$("$FIX_AGE" -d -i "$FIX_ID2" "$D/f$n.age" | sha256sum | cut -c1-64)" = "$h0" ] && grep -q " ok f$n plain_size=$n .*plain_sha=$h0 " "$D/enc.log"'
done
# 2026-12-10: the backup host's tail failed on `tail -c +N` reading stdin and the installer self-test stopped. A shim that
# fails on any `tail -c` (and on `tail` options of the +N kind) stands in for that host: the header length must still be right.
mkdir -p "$D/shim"; printf '#!/bin/sh\ncase "$*" in *-c*|*--bytes*) echo "tail: invalid option on this host" >&2; exit 1;; esac\nexec /usr/bin/tail "$@"\n' >"$D/shim/tail"; chmod +x "$D/shim/tail"
[ -x /usr/bin/tail ] || sed -i 's#/usr/bin/tail#/bin/tail#' "$D/shim/tail"
hl_norm=$(lib crypt_hdr_len "$D/f65537.age"); hl_shim=$(PATH="$D/shim:$PATH" lib crypt_hdr_len "$D/f65537.age")
check "crypt_hdr_len reading a pipe never calls tail -c (a tail that rejects it still gives the same header length)" '[ -n "$hl_norm" ] && [ "$hl_norm" = "$hl_shim" ] && ! grep -nE "tail +(-c|--bytes)" "$bk/encrypt-lib.sh" | grep -v "^[0-9]*: *#"'
run "$FIX_AGE" -d -i "$FIX_ID3" -o "$D/wrong.out" "$D/f1.age"
check "a wrong identity cannot decrypt (loud: age exits non-zero, writes nothing)" '[ $rc != 0 ] && [ ! -s "$D/wrong.out" ]'
check "every ciphertext has one mlkem768x25519 stanza per recipient and nothing classic" '[ "$(head -c 20000 "$D/f1.age" | grep -ac "^-> mlkem768x25519 ")" = 2 ] && ! head -c 20000 "$D/f1.age" | grep -aq "^-> X25519 "'
check "temporary hash files and fifos live only in STATE and are gone afterwards" '[ -z "$(ls -A "$TMPDIR")" ] && [ -z "$(ls -A "$ST" | grep -E "^\.(hp|hc|fifo)\.")" ]'

# DELETE=0 keeps the plaintext; a later DELETE=1 run re-verifies the existing .age against its record, then deletes.
env_ u2 0; echo "$MARK" >"$D/k"; head -c 100000 /dev/urandom >>"$D/k"
run libx 'crypt_file "$1" "$2"; echo "rc=$? done=$CRYPT_DONE del=$CRYPT_DELETED"' "$D/k" "$D/enc.log"
check "DELETE=0: the .age is written and verified, the plaintext stays" 'grep -q "rc=0 done=encrypted del=0" <<<"$out" && [ -f "$D/k" ] && [ -f "$D/k.age" ]'
sed -i 's/^DELETE=0/DELETE=1/' "$D/crypt.conf"
run libx 'crypt_file "$1" "$2"; echo "rc=$? done=$CRYPT_DONE del=$CRYPT_DELETED"' "$D/k" "$D/enc.log"
check "DELETE=1 later: the existing .age passes its record again, then the plaintext goes" 'grep -q "rc=0 done=verified_existing del=1" <<<"$out" && [ ! -e "$D/k" ] && grep -q " deleted k$" "$D/enc.log"'
echo "$MARK" >"$D/k2"; cp "$D/k.age" "$D/k2.age"
run libx 'crypt_file "$1" "$2"; echo "rc=$? done=$CRYPT_DONE"' "$D/k2" "$D/enc.log"
check "an existing .age without a matching record is never trusted: encrypted again" 'grep -q "rc=0 done=encrypted" <<<"$out" && grep -q " redo k2 " "$D/enc.log" && [ "$("$FIX_AGE" -d -i "$FIX_ID1" "$D/k2.age")" = "$MARK" ]'

# Failing encryptions keep the plaintext, leave no partial, and name the reason.
env_ u3; export REAL_AGE=$FIX_AGE
fake() { printf '#!/bin/bash\n%s\n' "$1" >"$D/bin/age"; chmod 755 "$D/bin/age"; crypt_fixture_pin "$D"; }
failcase() { echo "$MARK" >"$D/p"; head -c 80000 /dev/urandom >>"$D/p"; touch -d '2026-12-01 00:00:00' "$D/p"; ph=$(sha256sum <"$D/p")
  run libx 'crypt_file "$1" "$2"; echo "rc=$? why=$CRYPT_WHY"' "$D/p" "$D/enc.log"
  check "$1" "grep -q 'rc=1 why=$2' <<<\"\$out\" && [ \"\$(sha256sum <\"$D/p\")\" = \"\$ph\" ] && [ ! -e \"$D/p.age\" ] && [ -z \"\$(ls -A \"$D\" | grep age.part)\" ]"; }
fake 'cat >/dev/null; exit 1';                                   failcase "age exits 1: pipeline failure, plaintext kept" pipeline_exit
fake '"$REAL_AGE" "$@" | head -c -1';                            failcase "one byte short: size mismatch, plaintext kept" size_mismatch
fake '"$REAL_AGE" "$@" >/dev/null; head -c 90000 /dev/urandom'; failcase "garbage instead of age: bad header, plaintext kept" bad_header
fake 'r=$(grep ^age1 "$3" | head -1); "$REAL_AGE" -e -r "$r"';    failcase "only one stanza for two recipients: bad header (strict count)" bad_header
fake '"$REAL_AGE" "$@"; touch -d "2020-01-01" "$PLAINFILE"'
export PLAINFILE=$D/p; failcase "the plaintext changed while it was read: plaintext kept" plaintext_changed_while_read; unset PLAINFILE
cp "$FIX_AGE" "$D/bin/age"; crypt_fixture_pin "$D"

# preflight refusals (each is loud in the hooks below)
env_ u4
pf() { run libx 'crypt_preflight; echo "rc=$? why=$CRYPT_WHY"'; check "preflight refuses: $1" "grep -q 'rc=1 why=$2' <<<\"\$out\""; }
mv "$D/bin/age" "$D/bin/age.x"; pf "age binary missing" age_binary_missing; mv "$D/bin/age.x" "$D/bin/age"
echo '# x' >>"$D/bin/age"; pf "age binary changed after it was pinned" age_binary_hash_changed; cp "$FIX_AGE" "$D/bin/age"
echo '# a comment' >>"$D/recipients.txt"; pf "recipients changed after they were pinned" recipients_hash_changed
: >"$D/recipients.txt"; crypt_fixture_pin "$D"; pf "recipients file empty" recipients_missing_or_empty
cat "$FIX_ID1" >"$D/recipients.txt"; crypt_fixture_pin "$D"; pf "a PRIVATE key in the recipients file" recipients_file_holds_a_private_key
{ "$FIX_KEYGEN" -y "$FIX_ID1"; echo age1qyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqs3290gq; } >"$D/recipients.txt"; crypt_fixture_pin "$D"; pf "a classic (non-pq) recipient" recipients_file_has_a_line_that_is_not_age1pq1
"$FIX_KEYGEN" -y "$FIX_ID1" >"$D/recipients.txt"; crypt_fixture_pin "$D"; pf "fewer than MIN_RECIPIENTS (2)" too_few_recipients
sed -i 's/^AGE_SHA256=.*/AGE_SHA256=/' "$D/crypt.conf"; pf "no age pin" age_pin_unset
cfg() { printf '%s\n' "$1" >"$D/bad.conf"; run bash -c '. "$1/encrypt-lib.sh"; crypt_load_conf "$2"; echo "rc=$? why=$CRYPT_WHY"' _ "$bk" "$D/bad.conf"; check "crypt.conf refuses $2" "grep -q 'rc=1 why=$3' <<<\"\$out\""; }
cfg 'FOO=1' "an unknown key" conf_unknown_key
cfg $'DELETE=1\nDELETE=0' "a repeated key" conf_repeated_key
cfg 'BORG=$(id)' "a value with shell characters (never sourced)" conf_bad_line
cfg 'DELETE=2' "DELETE other than 0/1" conf_delete_not_0_or_1

# ================= the plugin hooks, one night =================
env_ n1; echo SMALL_MAX=200000 >>"$D/crypt.conf"
run bash "$H/backup-crypt-prerun.sh" pre-run "$R/$SET1"
check "pre-run records the planned set and exits 0" '[ $rc = 0 ] && grep -q " $R/$SET1$" "$ST/current-set"'
mkset "$SET1"
for c in radarr noevia-web cowork-diary-1 jellyfin; do run bash "$H/backup-crypt-container.sh" post-container "$c"; [ $rc = 0 ] || break; done
check "post-container encrypts each small archive right after its container (plaintext gone), exits 0" '[ $rc = 0 ] && [ -f "$R/$SET1/radarr.tar.zst.age" ] && [ ! -e "$R/$SET1/radarr.tar.zst" ] && [ -f "$R/$SET1/cowork-diary-1.tar.zst.age" ]'
check "post-container leaves an archive over SMALL_MAX to the post-run wrapper" '[ -f "$R/$SET1/jellyfin.tar.zst" ] && [ ! -e "$R/$SET1/jellyfin.tar.zst.age" ]'
run bash "$H/backup-crypt-container.sh" post-container unknown-app
check "post-container for a container without an archive does nothing, exit 0" '[ $rc = 0 ] && grep -q "no archive" <<<"$out"'
run bash "$H/backup-crypt-container.sh" post-container '../../x'
check "post-container refuses an unusable name, exit 0" '[ $rc = 0 ] && grep -q "name not usable" <<<"$out"'
finish "$SET1"
run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true
check "post-run ends by running the borg script with exactly the plugin's arguments" '[ "$(cat "$D/borg.args")" = "post-run $R/$SET1 true" ]'
check "post-run: nothing plain is left but the plugin's lists/logs and ours" '[ -z "$(plainleft "$SET1")" ] && [ -f "$R/$SET1/jellyfin.tar.zst.age" ] && [ -f "$R/$SET1/flashhost-flash-backup.zip.age" ] && [ -f "$R/$SET1/my-radarr.xml.age" ] && [ -f "$R/$SET1/backup.debug.log.age" ]'
check "the plugin's checksums.sha256 still verifies (rewritten for the .age names)" '(cd "$R/$SET1" && sha256sum -c --quiet checksums.sha256) && grep -q " jellyfin.tar.zst.age$" "$R/$SET1/checksums.sha256" && ! grep -q " jellyfin.tar.zst$" "$R/$SET1/checksums.sha256"'
check "the owner decrypts every file (either key) and checksums.plain.sha256 matches" 'decall "$SET1" "$FIX_ID1" && decall "$SET1" "$FIX_ID2"'
check "the flash zip decrypts to the same bytes" '[ "$(head -n1 "$work/dec-$SET1-id2.txt/flashhost-flash-backup.zip")" = "$MARK flash" ]'
check "last-sweep records this set as done; scanner clean; no alert" 'grep -q " set=$SET1 sweep=done encrypted=7 failed=0 scan_rc=0 " "$ST/last-sweep" && [ ! -e "$D/notify.log" ] && [ ! -e "$ST/ENCRYPT-FAILED" ]'
check "no plaintext marker and no private key in any log or state file" 'nolog_leak'
run bash "$H/backup-crypt-scan.sh"; check "scan: ok, exit 0" '[ $rc = 0 ] && grep -q "^scan=ok folders=1 " <<<"$out"'

# the scanner as a tripwire
cp -a "$R/$SET1" "$R/$SET2"; echo "$MARK" >"$R/$SET2/leaked.tar"
run bash "$H/backup-crypt-scan.sh" --loud
check "scan: a planted plaintext is a problem, exit 1, loud (marker + alert), no content in the alert" '[ $rc = 1 ] && grep -q "^problem $SET2/leaked.tar plaintext" <<<"$out" && [ -s "$ST/SECURITY-SCAN-FAILED" ] && grep -q "SECURITY: backup scan FAILED" "$D/notify.log" && ! grep -qF "$MARK" "$D/notify.log"'
del "$R/$SET2/leaked.tar"; mkdir "$R/$SET2/sub"; ln -s /etc/hostname "$R/$SET2/link"; : >"$R/$SET2/.x.age.part"; printf 'not age\n' >"$R/$SET2/bad.age"; chmod 644 "$R/$SET2/checksums.sha256"; echo "$MARK" >"$R/loose.txt"
run bash "$H/backup-crypt-scan.sh"
check "scan: subdirectory, symlink, partial, bad header, world-readable file, loose file all named" '[ $rc = 1 ] && grep -q "$SET2/sub subdirectory" <<<"$out" && grep -q "$SET2/link symlink" <<<"$out" && grep -q "$SET2/.x.age.part partial" <<<"$out" && grep -q "$SET2/bad.age not_a_valid_age_file" <<<"$out" && grep -q "$SET2/checksums.sha256 group_or_others_can_access_the_file" <<<"$out" && grep -q "loose.txt loose_file_in_backup_root" <<<"$out"'
del "$R/$SET2" "$R/loose.txt"; : >"$TMPDIR/.hp.qa"; run bash "$H/backup-crypt-scan.sh"
check "scan: a hash temp file outside STATE is a problem" '[ $rc = 1 ] && grep -q "temp_file_outside_state" <<<"$out"'; del "$TMPDIR/.hp.qa"
mkdir -m 700 "$R/release_old"; echo "$MARK" >"$R/release_old/.env"; echo release_old >"$ST/baseline.txt"
run bash "$H/backup-crypt-scan.sh"; check "scan: a baseline (pre-cut-over) folder is skipped" '[ $rc = 0 ] && grep -q "baseline_skipped=1" <<<"$out"'
run bash "$H/backup-crypt-scan.sh" --all; check "scan --all: baseline problems are counted, never failing" '[ $rc = 0 ] && grep -q "baseline_problems=2" <<<"$out"'
del "$R/release_old"

# DELETE=0 (the first nights): plaintext stays as a verified pending twin; then DELETE=1 removes it.
env_ k1 0; mkset "$SET1"; finish "$SET1"
run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true
run bash "$H/backup-crypt-scan.sh"
check "DELETE=0: every file has its .age, the plaintext stays, scan counts it as pending (not a problem)" '[ $rc = 0 ] && grep -q "pending_plaintext=10 problems=0" <<<"$out" && [ -f "$R/$SET1/jellyfin.tar.zst" ] && [ -f "$R/$SET1/jellyfin.tar.zst.age" ]'
check "DELETE=0: checksums.sha256 still verifies with both names" '(cd "$R/$SET1" && sha256sum -c --quiet checksums.sha256)'
sed -i 's/^DELETE=0/DELETE=1/' "$D/crypt.conf"; del "$D/borg.args"
run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true; run bash "$H/backup-crypt-scan.sh"
check "then DELETE=1: the next sweep re-verifies and removes the plaintext; scan clean, no pending" '[ $rc = 0 ] && grep -q "pending_plaintext=0 problems=0" <<<"$out" && [ -z "$(plainleft "$SET1")" ] && (cd "$R/$SET1" && sha256sum -c --quiet checksums.sha256)'

# Loud failures: a broken setup keeps the plaintext, alerts, and the borg step still runs.
env_ f1; mkset "$SET1"; mv "$D/bin/age" "$D/bin/age.off"
run bash "$H/backup-crypt-prerun.sh" pre-run "$R/$SET1"
check "pre-run with the age binary missing: alert + ENCRYPT-FAILED, exit 0" '[ $rc = 0 ] && grep -q "Backup encryption NOT ready" "$D/notify.log" && grep -q age_binary_missing "$ST/ENCRYPT-FAILED"'
run bash "$H/backup-crypt-container.sh" post-container radarr
check "post-container with the binary missing: plaintext kept, alert, exit 0" '[ $rc = 0 ] && [ -f "$R/$SET1/radarr.tar.zst" ] && grep -q "Backup NOT encrypted" "$D/notify.log"'
finish "$SET1"; run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true
check "post-run with the binary missing: alert, plaintext kept, borg STILL runs with the same arguments" '[ "$(cat "$D/borg.args")" = "post-run $R/$SET1 true" ] && [ -f "$R/$SET1/jellyfin.tar.zst" ] && [ "$(grep -c age_binary_missing "$ST/ENCRYPT-FAILED")" -ge 3 ]'
mv "$D/bin/age.off" "$D/bin/age"; : >"$D/recipients.txt"; del "$D/borg.args"
run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true
check "post-run with the recipients emptied: alert names it, borg still runs" '[ "$(cat "$D/borg.args")" = "post-run $R/$SET1 true" ] && grep -q recipients_missing_or_empty "$ST/ENCRYPT-FAILED"'
{ echo "# QA"; "$FIX_KEYGEN" -y "$FIX_ID1"; "$FIX_KEYGEN" -y "$FIX_ID2"; } >"$D/recipients.txt"; crypt_fixture_pin "$D"; run bash "$H/backup-crypt-prerun.sh" pre-run "$R/$SET2"
check "an open marker is repeated by every pre-run until a person removes it" 'grep -q "ENCRYPT-FAILED still open" "$D/notify.log"'
run env CRYPT_CONF="$D/none.conf" bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true
check "post-run with crypt.conf unreadable says so (and then execs the default borg path or fails loudly)" 'grep -q "configuration unusable (conf_unreadable)" <<<"$out"'
del "$D/borg.args"; run bash "$H/backup-crypt-postrun.sh" post-run false false
check "post-run for a run that made no set: alert, sweeps the newest sets, borg gets false false" '[ "$(cat "$D/borg.args")" = "post-run false false" ] && grep -q "passed no usable set" "$D/notify.log"'

# kill -9 in the middle of a sweep: plaintext and a partial stay, the next run notices it and finishes.
env_ x1; mkset "$SET1" 3000000; finish "$SET1"
printf '#!/bin/bash\n"%s" "$@" | { head -c 70000; sleep 120; cat; }\n' "$FIX_AGE" >"$D/bin/age"; chmod 755 "$D/bin/age"; crypt_fixture_pin "$D"
setsid bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true >"$D/x.out" 2>&1 & pg=$!
for i in $(seq 1 100); do ls "$R/$SET1"/.*.age.part >/dev/null 2>&1 && break; sleep 0.2; done
sleep 0.5; kill -9 -- -"$pg" 2>/dev/null; wait "$pg" 2>/dev/null; sleep 0.3
part=$(cd "$R/$SET1" && ls -1A | grep '\.age\.part$' | head -1); victim=${part#.}; victim=${victim%.age.part}; victim=${victim%.??????}
check "kill -9 mid-encryption: that file's plaintext is still there, a partial is left, borg did not run" '[ -n "$part" ] && [ -f "$R/$SET1/$victim" ] && [ ! -e "$R/$SET1/$victim.age" ] && [ ! -e "$D/borg.args" ]'
run lib crypt_sweep_stale; check "the sweep record is stale (its process is gone)" '[ $rc = 0 ] && grep -q " $R/$SET1$" <<<"$out"'
run bash "$H/backup-crypt-scan.sh"; check "the scanner sees the partial and the plaintext" '[ $rc = 1 ] && grep -q "partial_ciphertext_left_by_a_stopped_run" <<<"$out" && grep -q "$SET1/$victim plaintext" <<<"$out"'
run bash "$H/backup-crypt-monitor.sh"; check "the monitor alerts: a sweep stopped without finishing" '[ $rc = 1 ] && grep -q "a sweep stopped without finishing ($SET1)" "$D/notify.log"'
cp "$FIX_AGE" "$D/bin/age"; crypt_fixture_pin "$D"; echo SMALL_MAX=200000 >>"$D/crypt.conf"
run bash "$H/backup-crypt-prerun.sh" pre-run "$R/$SET2"
check "the next pre-run raises SWEEP-STOPPED and catches up the small leftovers within its budget" '[ -s "$ST/SWEEP-STOPPED" ] && grep -q "sweep was stopped" "$D/notify.log" && [ ! -e "$R/$SET1/$part" ] && [ -f "$R/$SET1/radarr.tar.zst.age" ]'
check "  ... and names the big leftover it left to the post-run wrapper" 'grep -q "plaintext left in older sets" "$D/notify.log" && [ -f "$R/$SET1/jellyfin.tar.zst" ]'
mkset "$SET2"; finish "$SET2"; run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET2" true
run bash "$H/backup-crypt-scan.sh"
check "the next post-run finishes the stopped set too: both sets clean, borg ran, plain sums verify after decrypt" '[ $rc = 0 ] && [ -z "$(plainleft "$SET1")" ] && [ -z "$(plainleft "$SET2")" ] && [ "$(cat "$D/borg.args")" = "post-run $R/$SET2 true" ] && decall "$SET1" "$FIX_ID1" && (cd "$R/$SET1" && sha256sum -c --quiet checksums.sha256)'
check "no plaintext marker or private key in logs after the kill" 'nolog_leak'

# ================= the monitor =================
env_ m1; mkset "$SET1"; finish "$SET1"; run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true
pins() { (cd / && sha256sum "$D/bin/age" "$D/recipients.txt" "$H/encrypt-lib.sh" "$D/crypt.conf" >"$H/pins.sha256"); }; pins
mkdir -p "$D/fakebin"; printf '#!/bin/bash\ncase "$1" in ps) echo c1; echo c2 ;; inspect) cat "%s/mounts" ;; esac\n' "$D" >"$D/fakebin/docker"; chmod 755 "$D/fakebin/docker"
printf '/noevia-web|/mnt/docker/appdata/cowork,\n/qa-app|/mnt/user/media,\n' >"$D/mounts"
mon() { run env PATH="$D/fakebin:$PATH" bash "$H/backup-crypt-monitor.sh"; }
mon; check "monitor: all fine -> monitor=ok, nothing sent" '[ $rc = 0 ] && grep -qx monitor=ok <<<"$out" && [ ! -e "$D/notify.log" ]'
printf '/noevia-web|/mnt/docker/appdata/cowork,\n/qa-app|/mnt/disk3/noevia-backups/x,/var/run/docker.sock,\n' >"$D/mounts"
mon; check "monitor: a container mounting the backup folder or the Docker socket is an alert" '[ $rc = 1 ] && grep -q "container qa-app mounts /mnt/disk3/noevia-backups/x" "$D/notify.log" && grep -q "container qa-app mounts /var/run/docker.sock" "$D/notify.log"'
mon; check "monitor: the same alert is not repeated within 6 hours" '[ $rc = 1 ] && [ "$(grep -c "check FAILED" "$D/notify.log")" = 1 ]'
echo KNOWN_MOUNTS=qa-app:/mnt/disk3/noevia-backups/x,qa-app:/var/run/docker.sock >>"$D/crypt.conf"; pins
mon; check "monitor: KNOWN_MOUNTS pairs are accepted" '[ $rc = 0 ]'
echo '# changed' >>"$H/encrypt-lib.sh"
mon; check "monitor: a changed hook script is a pin alert" '[ $rc = 1 ] && grep -q "pinned file changed or missing: $H/encrypt-lib.sh" "$D/notify.log"'
cp "$bk/encrypt-lib.sh" "$H/"; mkset "$SET2"; finish "$SET2"; touch -d '-20 minutes' "$R/$SET2/backup.log"
mon; check "monitor: a finished set with no recorded sweep (post-run not set) is an alert" '[ $rc = 1 ] && grep -q "set $SET2 finished but its encryption sweep is not recorded" "$D/notify.log"'

# ================= release kit: seal-backup.sh and seal-render.py =================
env_ r1; K=$D/kit; mkdir -p "$K"; cp "$kit/lib.sh" "$kit/check-cli-homes.sh" "$kit/seal-backup.sh" "$bk/encrypt-lib.sh" "$K/"
V40=$(printf '1%.0s' {1..40})
printf 'APPDATA=%s\nRELEASE_KEYS=COWORK_VERSION,DIARY_VERSION\n' "$D/a" >"$K/kit.conf"
printf 'COWORK_VERSION=%s\nQA_TOKEN=%s\nDIARY_VERSION=1.4.2\n' "$V40" "$MARK" >"$D/env"
B=$R/release_1111111_20261208T150000Z; mkdir -m 700 "$B"
run bash "$K/seal-backup.sh" "$B" env "$D/env"
check "seal env: env.sha256 + release-keys.env (release keys only), no .env copy, no value printed" '[ $rc = 0 ] && [ "$(cat "$B/env.sha256")" = "$(sha256sum <"$D/env" | cut -c1-64)" ] && [ "$(cat "$B/release-keys.env")" = "$(printf "COWORK_VERSION=%s\nDIARY_VERSION=1.4.2" "$V40")" ] && [ ! -e "$B/.env" ] && ! grep -rqF "$MARK" "$B" && ! grep -qF "$MARK" <<<"$out"'
printf 'APPDATA=%s\nRELEASE_KEYS=COWORK_VERSION,QA_TOKEN\n' "$D/a" >"$K/kit2.conf"
run env KIT_CONF="$K/kit2.conf" bash "$K/seal-backup.sh" "$B" env "$D/env"
check "seal env refuses a release key whose name looks like a secret" '[ $rc = 1 ] && grep -q "release_key_not_on_the_allow_list:QA_TOKEN" <<<"$out" && ! grep -qF "$MARK" <<<"$out"'
printf 'APPDATA=%s\nRELEASE_KEYS=COWORK_VERSION,QA_NOTE\n' "$D/a" >"$K/kit2.conf"; cp "$D/env" "$D/env2"; echo 'QA_NOTE=two words' >>"$D/env2"
run env KIT_CONF="$K/kit2.conf" bash "$K/seal-backup.sh" "$B" env "$D/env2"
check "seal env refuses a release key that is not on the allow list" '[ $rc = 1 ] && grep -q "release_key_not_on_the_allow_list:QA_NOTE" <<<"$out"'
printf 'APPDATA=%s\nRELEASE_KEYS=COWORK_VERSION\n' "$D/a" >"$K/kit3.conf"; printf 'COWORK_VERSION=hunter2-secret\n' >"$D/env3"
run env KIT_CONF="$K/kit3.conf" bash "$K/seal-backup.sh" "$B" env "$D/env3"
check "seal env refuses an allowed name whose value is not a version or git id, and never prints it" '[ $rc = 1 ] && grep -q "release_key_value_not_a_version_or_git_id:COWORK_VERSION" <<<"$out" && ! grep -q hunter2 <<<"$out"'
run bash "$K/seal-backup.sh" "$B" envcheck "$D/env"; check "seal envcheck: the same .env -> ok" '[ $rc = 0 ]'
run bash "$K/seal-backup.sh" "$B" envcheck "$D/env2"; check "seal envcheck: a changed .env -> refused" '[ $rc = 1 ] && grep -q env_differs_from_env.sha256 <<<"$out"'
for f in web-state.tar.gz diary-state.tar.gz preflight-dir.tar.gz egress-control-dir.tar.gz cowork.db cowork.db-wal index.db base.yml override.yml; do { echo "$MARK $f"; head -c 2000 /dev/urandom; } >"$B/$f"; done
echo qa >"$B/key-before.sha256"; echo qa >"$B/identity-before.txt"; echo qa >"$B/before-web.counts"
run bash "$K/seal-backup.sh" "$B" backup
check "seal backup: archives, databases and compose files -> .age; records stay plain; SHA256SUMS.plain written" '[ $rc = 0 ] && grep -q "encrypted=9 delete=1" <<<"$out" && [ -f "$B/cowork.db-wal.age" ] && [ ! -e "$B/cowork.db" ] && [ -f "$B/key-before.sha256" ] && [ "$(grep -c . "$B/SHA256SUMS.plain")" = 9 ]'
(cd "$B" && sha256sum * >SHA256SUMS); echo "$MARK" >"$B/up-web.out"; echo "$MARK" >"$B/web-failed.log"
run bash "$K/seal-backup.sh" "$B" final
check "seal final: late logs -> .age, recorded in encrypt-final.log; SHA256SUMS still verifies" '[ $rc = 0 ] && [ -f "$B/up-web.out.age" ] && [ ! -e "$B/web-failed.log" ] && grep -q " ok up-web.out " "$B/encrypt-final.log" && (cd "$B" && sha256sum -c --quiet SHA256SUMS)'
run bash "$H/backup-crypt-scan.sh"; check "the scanner accepts the sealed release folder" '[ $rc = 0 ] && grep -q "problems=0" <<<"$out"'
echo "$MARK" >"$B/.env"; run bash "$H/backup-crypt-scan.sh"; check "a plain .env in a release folder is a problem" '[ $rc = 1 ] && grep -q "release_1111111_20261208T150000Z/.env plaintext" <<<"$out"'; del "$B/.env"
mv "$D/bin/age" "$D/bin/age.off"; run bash "$K/seal-backup.sh" "$B" preflight
check "seal preflight fails loudly while the setup is broken (the cutover stops before anything changes)" '[ $rc = 1 ] && grep -q "seal_error=crypt_setup:age_binary_missing" <<<"$out"'
echo "$MARK" >"$B/late.log"; run bash "$K/seal-backup.sh" "$B" final
check "seal final with the setup broken: exit 1, plaintext kept" '[ $rc = 1 ] && [ -f "$B/late.log" ]'
mv "$D/bin/age.off" "$D/bin/age"
# seal-render.py on a synthetic rendered kit carrying the anchors of the PB53 kit
RK=$D/rk; mkdir -p "$RK"; cp "$kit/lib.sh" "$kit/check-cli-homes.sh" "$RK/"; : >"$RK/kit.conf"; REPO=$(dirname "$(dirname "$kit")")
cat >"$RK/cutover.sh" <<'CUT'
#!/bin/bash
rollback() {
  rr=0
  case $rr in 0) echo automatic_rollback=complete;; *) echo automatic_rollback=FAILED;; esac
}
echo "backup start $(date -u +%TZ)"; install -d -m 0700 $B
cp -p $ENV $B/.env; cp -p $BASE $B/base.yml
for t in web-state diary-state preflight-dir egress-control-dir; do gzip -t $B/$t.tar.gz; done
(cd $B && sha256sum * >SHA256SUMS)
cp -p $ENV $ENV.bak.before-$KID
touch $K/.attempted
echo "cutover=verified release=$V"
CUT
printf '#!/bin/bash\nfor f in $B/identity-before.txt $B/egress-control-dir.tar.gz; do [ -s $f ] || exit 1; done\n' >"$RK/post.sh"
run python3 "$kit/seal-render.py" "$RK" --repo "$REPO"
check "seal-render: 6 cutover edits + 1 post.sh edit, both scripts copied, bash -n ok, no .env copy left" '[ $rc = 0 ] && [ "$(grep -c "seal-backup.sh" "$RK/cutover.sh")" = 6 ] && grep -q "egress-control-dir.tar.gz.age; do" "$RK/post.sh" && [ -f "$RK/encrypt-lib.sh" ] && [ -f "$RK/seal-backup.sh" ] && ! grep -qF "cp -p \$ENV \$B/.env" "$RK/cutover.sh"'
check "seal-render: order is gzip tests -> backup seal -> SHA256SUMS; envcheck before .attempted; final after rollback case" 'awk "/gzip -t/{g=NR} /seal-backup.sh .B backup/{s=NR} /SHA256SUMS\\)/{c=NR} /envcheck/{e=NR} /attempted/{a=NR} END{exit !(g<s && s<c && e<a)}" "$RK/cutover.sh" && grep -A1 "automatic_rollback=complete" "$RK/cutover.sh" | grep -q "seal-backup.sh .B final"'
run python3 "$kit/seal-render.py" "$RK" --repo "$REPO"
check "seal-render refuses a kit it already changed" '[ $rc != 0 ] && grep -q "applied before" <<<"$out"'
sed -i '/seal-backup.sh/d; s/touch \$K\/.attempted/touch $K\/.tried/' "$RK/cutover.sh"; printf '#!/bin/bash\nfor f in $B/egress-control-dir.tar.gz; do :; done\n' >"$RK/post.sh"
cp "$RK/cutover.sh" "$RK/c.before"; run python3 "$kit/seal-render.py" "$RK" --repo "$REPO"
check "seal-render refuses (and changes nothing) when an anchor is missing" '[ $rc != 0 ] && grep -q "anchor found 0 times" <<<"$out" && cmp -s "$RK/cutover.sh" "$RK/c.before"'

# ================= installer (needs the pinned age release tarball) =================
if [ -n "${AGE_TARBALL:-}" ] && [ -f "$AGE_TARBALL" ]; then
  inst_env() { I=$work/$1; mkdir -p "$I/boot/config/plugins/appdata.backup" "$I/root/release_old" "$I/bin"; chmod 700 "$I/root"
    printf '#!/bin/bash\n# Start the Management Utility\n/usr/local/sbin/emhttp\n' >"$I/boot/config/go"; echo '{}' >"$I/boot/config/plugins/appdata.backup/config.json"
    printf '#!/bin/bash\necho borg "$@"\n' >"$I/borg.sh"; printf '#!/bin/bash\necho cron-updated >>%s/cron.log\n' "$I" >"$I/update_cron"; chmod 755 "$I/borg.sh" "$I/update_cron"
    { echo '# owner public lines'; "$FIX_KEYGEN" -y "$FIX_ID1"; "$FIX_KEYGEN" -y "$FIX_ID2"; } >"$I/rcpt.txt"; }
  inst() { run env CRYPT_INSTALL_BOOT="$I/boot/config" CRYPT_INSTALL_HOME="$I/home" CRYPT_INSTALL_BIN="$I/bin" CRYPT_INSTALL_ROOT="$I/root" \
    CRYPT_INSTALL_UPDATE_CRON="$I/update_cron" CRYPT_INSTALL_BORG="$I/borg.sh" CRYPT_INSTALL_NO_WINDOW=1 CRYPT_INSTALL_LOCK="$I/lock" CRYPT_INSTALL_NO_LOCK=1 CRYPT_INSTALL_EXTRA_CONF="NOTIFY=$I/notify" "$@"; }
  inst_env i1; snap=$(cd "$I" && find . -printf '%p %s %m\n' | sort | sha256sum)
  inst bash "$bk/install-backup-crypt.sh" install --age-tarball "$AGE_TARBALL" --recipients "$I/rcpt.txt" --dry-run
  check "installer --dry-run: checks pins and recipients, prints every step, changes nothing" '[ $rc = 0 ] && grep -q "tarball+binary pins ok; recipients: 2 public" <<<"$out" && grep -q "^DRY install -m 0755" <<<"$out" && [ "$(cd "$I" && find . -printf "%p %s %m\n" | sort | sha256sum)" = "$snap" ]'
  echo "pre-existing age" >"$I/bin/age"
  inst bash "$bk/install-backup-crypt.sh" install --age-tarball "$AGE_TARBALL" --recipients "$I/rcpt.txt"
  check "installer: binary, recipients (public lines only), scripts 0700, crypt.conf DELETE=0, baseline, pins, cron; self-test ok" '[ $rc = 0 ] && grep -q "^selftest: " <<<"$out" && [ -x "$I/bin/age-3586" ] && [ "$(cat "$I/bin/age")" = "pre-existing age" ] && [ "$(stat -c %a "$I/home")" = 700 ] && [ "$(stat -c %a "$I/home/backup-crypt-postrun.sh")" = 700 ] && grep -qx DELETE=0 "$I/home/crypt.conf" && grep -qx release_old "$I/home/state/baseline.txt" && (cd / && sha256sum -c --quiet "$I/home/pins.sha256") && [ -f "$I/boot/config/plugins/dynamix/backup-crypt-monitor.cron" ] && grep -q cron-updated "$I/cron.log" && [ "$(grep -c "^age1pq1" "$I/boot/config/age/recipients.txt")" = 2 ] && ! grep -qi secret-key "$I/boot/config/age/recipients.txt"'
  check "installer: no plugin hook was set; the go file got the block once; the hook paths are printed for step 6" '[ "$(cat "$I/boot/config/plugins/appdata.backup/config.json")" = "{}" ] && [ "$(grep -c "# >>> backup-crypt" "$I/boot/config/go")" = 1 ] && grep -q "Post-run script:.*backup-crypt-postrun.sh" <<<"$out"'
  sed -i 's/^DELETE=0/DELETE=1/' "$I/home/crypt.conf"; inst bash "$bk/install-backup-crypt.sh" install --age-tarball "$AGE_TARBALL" --recipients "$I/rcpt.txt"
  check "installer run again: DELETE kept, go block still once, baseline kept" '[ $rc = 0 ] && grep -qx DELETE=1 "$I/home/crypt.conf" && [ "$(grep -c "# >>> backup-crypt" "$I/boot/config/go")" = 1 ] && grep -q "baseline list kept" <<<"$out"'
  inst bash "$bk/install-backup-crypt.sh" verify
  check "installer verify: pins ok, setup ok, no hooks, exit 0" '[ $rc = 0 ] && grep -q "^pins: ok" <<<"$out" && grep -q "^setup: ok delete=1" <<<"$out" && grep -q "naming backup-crypt: none" <<<"$out" && grep -q "^verify: OK" <<<"$out"'
  echo tamper >>"$I/home/backup-crypt-scan.sh"; inst bash "$bk/install-backup-crypt.sh" verify
  check "installer verify exits non-zero when a pinned file changed" '[ $rc = 1 ] && grep -q "^pins: CHANGED" <<<"$out" && grep -q "^verify: FAILED" <<<"$out"'

  # verify exit status carries EVERY failed part (flash copy and go block were lost inside $( ) before)
  mv "$I/boot/config/age/age" "$I/age.keep"; inst bash "$bk/install-backup-crypt.sh" verify
  check "verify exits non-zero when the flash copy of the age binary is gone (flag not lost in a subshell)" '[ $rc = 1 ] && grep -q "flash_copy=no" <<<"$out" && grep -q "^verify: FAILED" <<<"$out"'; mv "$I/age.keep" "$I/boot/config/age/age"
  cp "$I/boot/config/go" "$I/go.keep"; sed -i '/backup-crypt/d' "$I/boot/config/go"; inst bash "$bk/install-backup-crypt.sh" verify
  check "verify exits non-zero when the go block is gone" '[ $rc = 1 ] && grep -q "go_block=no" <<<"$out"'; cp "$I/go.keep" "$I/boot/config/go"
  cp "$bk/backup-crypt-scan.sh" "$I/home/backup-crypt-scan.sh"; chmod 700 "$I/home/backup-crypt-scan.sh"; (cd / && sha256sum "$I/bin/age-3586" "$I/boot/config/age/age" "$I/boot/config/age/recipients.txt" $(for x in encrypt-lib.sh backup-crypt-migrate.sh backup-crypt-prerun.sh backup-crypt-container.sh backup-crypt-postrun.sh backup-crypt-scan.sh backup-crypt-monitor.sh; do echo "$I/home/$x"; done) "$I/home/crypt.conf" >"$I/home/pins.sha256")
  # hooks: set remembers the plugin's values and restore puts them back exactly (needs php, as the host has)
  if command -v jq >/dev/null 2>&1; then
    echo '{"postRunScript":"/x/replicate.sh","deleteBackupsOlderThan":"30","keepMinBackups":"7","other":1}' >"$I/boot/config/plugins/appdata.backup/config.json"
    inst bash "$bk/install-backup-crypt.sh" hooks-set
    check "hooks-set: the three fields name backup-crypt, other settings kept, the old value remembered" '[ $rc = 0 ] && grep -q backup-crypt-postrun.sh "$I/boot/config/plugins/appdata.backup/config.json" && grep -q "backup-crypt-prerun.sh" "$I/boot/config/plugins/appdata.backup/config.json" && grep -q "backup-crypt-container.sh" "$I/boot/config/plugins/appdata.backup/config.json" && grep -q "\"other\": *1" "$I/boot/config/plugins/appdata.backup/config.json" && grep -q "/x/replicate.sh" "$I/home/state/hooks-before.json"'
    inst bash "$bk/install-backup-crypt.sh" verify
    check "verify sees the hooks and prints the retention" 'grep -q "naming backup-crypt: backup-crypt-" <<<"$out" && grep -q "^retention: older_than=30 days keep_min=7" <<<"$out"'
    inst bash "$bk/install-backup-crypt.sh" hooks-restore
    check "hooks-restore: the plugin config says what it said before (postRunScript back, the others empty)" '[ $rc = 0 ] && grep -q "/x/replicate.sh" "$I/boot/config/plugins/appdata.backup/config.json" && ! grep -q backup-crypt "$I/boot/config/plugins/appdata.backup/config.json" && grep -q "\"deleteBackupsOlderThan\": *\"30\"" "$I/boot/config/plugins/appdata.backup/config.json"'
    printf '# baseline\nab_%s_041000\n' "$(date -u -d '-29 days' +%Y%m%d)" >>"$I/home/state/baseline.txt"; echo '{"deleteBackupsOlderThan":"30"}' >"$I/boot/config/plugins/appdata.backup/config.json"
    inst bash "$bk/install-backup-crypt.sh" verify
    check "verify FAILS when the plugin retention would delete a legacy set that has no migrated copy yet" '[ $rc = 1 ] && grep -q "retention RISK" <<<"$out"'
    echo '{}' >"$I/boot/config/plugins/appdata.backup/config.json"; sed -i "/^ab_/d" "$I/home/state/baseline.txt"
    # the snapshot keeps null, false and ABSENT fields exactly as they were
    echo '{"preRunScript":null,"postRunScript":false,"other":1}' >"$I/boot/config/plugins/appdata.backup/config.json"; jq -S . "$I/boot/config/plugins/appdata.backup/config.json" >"$I/cfg.before"; rm -f "$I/home/state/hooks-before.json"
    inst bash "$bk/install-backup-crypt.sh" hooks-set; inst bash "$bk/install-backup-crypt.sh" hooks-restore
    check "hooks-restore puts null, false and an ABSENT field back exactly (no empty string invented)" '[ $rc = 0 ] && [ "$(jq -S . "$I/boot/config/plugins/appdata.backup/config.json")" = "$(cat "$I/cfg.before")" ] && [ "$(jq "has(\"postContainerBackupScript\")" "$I/boot/config/plugins/appdata.backup/config.json")" = false ]'
    rm -f "$I/home/state/hooks-before.json"
    # retention: every rule that can delete counts, also with the age rule off; keep-minimum needs a backup.log
    printf '# baseline\nab_20261001_041000\n' >>"$I/home/state/baseline.txt"
    echo '{"deleteBackupsOlderThan":"0","keepMinBackups":"0"}' >"$I/boot/config/plugins/appdata.backup/config.json"; inst bash "$bk/install-backup-crypt.sh" verify
    check "every retention rule off: a legacy set is not at risk" '[ $rc = 0 ] && grep -q "older_than=0 days" <<<"$out" && ! grep -q "retention RISK" <<<"$out"'
    echo '{"deleteBackupsOlderThan":"0","keepMinBackups":"7","gfsEnabled":"true"}' >"$I/boot/config/plugins/appdata.backup/config.json"; inst bash "$bk/install-backup-crypt.sh" verify
    check "age rule off but a GFS-style rule on: every legacy set counts as at risk, verify fails" '[ $rc = 1 ] && grep -q "retention RISK" <<<"$out" && grep -q "gfsEnabled=true" <<<"$out"'
    sed -i "/^ab_20261001/d" "$I/home/state/baseline.txt"
    # fixtures from the review: age 0 + keepMin 2 with 3 unmigrated sets; gfs keepDaily "01" (nested and flat)
    printf '# baseline\nab_20261001_041000\nab_20261002_041000\nab_20261003_041000\n' >>"$I/home/state/baseline.txt"
    echo '{"deleteBackupsOlderThan":"0","keepMinBackups":"2"}' >"$I/boot/config/plugins/appdata.backup/config.json"; inst bash "$bk/install-backup-crypt.sh" verify
    check "age 0 + keepMinBackups 2 + 3 unmigrated legacy sets: verify FAILS (no false pass)" '[ $rc = 1 ] && grep -q "retention RISK: 3 legacy set" <<<"$out" && grep -q "keepMinBackups" <<<"$out"'
    echo '{"deleteBackupsOlderThan":"0","keepMinBackups":"0","gfs":{"keepDaily":"01"}}' >"$I/boot/config/plugins/appdata.backup/config.json"; inst bash "$bk/install-backup-crypt.sh" verify
    check "gfs keepDaily=\"01\" (nested): read as 1, verify FAILS" '[ $rc = 1 ] && grep -q "retention RISK" <<<"$out" && grep -q "keepDaily=01" <<<"$out"'
    echo '{"deleteBackupsOlderThan":"0","keepMinBackups":"0","keepWeekly":"00","keepMonthly":2}' >"$I/boot/config/plugins/appdata.backup/config.json"; inst bash "$bk/install-backup-crypt.sh" verify
    check "flat keepMonthly=2 (number) FAILS; keepWeekly=\"00\" alone would not" '[ $rc = 1 ] && grep -q "keepMonthly" <<<"$out"'
    echo '{"deleteBackupsOlderThan":"0","keepMinBackups":"0","gfs":{"keepDaily":"00","enabled":"false"}}' >"$I/boot/config/plugins/appdata.backup/config.json"; inst bash "$bk/install-backup-crypt.sh" verify
    check "all keep* values zero: no risk even with legacy sets" '[ $rc = 0 ] && ! grep -q "retention RISK" <<<"$out"'
    sed -i "/^ab_2026100[123]_/d" "$I/home/state/baseline.txt"
    mkdir -m 700 "$I/root/ab_20261201_041000" "$I/root/ab_20261202_041000"; echo '{"deleteBackupsOlderThan":"0","keepMinBackups":"2"}' >"$I/boot/config/plugins/appdata.backup/config.json"
    inst bash "$bk/install-backup-crypt.sh" verify
    check "keep-minimum: the newest sets without a backup.log are flagged (the plugin would not count them)" '[ $rc = 1 ] && grep -q "retention RISK: the newest keep_min sets have no backup.log" <<<"$out"'
    touch "$I/root/ab_20261201_041000/backup.log" "$I/root/ab_20261202_041000/backup.log"; inst bash "$bk/install-backup-crypt.sh" verify
    check "  ... and passes once each has a backup.log (a marker counts)" '[ $rc = 0 ] && ! grep -q "retention RISK" <<<"$out"'
    rm -rf "$I/root/ab_20261201_041000" "$I/root/ab_20261202_041000"
  else skip "hooks-set / hooks-restore (jq missing)"; fi
  # the plugin's run lock: while a backup (or restore, or check) holds it, uninstall and the L5 wrapper refuse
  exec 8>>"$I/lock"; flock -n 8
  inst env CRYPT_INSTALL_NO_LOCK=0 CRYPT_INSTALL_LOCK_WAIT=1 bash "$bk/install-backup-crypt.sh" uninstall
  check "uninstall refuses while the plugin's run lock is held (a running backup)" '[ $rc = 1 ] && grep -q appdata_backup_holds_the_run_lock <<<"$out"'
  run env CRYPT_L5_ALLOW_NONROOT=1 CRYPT_INSTALL_LOCK="$I/lock" CRYPT_INSTALL_LOCK_WAIT=1 CRYPT_INSTALL_NO_WINDOW=1 bash "$bk/backup-crypt-l5.sh" rollback
  check "the L5 wrapper (apply/rollback) refuses while the run lock is held" '[ $rc = 1 ] && grep -q "run lock is held" <<<"$out"'
  exec 8>&-
  head -c 300000 /dev/urandom >"$I/root/sample.tar.zst"; inst bash "$bk/install-backup-crypt.sh" timing "$I/root/sample.tar.zst" --dry-run
  check "timing --dry-run says what it would do and writes nothing" '[ $rc = 0 ] && grep -q "^DRY encrypt sample.tar.zst (300000 bytes)" <<<"$out" && ! ls -A "$I/root" | grep -q crypt-timing'
  echo '{"postRunScript":"/x/backup-crypt-postrun.sh"}' >"$I/boot/config/plugins/appdata.backup/config.json"
  inst bash "$bk/install-backup-crypt.sh" uninstall; check "uninstall refuses while a plugin hook names backup-crypt" '[ $rc = 1 ] && grep -q "a plugin hook still names backup-crypt" <<<"$out" && [ -x "$I/bin/age-3586" ]'
  echo '{}' >"$I/boot/config/plugins/appdata.backup/config.json"; inst bash "$bk/install-backup-crypt.sh" uninstall
  check "uninstall: go block and cron removed, scripts and state kept" '[ $rc = 0 ] && ! grep -q backup-crypt "$I/boot/config/go" && grep -q emhttp "$I/boot/config/go" && [ ! -e "$I/boot/config/plugins/dynamix/backup-crypt-monitor.cron" ] && [ -f "$I/home/encrypt-lib.sh" ]'
  inst_env i2; cat "$FIX_ID1" >>"$I/rcpt.txt"; inst bash "$bk/install-backup-crypt.sh" install --age-tarball "$AGE_TARBALL" --recipients "$I/rcpt.txt"
  check "installer refuses a recipients file holding a PRIVATE key, writes nothing, never prints it" '[ $rc = 1 ] && grep -q recipients_file_holds_a_PRIVATE_key <<<"$out" && [ ! -e "$I/boot/config/age" ] && ! grep -q AGE-SECRET-KEY <<<"$out"'
  inst_env i3; head -c 1000 /dev/urandom >"$I/fake.tgz"; inst bash "$bk/install-backup-crypt.sh" install --age-tarball "$I/fake.tgz" --recipients "$I/rcpt.txt"
  check "installer refuses a tarball that is not the pinned age release" '[ $rc = 1 ] && grep -q age_tarball_not_the_pinned_v1.3.2 <<<"$out" && [ ! -e "$I/boot/config/age" ]'
  inst_env i4; mkdir -p "$I/fb"; printf '#!/bin/bash\n[ "$*" = "-u +%%H%%M" ] && { echo 0800; exit 0; }; exec /bin/date "$@"\n' >"$I/fb/date"; chmod 755 "$I/fb/date"
  run env PATH="$I/fb:$PATH" CRYPT_INSTALL_BOOT="$I/boot/config" CRYPT_INSTALL_HOME="$I/home" CRYPT_INSTALL_BIN="$I/bin" CRYPT_INSTALL_ROOT="$I/root" CRYPT_INSTALL_BORG="$I/borg.sh" bash "$bk/install-backup-crypt.sh" install --age-tarball "$AGE_TARBALL" --recipients "$I/rcpt.txt"
  check "installer refuses inside 07:20-09:30Z" '[ $rc = 1 ] && grep -q window_0720_0930Z_now_0800 <<<"$out"'
else skip "installer cases (AGE_TARBALL unset)"; fi



# ---- review round: sealed metadata, locked sets, no clobber, rehash before delete
env_ rv1 1; mkset "$SET1"; finish "$SET1"; run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true
check "raw plugin metadata (backup.log, config.json) is sealed, never allow-listed by name" '[ -f "$R/$SET1/backup.log.age" ] && [ -f "$R/$SET1/config.json.age" ] && lib crypt_marker_ok "$R/$SET1/backup.log" && ! grep -q "backup done" "$R/$SET1/backup.log" && [ ! -e "$R/$SET1/config.json" ]'
check "the set is locked: folder 0700, every file 0600 (no group read)" '[ "$(stat -c %a "$R/$SET1")" = 700 ] && [ -z "$(find "$R/$SET1" -type f ! -perm 0600)" ]'
chmod 640 "$R/$SET1/checksums.sha256"; run bash "$H/backup-crypt-scan.sh"
check "the scanner flags group read" '[ $rc = 1 ] && grep -q "checksums.sha256 group_or_others_can_access_the_file" <<<"$out"'
env_ rv2 0; S=$R/ab_20261210_041000; mkdir -m 700 "$S"; head -c 100 /dev/zero | tr '\0' a >"$S/f.bin"; touch -d '2026-12-01 00:00:00' "$S/f.bin"
out=$(libx 'CRYPT_DELETE=0; crypt_file "$1" "$2"; echo "rc=$? $CRYPT_DONE"' "$S/f.bin" "$S/encrypt.log"); check "first encrypt keeps the plaintext (DELETE=0)" 'grep -q "rc=0 encrypted" <<<"$out" && [ -f "$S/f.bin" ] && [ -f "$S/f.bin.age" ]'
head -c 100 /dev/zero | tr '\0' b >"$S/f.bin"; touch -d '2026-12-01 00:00:00' "$S/f.bin"
out=$(libx 'CRYPT_DELETE=1; crypt_file "$1" "$2"; echo "rc=$? $CRYPT_WHY"' "$S/f.bin" "$S/encrypt.log"); check "a DIFFERENT plaintext with the same size and mtime is not trusted: the old ciphertext is kept aside, a new one is made from the current bytes, only then the plaintext goes" 'grep -q "rc=0 " <<<"$out" && grep -q " redo f.bin reason=plaintext_differs_from_record " "$S/encrypt.log" && [ ! -e "$S/f.bin" ] && [ "$("$FIX_AGE" -d -i "$FIX_ID1" "$S/f.bin.age" | head -c 1)" = b ] && [ "$("$FIX_AGE" -d -i "$FIX_ID1" "$S"/f.bin.old.*.age | head -c 1)" = a ]'
head -c 100 /dev/zero | tr '\0' c >"$S/g.bin"; printf 'junk-not-age' >"$S/g.bin.age"
out=$(libx 'CRYPT_DELETE=0; crypt_file "$1" "$2"; echo "rc=$? $CRYPT_DONE"' "$S/g.bin" "$S/encrypt.log"); check "an unverifiable existing .age is KEPT under another name and the new one published beside it" 'grep -q "rc=0 encrypted" <<<"$out" && [ "$(cat "$S"/g.bin.old.*.age)" = junk-not-age ] && [ "$("$FIX_AGE" -d -i "$FIX_ID1" "$S/g.bin.age" 2>/dev/null | head -c 1)" = c ]'

# ---- migration of the OLD plain entries (copies only, never a delete) and the L5 wrapper
env_ mig1 1   # crypt.conf says DELETE=1: the migration must still never delete
for e in release_aaa_20261001T000000Z diary_bbb_20261002T000000Z; do mkdir -m 700 "$R/$e"; { echo "$MARK $e"; head -c 40000 /dev/urandom; } >"$R/$e/data.tar"; echo "$MARK env" >"$R/$e/.env.copy"; done
printf '# baseline\nrelease_aaa_20261001T000000Z\ndiary_bbb_20261002T000000Z\n' >"$ST/baseline.txt"
run bash "$H/backup-crypt-migrate.sh" list;  check "migrate list shows names and sizes, changes nothing" '[ $rc = 0 ] && grep -q release_aaa <<<"$out" && ! grep -q "$MARK" <<<"$out" && [ -z "$(find "$R" -name "*.age")" ]'
run bash "$H/backup-crypt-migrate.sh" dry;   check "migrate dry changes nothing" '[ $rc = 0 ] && grep -q "nothing changed" <<<"$out" && [ -z "$(find "$R" -name "*.age")" ]'
run env CRYPT_FAKE_NOW=1796977800 bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120
check "migrate refuses inside the 07:20-09:30Z window (08:30Z): nothing written" 'grep -q "stopped: 07:20-09:30Z window" <<<"$out" && [ -z "$(find "$R" -name "*.age")" ]'
run env CRYPT_TEST= CRYPT_FAKE_NOW=1796977800 bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120
check "CRYPT_FAKE_NOW without CRYPT_TEST=1 is ignored (no FAKE CLOCK)" '! grep -q "FAKE CLOCK" <<<"$out"'
run bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120
check "with CRYPT_TEST=1 the fake clock is announced" 'grep -q "FAKE CLOCK" <<<"$out"'
run bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120
check "migrate run: a verified .age copy of every file, originals untouched even with DELETE=1" '[ $rc = 0 ] && grep -q "originals untouched" <<<"$out" && [ "$(find "$R" -name "*.age" | wc -l)" = 4 ] && [ -f "$R/release_aaa_20261001T000000Z/data.tar" ] && [ -f "$R/diary_bbb_20261002T000000Z/.env.copy" ]'
ok=1; for f in "$R"/release_aaa_20261001T000000Z/data.tar "$R"/diary_bbb_20261002T000000Z/data.tar; do
  for id in "$FIX_ID1" "$FIX_ID2"; do cmp -s <("$FIX_AGE" -d -i "$id" "$f.age" 2>/dev/null) "$f" || ok=0; done
  "$FIX_AGE" -d -i "$FIX_ID3" "$f.age" >/dev/null 2>&1 && ok=0; done
check "restore proof: either owner key decrypts to the identical bytes, a third key cannot" '[ $ok = 1 ]'
f=$R/release_aaa_20261001T000000Z/data.tar.age; head -c $(( $(stat -c %s "$f") - 100 )) "$f" >"$work/trunc.age"
cp "$f" "$work/flip.age"
python3 -c 'import sys
with open(sys.argv[1], "r+b") as fh:
    fh.seek(-50, 2)
    b = fh.read(1)[0]
    fh.seek(-1, 1)
    fh.write(bytes([b ^ 0xFF]))' "$work/flip.age"
tr_ok=1; cmp -s "$f" "$work/flip.age" && tr_ok=0; "$FIX_AGE" -d -i "$FIX_ID1" "$work/trunc.age" >/dev/null 2>&1 && tr_ok=0; "$FIX_AGE" -d -i "$FIX_ID1" "$work/flip.age" >/dev/null 2>&1 && tr_ok=0
check "a truncated or bit-flipped archive fails to decrypt (no silent bad restore)" '[ $tr_ok = 1 ]'
run bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120
check "migrate run again resumes with nothing to do" '[ $rc = 0 ] && grep -q "migrated copies: 0 files" <<<"$out"'
check "migrate output never contains file contents" '! grep -q "$MARK" <<<"$out"'

printf 'junk' >"$R/release_aaa_20261001T000000Z/data.tar.age"
run bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120 release_aaa_20261001T000000Z
check "migrate does not trust an existing .age: a bad one is kept aside and redone, then verified" '[ $rc = 0 ] && ls "$R/release_aaa_20261001T000000Z"/data.tar.old.*.age >/dev/null 2>&1 && cmp -s <("$FIX_AGE" -d -i "$FIX_ID1" "$R/release_aaa_20261001T000000Z/data.tar.age" 2>/dev/null) "$R/release_aaa_20261001T000000Z/data.tar"'
run bash "$H/backup-crypt-migrate.sh" run --reserve-gib 99999999 diary_bbb_20261002T000000Z
check "migrate stops when free space would fall below the reserve, and says so" 'grep -q "stopped: free space" <<<"$out"'
env_ mig2 1; mkdir -m 700 "$R/release_c_20261003T000000Z"; echo "$MARK x" >"$R/release_c_20261003T000000Z/a.tar"; printf '# baseline\nrelease_c_20261003T000000Z\n' >"$ST/baseline.txt"
run bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120
check "a fully copied entry leaves the baseline to-do list" '[ $rc = 0 ] && ! grep -qx release_c_20261003T000000Z "$ST/baseline.txt"'
mkdir -m 700 "$R/release_d_20261004T000000Z"; echo "$MARK y" >"$R/release_d_20261004T000000Z/b.tar"; printf "# baseline\nrelease_d_20261004T000000Z\n" >"$ST/baseline.txt"
run bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 5
check "migrate with too little time left stops at once and leaves no partial" 'grep -q "stopped: budget or window cutoff" <<<"$out" && [ -z "$(find "$R" -name "*.age.part")" ]'
check "l5 wrapper refuses an unknown mode" 'run bash "$bk/backup-crypt-l5.sh" nonsense; [ $rc = 64 ]'

# ---- review round 2: safe unlink on a failed sync, rehash, log safety, unique partials, the sealed-log marker, installer, migrate locks
SYNCFN='sync() { [ -n "${FAILA:-}" ] && [[ "$*" == *"$FAILA" ]] && return 1; [ -n "${FAILD:-}" ] && { [ $# = 0 ] || [[ "$*" == "-- $FAILD" ]]; } && return 1; command sync "$@"; }'
env_ sy1 1; syncfail() {  # <label> <FAILA> <FAILD>
  echo "$MARK sync" >"$D/s.bin"; head -c 50000 /dev/urandom >>"$D/s.bin"; rm -f "$D/s.bin.age" "$D/enc.log"; local h; h=$(sha256sum <"$D/s.bin")
  out=$(FAILA=$2 FAILD=$3 libx "$SYNCFN"'; crypt_file "$1" "$2"; echo "rc=$? why=$CRYPT_WHY deleted=$CRYPT_DELETED"' "$D/s.bin" "$D/enc.log")
  check "$1: the plaintext is NOT unlinked (rc=1, fsync_failed)" '[ -f "$D/s.bin" ] && [ "$(sha256sum <"$D/s.bin")" = "$h" ] && grep -q "rc=1 why=fsync_failed" <<<"$out" && grep -q "deleted=0" <<<"$out"'; }
syncfail "a failed fsync of the new ciphertext" "$D/s.bin.age" ""
syncfail "a failed fsync of the encrypt log" "$D/enc.log" ""
syncfail "a failed fsync of the folder" "" "$D"
# existing ciphertext + DELETE=1 (the late delete path): each final sync must succeed too
echo "$MARK sync2" >"$D/s2.bin"; head -c 50000 /dev/urandom >>"$D/s2.bin"; h2=$(sha256sum <"$D/s2.bin")
libx 'CRYPT_DELETE=0; crypt_file "$1" "$2"' "$D/s2.bin" "$D/enc2.log" >/dev/null
for pair in "$D/enc2.log:" "$D/s2.bin.age:" ":$D"; do
  out=$(FAILA=${pair%%:*} FAILD=${pair#*:} libx "$SYNCFN"'; crypt_file "$1" "$2"; echo "rc=$? why=$CRYPT_WHY deleted=$CRYPT_DELETED"' "$D/s2.bin" "$D/enc2.log")
  check "the late delete path with a failing sync (${pair/$D/D}): the plaintext stays" '[ -f "$D/s2.bin" ] && [ "$(sha256sum <"$D/s2.bin")" = "$h2" ] && grep -q "rc=1 why=fsync_failed" <<<"$out"'
done
out=$(libx 'crypt_file "$1" "$2"; echo "rc=$? deleted=$CRYPT_DELETED"' "$D/s2.bin" "$D/enc2.log"); check "  ... and with every sync working it is removed" 'grep -q "rc=0 deleted=1" <<<"$out" && [ ! -e "$D/s2.bin" ]'
# the encrypt log is never followed through a symlink; a planted partial name is never reused
env_ sy2 1; echo "$MARK l" >"$D/l.bin"; echo victim >"$D/victim"; ln -s "$D/victim" "$D/enc.log"
out=$(libx 'crypt_file "$1" "$2"; echo "rc=$? why=$CRYPT_WHY"' "$D/l.bin" "$D/enc.log"); check "a symlinked encrypt.log is refused: nothing written through it, the plaintext stays" 'grep -q "rc=1 why=encrypt_log_not_a_regular_file" <<<"$out" && [ "$(cat "$D/victim")" = victim ] && [ -f "$D/l.bin" ] && [ ! -e "$D/l.bin.age" ]'
rm -f "$D/enc.log"; echo "$MARK p" >"$D/q.bin"; ln -s "$D/victim" "$D/.q.bin.age.part"
out=$(libx 'crypt_file "$1" "$2"; echo "rc=$? del=$CRYPT_DELETED"' "$D/q.bin" "$D/enc.log"); check "a planted .<name>.age.part symlink is never written through (partials are unique per writer)" 'grep -q "rc=0 del=1" <<<"$out" && [ "$(cat "$D/victim")" = victim ] && [ "$("$FIX_AGE" -d -i "$FIX_ID1" "$D/q.bin.age")" = "$MARK p" ]'
out=$(libx 'crypt_rec "$1" x; echo "rc=$?"' "$D/rec.log"); ln -sf "$D/victim" "$D/rec2.log"; out2=$(libx 'crypt_rec "$1" x; echo "rc=$?"' "$D/rec2.log")
check "crypt_rec appends to a regular file and refuses a symlink" 'grep -q "rc=0" <<<"$out" && [ "$(cat "$D/rec.log")" = x ] && grep -q "rc=1" <<<"$out2" && [ "$(cat "$D/victim")" = victim ]'

# the sealed plugin log: marker kept for the plugin, same mtime, checksums consistent, scan clean, monitor reads either form
env_ mk1 1; mkset "$SET1"; finish "$SET1"; touch -d '2026-12-08 04:30:00' "$R/$SET1/backup.log"; m0=$(stat -c %Y "$R/$SET1/backup.log")
run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET1" true
check "the plugin log is sealed; a one-line marker with the ORIGINAL mtime stays, so the plugin still sees a finished set" '[ -f "$R/$SET1/backup.log.age" ] && lib crypt_marker_ok "$R/$SET1/backup.log" && [ "$(stat -c %Y "$R/$SET1/backup.log")" = "$m0" ] && [ "$("$FIX_AGE" -d -i "$FIX_ID1" "$R/$SET1/backup.log.age")" = "[$SET1] backup done" ]'
check "  ... checksums.sha256 verifies with the marker in it, and the scanner is clean" '(cd "$R/$SET1" && sha256sum -c --quiet checksums.sha256) && bash "$H/backup-crypt-scan.sh" >/dev/null'
run bash "$H/backup-crypt-scan.sh" --skip-busy; check "  ... a set with only the marker or only backup.log.age is not 'busy'" 'grep -q "busy_skipped=0" <<<"$out"'
mv "$R/$SET1/backup.log" "$work/marker.keep"; run bash "$H/backup-crypt-scan.sh" --skip-busy; check "  ... (only backup.log.age too)" 'grep -q "busy_skipped=0" <<<"$out"'; mv "$work/marker.keep" "$R/$SET1/backup.log"
echo "[$SET1] raw log with QA_PASSWORD=x" >"$R/$SET1/backup.log"; run bash "$H/backup-crypt-scan.sh"
check "a backup.log that is not the marker is a plaintext problem" '[ $rc = 1 ] && grep -q "$SET1/backup.log plaintext" <<<"$out"'
env_ mk2 1; mkset "$SET2"; finish "$SET2"; touch -d '-30 minutes' "$R/$SET2/backup.log"; run bash "$H/backup-crypt-postrun.sh" post-run "$R/$SET2" true
rm -f "$ST/last-sweep"; mv "$R/$SET2/backup.log" "$work/m2.keep"; touch -d '-30 minutes' "$R/$SET2/backup.log.age"
run bash "$H/backup-crypt-monitor.sh"; check "the monitor finds the sealed log (backup.log.age) and still checks that the sweep was recorded" 'grep -q "finished but its encryption sweep is not recorded" "$D/notify.log"'

# the migration: current plaintext is hashed against the record (same size and mtime prove nothing); both locks; unique partials
env_ mg3 1; mkdir -m 700 "$R/release_e_20261005T000000Z"; head -c 2000 /dev/zero | tr '\0' a >"$R/release_e_20261005T000000Z/a.tar"; touch -d '2026-12-01' "$R/release_e_20261005T000000Z/a.tar"
printf '# baseline\nrelease_e_20261005T000000Z\n' >"$ST/baseline.txt"; run bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120 release_e_20261005T000000Z
head -c 2000 /dev/zero | tr '\0' b >"$R/release_e_20261005T000000Z/a.tar"; touch -d '2026-12-01' "$R/release_e_20261005T000000Z/a.tar"
run bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120 release_e_20261005T000000Z
check "migrate: a changed plaintext with the SAME size and mtime gets a fresh copy (the old one kept aside)" '[ $rc = 0 ] && ls "$R/release_e_20261005T000000Z"/a.tar.old.*.age >/dev/null 2>&1 && [ "$("$FIX_AGE" -d -i "$FIX_ID1" "$R/release_e_20261005T000000Z/a.tar.age" | head -c 1)" = b ]'
mkdir -m 700 "$R/release_f_20261006T000000Z"; echo "$MARK z" >"$R/release_f_20261006T000000Z/c.tar"
( exec 6>>"$D/plugin.lock"; flock 6; sleep 6 ) & lp=$!; sleep 1
run env CRYPT_INSTALL_LOCK="$D/plugin.lock" bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120 release_f_20261006T000000Z; wait "$lp"
check "migrate takes the plugin run lock: while a plugin run holds it, nothing is written" 'grep -q "stopped: the Appdata Backup run lock is held" <<<"$out" && [ ! -e "$R/release_f_20261006T000000Z/c.tar.age" ]'
( exec 6>>"$ST/sweep.lock"; flock 6; sleep 6 ) & lp=$!; sleep 1
run env CRYPT_INSTALL_LOCK="$D/plugin.lock" bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120 release_f_20261006T000000Z; wait "$lp"
check "migrate takes the sweep lock: while a sweep holds it, nothing is written" 'grep -q "stopped: a sweep holds the sweep lock" <<<"$out" && [ ! -e "$R/release_f_20261006T000000Z/c.tar.age" ]'
ln -s "$D/victim.log" "$R/release_f_20261006T000000Z/encrypt.log"
run env CRYPT_INSTALL_LOCK="$D/plugin.lock" bash "$H/backup-crypt-migrate.sh" run --reserve-gib 0 --budget 120 release_f_20261006T000000Z
check "migrate refuses a symlinked encrypt.log (nothing written through it, original untouched)" '[ ! -e "$D/victim.log" ] && [ ! -e "$R/release_f_20261006T000000Z/c.tar.age" ] && [ -f "$R/release_f_20261006T000000Z/c.tar" ]'

# the committed restore proof: exact recipients file, hash printed and checked against the bundle sums, archive listing, wrong key
env_ pf1 1; (cd "$D" && sha256sum recipients.txt >SHA256SUMS)
if command -v zstd >/dev/null 2>&1; then
run env PROOF_TMP="$D" bash "$bk/proof-restore.sh" --age "$FIX_AGE" --recipients "$D/recipients.txt" --identity "$FIX_ID1" --size-mb 2 --sums "$D/SHA256SUMS"
check "proof-restore.sh: prints the recipients file sha256, matches the bundle sums, round trip, tar -I zstd -tf listing, wrong key fails" '[ $rc = 0 ] && grep -q "sha256=$(sha256sum <"$D/recipients.txt" | cut -c1-64)" <<<"$out" && grep -q "PASS recipients file sha256 equals the bundle SHA256SUMS line" <<<"$out" && grep -q "PASS tar -I zstd -tf on the decrypted archive" <<<"$out" && grep -q "PASS a wrong identity fails" <<<"$out" && grep -q "^proof=OK" <<<"$out" && ! grep -q "AGE-SECRET-KEY" <<<"$out" && [ -z "$(ls -A "$D" | grep proof-restore)" ]'
echo '# changed' >>"$D/recipients.txt"; run env PROOF_TMP="$D" bash "$bk/proof-restore.sh" --age "$FIX_AGE" --recipients "$D/recipients.txt" --identity "$FIX_ID1" --size-mb 1 --sums "$D/SHA256SUMS"
check "proof-restore.sh fails when the recipients file is not the one the sums name" '[ $rc = 1 ] && grep -q "FAIL recipients file sha256 does not match" <<<"$out"'
else skip "proof-restore.sh round trip (zstd missing here; run on the key machine)"; fi
cat "$FIX_ID1" >>"$D/recipients.txt"; run env PROOF_TMP="$D" bash "$bk/proof-restore.sh" --age "$FIX_AGE" --recipients "$D/recipients.txt" --identity "$FIX_ID1" --size-mb 1
check "proof-restore.sh refuses a recipients file holding a private key, and prints no key" '[ $rc = 1 ] && grep -q "holds a private key line" <<<"$out" && ! grep -q "AGE-SECRET-KEY-" <<<"$out"'

# ---- follow-up: no global sync, marker order (never unlink backup.log first), log record without appending by path
env_ fu1 1
out=$(libx 'sync() { [ $# = 0 ] && return 1; command sync "$@"; }; crypt_fsync_dir "$1"; echo "rc=$?"' "$D"); check "crypt_fsync_dir never falls back to a global sync (a bare sync that fails is not used)" 'grep -q "rc=0" <<<"$out" && ! grep -q "sync || sync\\|) || sync" "$bk/encrypt-lib.sh"'
out=$(libx 'TD=$1; sync() { [[ "$*" == "-- $TD" ]] && return 1; command sync "$@"; }; crypt_fsync_dir "$1"; echo "rc=$?"' "$D"); check "a failing folder fsync is a failure (rc 1), not hidden by a global sync" 'grep -q "rc=1" <<<"$out"'
mkset "$SET1"; finish "$SET1"; touch -d '2026-12-08 04:30:00' "$R/$SET1/backup.log"; m0=$(stat -c %Y "$R/$SET1/backup.log")
# a) stopped after the .age was made and BEFORE the marker: the raw log is still there (never unlinked first); the next sweep swaps it atomically
libx 'CRYPT_DELETE=0; crypt_file "$1" "$2"' "$R/$SET1/backup.log" "$R/$SET1/encrypt.log" >/dev/null
check "stopped before the marker: backup.log is still there (the plugin still counts the set)" '[ -f "$R/$SET1/backup.log" ] && grep -q "backup done" "$R/$SET1/backup.log" && [ -f "$R/$SET1/backup.log.age" ]'
out=$(libx 'crypt_sweep_dir "$1" >/dev/null; echo "fail=$CRYPT_N_FAIL"' "$R/$SET1"); check "the next sweep replaces the raw log by the marker in one step (mtime kept, no raw log left)" 'grep -q "fail=0" <<<"$out" && lib crypt_marker_ok "$R/$SET1/backup.log" && [ "$(stat -c %Y "$R/$SET1/backup.log")" = "$m0" ] && [ -z "$(ls -A "$R/$SET1" | grep -E "^\\.(backup\\.log|encrypt-rec)\\.")" ]'
# b) stopped after the .age and with backup.log missing: the sweep brings the marker back
rm -f "$R/$SET1/backup.log"; out=$(libx 'crypt_sweep_dir "$1" >/dev/null; echo "fail=$CRYPT_N_FAIL"' "$R/$SET1")
check "backup.log.age without backup.log: the marker is recreated (mtime of the .age)" 'grep -q "fail=0" <<<"$out" && lib crypt_marker_ok "$R/$SET1/backup.log" && [ "$(stat -c %Y "$R/$SET1/backup.log")" = "$(stat -c %Y "$R/$SET1/backup.log.age")" ]'
# c) the marker cannot be written: the raw log stays
env_ fu2 1; mkset "$SET1"; finish "$SET1"
out=$(libx 'crypt_write_marker() { return 1; }; crypt_sweep_dir "$1" >/dev/null; echo "fail=$CRYPT_N_FAIL names=$CRYPT_FAILED_NAMES"' "$R/$SET1")
check "marker not writable: the raw backup.log is NOT removed and the failure is reported" 'grep -q "fail=1" <<<"$out" && grep -q "backup.log:marker_not_written" <<<"$out" && grep -q "backup done" "$R/$SET1/backup.log"'
# the record is written without appending by path
env_ fu3 1; mkdir -m 700 "$D/s"; out=$(libx 'crypt_rec "$1" one; crypt_rec "$1" two; echo "rc=$?"' "$D/s/enc.log")
check "crypt_rec: records accumulate through a temp file and rename, none left behind, mode 0600" 'grep -q "rc=0" <<<"$out" && [ "$(cat "$D/s/enc.log")" = "$(printf "one\\ntwo")" ] && [ -z "$(ls -A "$D/s" | grep "^\\.encrypt-rec")" ] && [ "$(stat -c %a "$D/s/enc.log")" = 600 ]'
mkdir "$D/dirlog"; out=$(libx 'crypt_rec "$1" x; echo "rc=$?"' "$D/dirlog"); check "crypt_rec refuses a folder (or any non-regular file) in the log's place" 'grep -q "rc=1" <<<"$out"'
echo victim >"$D/victim"; ln -s "$D/victim" "$D/s/swap.log"; out=$(libx 'crypt_rec "$1" x; echo "rc=$?"' "$D/s/swap.log"); check "a symlink in the log's place is refused and its target is untouched" 'grep -q "rc=1" <<<"$out" && [ "$(cat "$D/victim")" = victim ]'
: >"$D/s/.encrypt-rec.stale"; : >"$D/s/.backup.log.zzzzzz"; libx 'crypt_sweep_dir "$1"' "$D/s" >/dev/null 2>&1
check "the sweep removes temporaries of a stopped run (.encrypt-rec.*, .backup.log.*)" '[ ! -e "$D/s/.encrypt-rec.stale" ] && [ ! -e "$D/s/.backup.log.zzzzzz" ]'

check "nothing of this test is left in TMPDIR" '[ -z "$(ls -A "$TMPDIR" | grep -v "^crypt-test-ids")" ]'
echo "backup-crypt: $passes passed, $fails failed, $skips skipped"
[ "$fails" = 0 ]
