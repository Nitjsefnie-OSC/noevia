#!/usr/bin/env bash
# Tests deploy/release-kit/{switch.sh,rollback-switch.sh,rollback-web.sh,stamp.sh} against fixtures in a temporary
# directory: a fake docker/curl/up.sh/date (tests/fake/) keeps container state in files. No host, no container.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"; kit="$(dirname "$here")"
work="$(mktemp -d "${TMPDIR:-/tmp}/release-kit-web.XXXXXX")"; trap 'rm -rf "$work"' EXIT
fails=0; passes=0
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; printf '%s\n' "${out:-}" | sed 's/^/    | /' | tail -25; fi; }
export PATH="$here/fake:$PATH"
V=1111111111111111111111111111111111111111; OV=2222222222222222222222222222222222222222
NID=sha256:$(printf 'a%.0s' {1..64}); OID=sha256:$(printf 'b%.0s' {1..64}); SECRET=qa-secret-value-never-printed
T0=$(/usr/bin/date -u -d 2026-11-20T12:00:00Z +%s)

# setup <name>: a fresh server layout under $work/<name> (appdata A, Compose dir C, flips dir F, kit copy K, FAKE state).
setup() {
  S=$work/$1; A=$S/appdata; C=$S/compose; F=$A/release-prep/flips; K=$S/kit; export FAKE=$S/fake
  mkdir -p "$A/config" "$A/tools/preflight" "$A/egress-control/issuer" "$C" "$F" "$K" "$FAKE/c" "$FAKE/img" "$A/releases/$OV" "$A/releases/$V"
  cp "$kit"/*.sh "$kit"/*.txt "$K/"; cp "$here/fake/up.sh" "$A/tools/preflight/up.sh"
  printf 'echo check\n' >"$A/tools/preflight/check.php"; printf 'echo dmc\n' >"$A/tools/preflight/diary-models-check.sh"
  echo "$T0" >"$FAKE/now"
  printf 'key-bytes\n' >"$A/egress-control/current.key"; chmod 440 "$A/egress-control/current.key"; echo '{}' >"$A/egress-control/issuer/code-egress-issuer.json"
  printf 'COWORK_VERSION=%s\nQA_TOKEN=%s\nDIARY_VERSION=qa-diary\n' "$V" "$SECRET" >"$A/config/.env"
  cat >"$C/docker-compose.yml" <<'YML'
services:
  web:
    image: cowork-web:${COWORK_VERSION}
    environment:
      COWORK_VERSION: ${COWORK_VERSION}
      QA_TOKEN: ${QA_TOKEN}
  diary:
    environment:
      DIARY_VERSION: ${DIARY_VERSION}
YML
  cat >"$C/docker-compose.override.yml" <<'YML'
services:
  web:
    environment:
      NOEVIA_RUST_STATS: ${NOEVIA_RUST_STATS:-0}
  diary:
    environment:
      LLM_EMBED_BASE_URL: ${LLM_EMBED_BASE_URL:-}
YML
  printf '%s\n' "$NID" >"$FAKE/img/cowork-web_$V"; printf '%s\n' "$OID" >"$FAKE/img/cowork-web_$OV"
  printf '#!/bin/bash\nexit "$(cat %s/gate_rc 2>/dev/null || echo 0)"\n' "$FAKE" >"$K/gate.sh"
  cat >"$K/kit.conf" <<CONF
# kit.conf of the fixture release
APPDATA=$A
COMPOSE_DIR=$C
WEB_VERSION=$V
WEB_IMAGE=$NID
GATE=$K/gate.sh
FLIPS_DIR=$F
RELEASE_ID=${V:0:7}
RELEASE_VERSION=$V
ROLLBACK_VERSION=$OV
ROLLBACK_IMAGE=$OID
CONF
  mkdir -p "$FAKE/c/cowork-egress-rs-1"; echo cowork >"$FAKE/c/cowork-egress-rs-1/Project"; echo "sha256:egress" >"$FAKE/c/cowork-egress-rs-1/Image"; printf 'e%.0s' {1..64} >"$FAKE/c/cowork-egress-rs-1/Id"
  up web
}
up() { (cd "$C" && bash "$A/tools/preflight/up.sh" --env-file "$A/config/.env" -f "$C/docker-compose.yml" -f "$C/docker-compose.override.yml" -- "$1") >/dev/null; }
tick() { echo $(( $(cat "$FAKE/now") + $1 )) >"$FAKE/now"; }
at() { /usr/bin/date -u -d "$1" +%s >"$FAKE/now"; }
run() { out=$("$@" 2>&1); rc=$?; }
cenv() { awk -v k="$1" 'index($0,k"=")==1{print substr($0,length(k)+2);f=1} END{if(!f)print "-"}' "$FAKE/c/cowork-web-1/Env"; }
h() { sha256sum "$@" | cut -c1-64 | tr '\n' ' '; }
sw() { bash "$K/switch.sh" "$@"; }

# ---------------- switch.sh ----------------
setup s1; before=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run sw NOEVIA_RUST_RETRIEVAL shadow -
check "forward flip without a DRY run is refused" '[ $rc != 0 ] && grep -q "switch_error=dry_run_first" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
check "DRY prints both diffs, records a digest and changes nothing" '[ $rc = 0 ] && grep -q "^> NOEVIA_RUST_RETRIEVAL=shadow" <<<"$out" && grep -qF "NOEVIA_RUST_RETRIEVAL: \${NOEVIA_RUST_RETRIEVAL:-}" <<<"$out" && [ -n "$dg" ] && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
check "DRY output carries the clock time, not a typed one" 'grep -q "start 2026-11-20T12:00:00Z" <<<"$out"'
run env CONFIRM_DRY=$dg bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "a real run chained right after its DRY is refused (#2632)" '[ $rc != 0 ] && grep -q "dry_run_too_recent_0s" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
tick 61; run env CONFIRM_DRY=000000000000 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "a wrong confirmation digest is refused" '[ $rc != 0 ] && grep -q "dry_run_digest_differs" <<<"$out"'
run env CONFIRM_DRY=$dg bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "the confirmed run 61 s after the DRY flips and verifies" '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_RUST_RETRIEVAL=\[shadow\]" <<<"$out" && [ "$(cenv NOEVIA_RUST_RETRIEVAL)" = shadow ]'
check "the flip wrote one .env line and one override line after the anchor" '[ "$(grep -c "^NOEVIA_RUST_RETRIEVAL=shadow$" "$A/config/.env")" = 1 ] && grep -A1 "NOEVIA_RUST_STATS:" "$C/docker-compose.override.yml" | grep -qxF "      NOEVIA_RUST_RETRIEVAL: \${NOEVIA_RUST_RETRIEVAL:-}"'
check "no .env value but the switch's own is ever printed" '! grep -qF "$SECRET" <<<"$out" && ! grep -qF "$SECRET" "$F"/switch-*.log'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_RETRIEVAL
check "rollback-switch.sh reads the live value and needs no DRY" '[ $rc = 0 ] && grep -q "switch NOEVIA_RUST_RETRIEVAL: \[shadow\] -> \[-\] dry=0 rollback=1" <<<"$out" && grep -q "^switch=verified NOEVIA_RUST_RETRIEVAL=\[-\]" <<<"$out"'
check "after the rollback both files are byte-identical to before the flip" '[ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ] && [ "$(cenv NOEVIA_RUST_RETRIEVAL)" = - ]'
tick 30; run env CONFIRM_DRY=$dg bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "a used confirmation cannot be replayed, even over the same files again" '[ $rc != 0 ] && grep -q no_dry_run_recorded <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
printf 'QA_LATER=1\n' >>"$A/config/.env"; tick 61; run env CONFIRM_DRY=$dg bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "a file changed between the DRY and the real run voids the confirmation" '[ $rc != 0 ] && grep -q dry_run_digest_differs <<<"$out" && ! grep -q NOEVIA_RUST_RETRIEVAL "$A/config/.env"'
sed -i '/^QA_LATER=1$/d' "$A/config/.env"; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 3700; run env CONFIRM_DRY=$dg KIT_DRY_MAX_AGE=999999 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "a DRY older than an hour no longer counts (and the age cannot be set from the environment)" '[ $rc != 0 ] && grep -q dry_run_too_old_3700s <<<"$out"'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
run env CONFIRM_DRY=$dg KIT_DRY_MIN_AGE=0 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "KIT_DRY_MIN_AGE=0 in the environment does not shorten the wait" '[ $rc != 0 ] && grep -q dry_run_too_recent <<<"$out"'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_RETRIEVAL
check "rolling back an absent switch is refused" '[ $rc = 64 ] && grep -q "NOEVIA_RUST_RETRIEVAL_not_set" <<<"$out"'
run sw NOEVIA_UNKNOWN_SWITCH 1 -
check "a key outside web-switches.txt is refused" '[ $rc = 64 ] && grep -q key_refused <<<"$out"'
run sw NOEVIA_CHAT_EXECUTOR native:a,b -
check "a value outside the key's pattern is refused (no account lists)" '[ $rc = 64 ] && grep -q value_refused <<<"$out"'
run sw NOEVIA_RUST_MCP_CALLS - 1
check "a forward run never removes a key" '[ $rc = 64 ] && grep -q removal_needs_rollback <<<"$out"'
run env ROLLBACK=1 bash "$K/switch.sh" NOEVIA_CHAT_EXECUTOR native native:qa-member-0001
check "a rollback can never set or widen a value (it skips the DRY and the windows)" '[ $rc = 64 ] && grep -q rollback_only_removes <<<"$out"'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_RETRIEVAL shadow
check "rollback-switch.sh refuses a target value" '[ $rc = 64 ] && grep -q rollback_only_removes <<<"$out"'
printf '#!/bin/bash\n/bin/sleep 20\n' >"$S/cutover.sh"; bash -o pipefail "$S/cutover.sh" & cpid=$!; bash -c 'cutover.sh 2>/dev/null; /bin/sleep 20; true' & apid=$!
for _ in $(seq 1 100); do ps -eo args | grep -q '^bash -o pipefail .*/cutover\.sh$' && ps -eo args | grep -q '^bash -c cutover\.sh' && break; /bin/sleep 0.1; done
stopkid() { pkill -P "$1" 2>/dev/null; kill "$1" 2>/dev/null; wait "$1" 2>/dev/null; }
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -; stopkid $cpid
check "a running cutover.sh (bash -o pipefail cutover.sh) blocks a flip" '[ $rc != 0 ] && grep -q release_step_running <<<"$out"'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -; stopkid $apid
check "a process that only mentions cutover.sh in its command line does not" '[ $rc = 0 ] && grep -q "DRY recorded" <<<"$out"'

setup s2; at 2026-11-20T08:30:00Z
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -
check "forward runs refuse 08:00-09:30Z" '[ $rc != 0 ] && grep -q window_utc_0830 <<<"$out"'
at 2026-11-20T08:30:00Z
IB="$S/inbox.md"; : >"$IB"
run env DRY=1 KIT_WINDOW_INBOX="$IB" bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -
check "window override: no inbox line -> refuse" '[ $rc != 0 ] && grep -q window_utc_0830 <<<"$out"'
echo "2026-11-19T06:00:00Z Overseer: QUIET WINDOW LIFTED 2026-11-19" >"$IB"
run env DRY=1 KIT_WINDOW_INBOX="$IB" bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -
check "window override: yesterday date -> refuse" '[ $rc != 0 ] && grep -q window_utc_0830 <<<"$out"'
echo "2026-11-20T06:00:00Z L2 -> L5: Overseer: QUIET WINDOW LIFTED 2026-11-20" >"$IB"
echo "2026-11-20T06:00:00Z L5: QUIET WINDOW LIFTED 2026-11-20" >>"$IB"
run env DRY=1 KIT_WINDOW_INBOX="$IB" bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -
check "window override: non-Overseer author -> refuse" '[ $rc != 0 ] && grep -q window_utc_0830 <<<"$out"'
echo "2026-11-20T06:01:00Z Overseer: QUIET WINDOW LIFTED 2026-11-20" >>"$IB"
run env DRY=1 KIT_WINDOW_INBOX="$IB" bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -
check "window override: Overseer line with today date -> allowed and logged" '[ $rc = 0 ] && grep -q "window override: inbox line 3" <<<"$out"'
at 2026-11-20T09:10:00Z
run env DRY=1 ROLLBACK=1 bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS - 1
check "every step refuses inside the 04:00-04:30 New York backup window" '[ $rc != 0 ] && grep -q window_new_york_0410 <<<"$out"'

# Flip, then a web image rollback onto the old release: the switch's rollback still runs (#2636's web twin).
setup s3; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out"); tick 90
run env CONFIRM_DRY=$dg bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -
check "flip for the image-rollback case" '[ $rc = 0 ] && [ "$(cenv NOEVIA_RUST_MCP_CALLS)" = 1 ]'
sed -i "s/^COWORK_VERSION=.*/COWORK_VERSION=$OV/" "$A/config/.env"; up web
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_DRIVE_TOOLS 1 -
check "forward flips refuse on an image that is not the kit's release" '[ $rc != 0 ] && grep -q "live_image_not_1111111" <<<"$out"'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_MCP_CALLS
check "a switch rollback works on the old image and verifies its ready version" '[ $rc = 0 ] && grep -q "rollback on the live image" <<<"$out" && grep -q "ready=$OV" <<<"$out" && ! grep -q "^NOEVIA_RUST_MCP_CALLS=" "$A/config/.env" && ! grep -q NOEVIA_RUST_MCP_CALLS "$C/docker-compose.override.yml"'

# A failed recreate after the edit puts both files back and recreates web again.
setup s4; before=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_CODE_EXECUTOR rust -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out"); tick 70
touch "$FAKE/up_fail"; run env CONFIRM_DRY=$dg bash "$K/switch.sh" NOEVIA_CODE_EXECUTOR rust -
check "a failed recreate restores both files automatically" '[ $rc = 1 ] && grep -q "RESTORE reason=web_up_failed" <<<"$out" && grep -q "automatic_restore=complete" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
run env DRY=1 bash "$K/switch.sh" NOEVIA_CODE_EXECUTOR rust -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out"); tick 70
echo 200 >"$FAKE/http_code"; run env CONFIRM_DRY=$dg bash "$K/switch.sh" NOEVIA_CODE_EXECUTOR rust -; rm -f "$FAKE/http_code"
check "a failed check after the recreate restores once and reports it" '[ $rc = 1 ] && [ "$(grep -c "^RESTORE reason=auth_not_denied" <<<"$out")" = 1 ] && grep -q "automatic_restore=complete" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ] && [ "$(cenv NOEVIA_CODE_EXECUTOR)" = - ]'
echo 3 >"$FAKE/gate_rc"; run env DRY=1 bash "$K/switch.sh" NOEVIA_CODE_EXECUTOR rust -
check "a forward run refuses when the idle gate is not idle" '[ $rc != 0 ] && grep -q idle_gate <<<"$out"'
rm -f "$FAKE/gate_rc"; ( exec 9>>"$F/.switch.lock"; flock 9; DRY=1 bash "$K/switch.sh" NOEVIA_CODE_EXECUTOR rust - >"$S/locked.out" 2>&1 ); out=$(cat "$S/locked.out")
check "a second flip while one holds the lock is refused" 'grep -q switch_error=locked <<<"$out"'
printf 'COWORK_VERSION=x\nWEB_VERSION=%s\n' "$V" >>"$K/kit.conf"; run sw NOEVIA_CODE_EXECUTOR rust -
check "a kit.conf with a repeated or unknown key is refused" '[ $rc != 0 ] && grep -qE "conf_key_unknown:COWORK_VERSION|conf_key_repeated" <<<"$out"'
printf 'GATE=$(id)\n' >"$K/kit2.conf"; run env KIT_CONF="$K/kit2.conf" bash "$K/switch.sh" NOEVIA_CODE_EXECUTOR rust -
check "a kit.conf value can never carry a command" '[ $rc != 0 ] && grep -q conf_line_unreadable <<<"$out"'

# #2807: a rollback never puts the switch back on; facts about other containers are compared with their values before
# the edit and only warn, on both kinds of run.
flipw() { run env DRY=1 bash "$K/switch.sh" "$@"; local d; d=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out"); tick 61; run env CONFIRM_DRY="$d" bash "$K/switch.sh" "$@"; }
files() { h "$A/config/.env" "$C/docker-compose.override.yml"; }
ups() { grep -c "^up " "$FAKE/events" 2>/dev/null || true; }
# sandbox <hh>: a QA container of the project that is recreated (a new start time) while the checks run.
sandbox() { mkdir -p "$FAKE/c/cowork-qa-sandbox-1"; echo cowork >"$FAKE/c/cowork-qa-sandbox-1/Project"; echo sha256:qa-sandbox >"$FAKE/c/cowork-qa-sandbox-1/Image"
  printf 'echo 2026-01-01T%s:05:05Z >"%s/c/cowork-qa-sandbox-1/Started"\n' "$1" "$FAKE" >"$FAKE/on_sleep"; }
setup s5; before=$(files); echo 1 >"$FAKE/c/cowork-egress-rs-1/RC"
flipw NOEVIA_RUST_MCP_CALLS 1 -
check "#2807: a flip with the egress RestartCount already 1 before it verifies (a delta, not a value)" '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_RUST_MCP_CALLS=\[1\].*warnings=\[\]" <<<"$out" && ! grep -q RESTORE <<<"$out" && [ "$(cat "$F"/bak/NOEVIA_RUST_MCP_CALLS-*/egress-before.txt | cut -d" " -f2)" = 1 ]'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_MCP_CALLS
check "#2807: its rollback with the egress count 1 removes the switch and verifies" '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_RUST_MCP_CALLS=\[-\].*warnings=\[\]" <<<"$out" && [ "$(files)" = "$before" ]'
flipw NOEVIA_RUST_MCP_CALLS 1 -; sandbox 05; : >"$FAKE/events"
run bash "$K/rollback-switch.sh" NOEVIA_RUST_MCP_CALLS
check "#2807: another project container recreated during a rollback's checks is a WARN (exit 3); the removal stays, no restore" '[ $rc = 3 ] && grep -q "^WARN other_container_changed:changed:/cowork-qa-sandbox-1" <<<"$out" && grep -q "warnings=\[other_container_changed:changed:/cowork-qa-sandbox-1 \]" <<<"$out" && ! grep -q RESTORE <<<"$out" && [ "$(ups)" = 1 ] && [ "$(files)" = "$before" ] && [ "$(cenv NOEVIA_RUST_MCP_CALLS)" = - ]'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -; d=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out"); tick 61; sandbox 07
run env CONFIRM_DRY="$d" bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -
check "#2807: the same during a forward flip warns, keeps the flip and exits 3 (verified with warnings)" '[ $rc = 3 ] && grep -q "^WARN other_container_changed:changed:/cowork-qa-sandbox-1" <<<"$out" && grep -q "^switch=verified_with_warnings NOEVIA_RUST_MCP_CALLS=\[1\]" <<<"$out" && ! grep -q RESTORE <<<"$out" && [ "$(cenv NOEVIA_RUST_MCP_CALLS)" = 1 ]'
printf 'echo 2 >"%s/c/cowork-egress-rs-1/RC"; echo 2026-01-01T06:06:06Z >"%s/c/cowork-egress-rs-1/Started"\n' "$FAKE" "$FAKE" >"$FAKE/on_sleep"
run bash "$K/rollback-switch.sh" NOEVIA_RUST_MCP_CALLS
check "#2807: an egress restart during a rollback's checks is named as a delta and only warns" '[ $rc = 3 ] && grep -q "^WARN egress_changed_during_check:cowork-egress-rs-1(restarts=1->2,status=running->running)" <<<"$out" && [ "$(files)" = "$before" ]'
flipw NOEVIA_RUST_MCP_CALLS 1 -; echo restarting >"$FAKE/c/cowork-web-1/Status"
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_DRIVE_TOOLS 1 -
check "a forward flip still refuses while web is not running" '[ $rc != 0 ] && grep -q switch_error=web_not_running <<<"$out"'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_MCP_CALLS
check "#2807: a rollback runs while web is not running (a crash-restart loop) and verifies" '[ $rc = 0 ] && grep -q "rollback while web is restarting" <<<"$out" && grep -q "^switch=verified NOEVIA_RUST_MCP_CALLS=\[-\]" <<<"$out" && [ "$(files)" = "$before" ]'
flipw NOEVIA_RUST_MCP_CALLS 1 -; echo 200 >"$FAKE/http_code"; : >"$FAKE/events"
run bash "$K/rollback-switch.sh" NOEVIA_RUST_MCP_CALLS; rm -f "$FAKE/http_code"
check "#2807: a rollback whose check of web fails keeps the switch removed, says so and exits 1 (no restore, one recreate)" '[ $rc = 1 ] && grep -q "^CHECK_FAILED reason=auth_not_denied" <<<"$out" && grep -q "^rollback=committed checks_failed=auth_not_denied" <<<"$out" && ! grep -qE "RESTORE|automatic_restore" <<<"$out" && [ "$(ups)" = 1 ] && [ "$(files)" = "$before" ] && [ "$(cenv NOEVIA_RUST_MCP_CALLS)" = - ]'
flipw NOEVIA_RUST_MCP_CALLS 1 -; touch "$FAKE/up_fail"
run bash "$K/rollback-switch.sh" NOEVIA_RUST_MCP_CALLS
check "#2807: a rollback whose recreate fails keeps the files without the switch" '[ $rc = 1 ] && grep -q "^rollback=committed checks_failed=web_up_failed" <<<"$out" && ! grep -q RESTORE <<<"$out" && [ "$(files)" = "$before" ]'
up web; echo exited >"$FAKE/c/cowork-egress-rs-1/Status"; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 1 -
check "a forward flip refuses when the egress is not running before the edit" '[ $rc != 0 ] && grep -q "switch_error=egress_not_running_before:cowork-egress-rs-1" <<<"$out"'
echo running >"$FAKE/c/cowork-egress-rs-1/Status"; flipw NOEVIA_RUST_MCP_CALLS 1 -; echo exited >"$FAKE/c/cowork-egress-rs-1/Status"; run bash "$K/rollback-switch.sh" NOEVIA_RUST_MCP_CALLS
check "a rollback with the egress not running says so and goes on" '[ $rc = 0 ] && grep -q "^NOTE cowork-egress-rs-1 is exited before the edit" <<<"$out" && grep -q "^switch=verified NOEVIA_RUST_MCP_CALLS=\[-\]" <<<"$out"'

run bash -c ". '$kit/lib.sh'; kit_conf '$kit/kit.conf.example' && echo \$CONF_ROLLBACK_VERSION"
check "kit.conf.example parses" '[ $rc = 0 ] && [ "$out" = fedcba9876543210fedcba9876543210fedcba98 ]'

# ---------------- rollback-web.sh ----------------
# cutover <name>: the state right after release V's cutover from OV (the cutover changed COWORK_VERSION only).
cutover() {
  setup "$1"; B=$S/backup; mkdir -p "$B" "$A/tools/preflight.bak.before-${V:0:7}"
  cp "$A/tools/preflight/"{check.php,diary-models-check.sh} "$A/tools/preflight.bak.before-${V:0:7}/"
  printf 'COWORK_VERSION=%s\nQA_TOKEN=%s\nDIARY_VERSION=qa-diary\nNOEVIA_RUST_RETRIEVAL=on\n' "$OV" "$SECRET" >"$B/.env"
  cp -p "$B/.env" "$A/config/.env.bak.before-${V:0:7}"; sha256sum "$A/egress-control/current.key" | cut -d' ' -f1 >"$B/key-before.sha256"
  (cd "$B" && sha256sum .env key-before.sha256 >SHA256SUMS)
  sed "s/^COWORK_VERSION=.*/COWORK_VERSION=$V/" "$B/.env" >"$A/config/.env"
  awk '{print} /NOEVIA_RUST_STATS:/{print "      NOEVIA_RUST_RETRIEVAL: ${NOEVIA_RUST_RETRIEVAL:-}"}' "$C/docker-compose.override.yml" >"$C/o" && mv "$C/o" "$C/docker-compose.override.yml"
  printf 'echo new\n' >"$A/tools/preflight/check.php"
  # The target release tree: its front reads retrieval and MCP calls, its Core those and Drive tools; no Code executor
  # unless asked.
  mkdir -p "$A/releases/$OV/rs/bins/noevia-server/src" "$A/releases/$OV/rs/crates" "$A/releases/$OV/core/server"
  printf 'const A: &str = "NOEVIA_RUST_RETRIEVAL";\nconst B: &str = "NOEVIA_RUST_MCP_CALLS";\n' >"$A/releases/$OV/rs/bins/noevia-server/src/config.rs"
  printf "const r = process.env.NOEVIA_RUST_RETRIEVAL;\nconst m = env.NOEVIA_RUST_MCP_CALLS === '1';\nconst d = process.env['NOEVIA_RUST_DRIVE_TOOLS'];\n" >"$A/releases/$OV/core/server/index.cjs"
  up web; ln -sfn "$A/releases/$V" "$A/current"
}
later() { printf '%s=%s\n' "$1" "$2" >>"$A/config/.env"; [ "${3:-}" = web ] && awk -v l="      $1: \${$1:-}" '{print} /NOEVIA_RUST_STATS:/{print l}' "$C/docker-compose.override.yml" >"$C/o" && mv "$C/o" "$C/docker-compose.override.yml"; up web; }
rbw() { run bash "$K/rollback-web.sh" "$@"; }

# ---------------- strict switch values (#3208) ----------------
SV=qa-strict-secret-7
setup v1; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3208: check-env-values.sh passes a .env with no switch" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
cp "$A/config/.env" "$S/env.keep"
for good in "NOEVIA_RUST_DRIVE_TOOLS=1" "NOEVIA_RUST_DRIVE_TOOLS=" "export NOEVIA_RUST_DRIVE_TOOLS=1" "NOEVIA_RUST_RETRIEVAL=shadow" "NOEVIA_RUST_RETRIEVAL=on" "NOEVIA_CHAT_EXECUTOR=native:qa-member-0001" "# NOEVIA_RUST_DRIVE_TOOLS=true" "QA_OTHER=true" "NOEVIA_RUST_DRIVE_TOOLS=0" "export NOEVIA_RUST_DRIVE_TOOLS=0"; do
  cp "$S/env.keep" "$A/config/.env"; printf '%s\n' "$good" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "#3208: [$good] is accepted" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
done
for bad in "NOEVIA_RUST_RETRIEVAL=0" "NOEVIA_CHAT_EXECUTOR=0" "NOEVIA_RUST_SUPERVISOR=true" "NOEVIA_RUST_SUPERVISOR_ACK=on" "NOEVIA_RUST_DRIVE_TOOLS=00" "NOEVIA_RUST_DRIVE_TOOLS=true" "NOEVIA_RUST_DRIVE_TOOLS=on" "NOEVIA_RUST_DRIVE_TOOLS= 1" "NOEVIA_RUST_DRIVE_TOOLS=1 " "NOEVIA_RUST_DRIVE_TOOLS=\"1\"" "NOEVIA_RUST_DRIVE_TOOLS=$SV" "NOEVIA_RUST_RETRIEVAL=1" "NOEVIA_RUST_RETRIEVAL=off" "NOEVIA_CHAT_EXECUTOR=node" "NOEVIA_CODE_EXECUTOR=1"; do
  cp "$S/env.keep" "$A/config/.env"; printf '%s\n' "$bad" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "#3208: [${bad%%=*}=<${#bad}>] is refused by name, the value is not printed" '[ $rc = 1 ] && grep -q "^env_values=REFUSED keys=\[${bad%%=*}\]" <<<"$out" && ! grep -qF "$SV" <<<"$out"'
done
cp "$S/env.keep" "$A/config/.env"; printf 'NOEVIA_RUST_DRIVE_TOOLS=1\nNOEVIA_RUST_DRIVE_TOOLS=true\nNOEVIA_RUST_MCP_CALLS=0\nNOEVIA_RUST_MCP_CALLS=on\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3208: every line of a key counts (a later duplicate), and every bad key is named once" '[ $rc = 1 ] && grep -qF "keys=[NOEVIA_RUST_DRIVE_TOOLS NOEVIA_RUST_MCP_CALLS]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; mv "$K/web-switches.txt" "$K/ws.off"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#3208: a missing switch table refuses (a check without its table never passes)" '[ $rc = 64 ] && grep -q env_values_error=table_or_env_unreadable <<<"$out"'
mv "$K/ws.off" "$K/web-switches.txt"; run bash "$K/check-env-values.sh" "$S/none.env"
check "#3208: a missing .env refuses" '[ $rc = 64 ] && grep -q env_values_error=env_unreadable <<<"$out"'
# #3958: the gate's lane tokens are 16 to 256 printable characters (the gate refuses to start otherwise); names only.
setup tk; cp "$A/config/.env" "$S/env.keep"
for good in "INFERENCE_GATE_AGENT_TOKEN=qa-agent-lane-0123" "INFERENCE_GATE_HERMES_AGENT_TOKEN=$(printf 'h%.0s' $(seq 256))" "INFERENCE_GATE_USER_TOKEN="; do
  cp "$S/env.keep" "$A/config/.env"; printf '%s\n' "$good" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "#3958: ${good%%=*}=<${#good}> is accepted" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
done
for bad in "INFERENCE_GATE_AGENT_TOKEN=qa-short-012345" "INFERENCE_GATE_HERMES_AGENT_TOKEN=$(printf 'h%.0s' $(seq 257))" "INFERENCE_GATE_USER_TOKEN=qa user lane 0123456"; do
  cp "$S/env.keep" "$A/config/.env"; printf '%s\n' "$bad" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "#3958: ${bad%%=*}=<${#bad}> is refused by name, the value is not printed" '[ $rc = 1 ] && grep -qF "env_values=REFUSED tokens=[${bad%%=*}]" <<<"$out" && ! grep -qF "${bad#*=}" <<<"$out"'
done
cp "$S/env.keep" "$A/config/.env"
setup v2; printf 'NOEVIA_RUST_DRIVE_TOOLS=true\n' >>"$A/config/.env"; before=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#3208: switch.sh refuses a forward flip while another switch holds a non-strict value, before any edit" '[ $rc != 0 ] && grep -q "switch_error=env_switch_value_not_strict:NOEVIA_RUST_DRIVE_TOOLS" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS true -
check "#3208: a forward flip to a value other than the row's is refused (no true, no 0)" '[ $rc = 64 ] && grep -q switch_error=value_refused <<<"$out"'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_MCP_CALLS 0 -
check "#3208: and 0 is refused too" '[ $rc = 64 ] && grep -q switch_error=value_refused <<<"$out"'
setup v3; later NOEVIA_RUST_DRIVE_TOOLS true web; run bash "$K/rollback-switch.sh" NOEVIA_RUST_DRIVE_TOOLS
check "#3208: recovery: rollback-switch.sh removes a switch line whose value is not one its row allows" '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_RUST_DRIVE_TOOLS=\[-\]" <<<"$out" && ! grep -q "^NOEVIA_RUST_DRIVE_TOOLS" "$A/config/.env"'
setup v4; later NOEVIA_RUST_DRIVE_TOOLS true web; run env ROLLBACK=1 bash "$K/switch.sh" NOEVIA_RUST_DRIVE_TOOLS 1 true
check "#3208: a rollback still cannot set a value" '[ $rc = 64 ] && grep -q rollback_only_removes <<<"$out"'
cutover v5; later NOEVIA_RUST_MCP_CALLS true web; rbw "$B"
check "#3208: a web rollback names a kept non-strict switch as a warning and goes on, without the value" '[ $rc = 0 ] && grep -qF "rollback_warns_non_strict_switch_values=[NOEVIA_RUST_MCP_CALLS]" <<<"$out" && grep -q "^rollback=verified" <<<"$out"'
cutover v6; later NOEVIA_RUST_MCP_CALLS 1 web; rbw "$B"
check "#3208: a web rollback with only strict values prints no such warning" '[ $rc = 0 ] && ! grep -q rollback_warns_non_strict <<<"$out"'

cutover r1; rbw "$B"
check "rollback with no later change: verified, old image, old ready version" '[ $rc = 0 ] && grep -q "^rollback=verified" <<<"$out" && [ "$(cat "$FAKE/c/cowork-web-1/Image")" = "$OID" ]'
check "with no later change the .env is byte-identical to the pre-cutover backup" 'cmp -s "$A/config/.env" "$B/.env"'
check "preflight files and current come back" '[ "$(cat "$A/tools/preflight/check.php")" = "echo check" ] && [ "$(readlink "$A/current")" = "$A/releases/$OV" ]'
check "the rollback output carries the clock time and no .env value" 'grep -q "2026-11-20T12:00:00Z" <<<"$out" && ! grep -qF "$SECRET" <<<"$out"'

cutover r2; later NOEVIA_RUST_MCP_CALLS 1 web; later DIARY_RUST_ANSWER shadow; rbw "$B"
check "later flips survive the release rollback and are named (#2633)" '[ $rc = 0 ] && grep -qF "rollback_env_keeps_later_changes=[DIARY_RUST_ANSWER NOEVIA_RUST_MCP_CALLS ]" <<<"$out" && grep -qx "NOEVIA_RUST_MCP_CALLS=1" "$A/config/.env" && grep -qx "DIARY_RUST_ANSWER=shadow" "$A/config/.env"'
check "only COWORK_VERSION went back" '[ "$(diff <(grep -v "^COWORK_VERSION=" "$A/config/.env.bak.before-${V:0:7}") <(grep -v "^COWORK_VERSION=" "$A/config/.env") | grep -c "^>")" = 2 ] && grep -qx "COWORK_VERSION=$OV" "$A/config/.env" && [ "$(cenv NOEVIA_RUST_MCP_CALLS)" = 1 ]'

cutover r3; later NOEVIA_CODE_EXECUTOR rust web; envh=$(h "$A/config/.env" "$C/docker-compose.override.yml"); : >"$FAKE/events"; rbw "$B"
check "a rollback onto a front without the Code executor refuses while NOEVIA_CODE_EXECUTOR=rust (#2638)" '[ $rc != 0 ] && grep -qF "target_cannot_run_switches=[NOEVIA_CODE_EXECUTOR ]" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$envh" ] && ! grep -q "^up" "$FAKE/events"'
DRY=1 rbw "$B" --drop-unsupported
check "DRY with --drop-unsupported names the change and changes nothing" '[ $rc = 0 ] && grep -q "DRY: .env keys that would change: \[COWORK_VERSION NOEVIA_CODE_EXECUTOR \]; override lines removed: 1" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$envh" ]'
rbw "$B" --drop-unsupported
check "--drop-unsupported removes the switch's .env and override lines, then verifies" '[ $rc = 0 ] && grep -q "dropped_switches=\[NOEVIA_CODE_EXECUTOR \]" <<<"$out" && ! grep -q NOEVIA_CODE_EXECUTOR "$A/config/.env" "$C/docker-compose.override.yml" && [ "$(cenv NOEVIA_CODE_EXECUTOR)" = - ] && grep -qx "NOEVIA_RUST_RETRIEVAL=on" "$A/config/.env"'

cutover r4; later NOEVIA_CODE_EXECUTOR rust web
printf 'fn x() { let s = Some("rust"); }\n' >"$A/releases/$OV/rs/bins/noevia-server/src/code_routes.rs"
printf 'const s = "NOEVIA_CODE_EXECUTOR";\n' >"$A/releases/$OV/rs/bins/noevia-server/src/lib.rs"; printf "x === 'NOEVIA_CODE_EXECUTOR'\n" >"$A/releases/$OV/core/server/rust-code-executor.cjs"
rbw "$B"
check "a target code_routes.rs without the switch constant still refuses (#2639: exact marker)" '[ $rc != 0 ] && grep -qF "target_cannot_run_switches=[NOEVIA_CODE_EXECUTOR ]" <<<"$out"'
printf 'pub const SWITCH: &str = "NOEVIA_CODE_EXECUTOR";\n' >"$A/releases/$OV/rs/bins/noevia-server/src/code_routes.rs"; rbw "$B"
check "a target that runs the Code executor keeps the switch" '[ $rc = 0 ] && grep -qx "NOEVIA_CODE_EXECUTOR=rust" "$A/config/.env" && grep -qF "kept_later_keys=[NOEVIA_CODE_EXECUTOR ]" <<<"$out"'

cutover r5; later NOEVIA_RUST_DRIVE_TOOLS 1 web; rbw "$B"
check "a later switch the target's front does not name is refused too (a stale line)" '[ $rc != 0 ] && grep -qF "target_cannot_run_switches=[NOEVIA_RUST_DRIVE_TOOLS ]" <<<"$out"'
sed -i '/^NOEVIA_RUST_DRIVE_TOOLS=/d' "$A/config/.env"; rbw "$B"
check "an override line without its .env line is named as stale" '[ $rc = 0 ] && grep -qF "stale_override_lines=[NOEVIA_RUST_DRIVE_TOOLS ]" <<<"$out"'

# noevia#3173: a switch already live (same value) before the cutover is put back, even if the target tree does not name it.
cutover r5b; printf 'NOEVIA_RUST_DRIVE_TOOLS=1\n' >>"$B/.env"; cp -p "$B/.env" "$A/config/.env.bak.before-${V:0:7}"; (cd "$B" && sha256sum .env key-before.sha256 >SHA256SUMS); later NOEVIA_RUST_DRIVE_TOOLS 1 web; rbw "$B"
check "a switch with its pre-cutover value is not refused (#3173) and is named" '[ $rc = 0 ] && grep -qF "rollback_keeps_pre_cutover_switches=[NOEVIA_RUST_DRIVE_TOOLS ]" <<<"$out" && grep -qx "NOEVIA_RUST_DRIVE_TOOLS=1" "$A/config/.env" && grep -q "^rollback=verified" <<<"$out"'
cutover r5c; printf 'NOEVIA_RUST_DRIVE_TOOLS=1\n' >>"$B/.env"; cp -p "$B/.env" "$A/config/.env.bak.before-${V:0:7}"; (cd "$B" && sha256sum .env key-before.sha256 >SHA256SUMS); later NOEVIA_RUST_DRIVE_TOOLS shadow web; rbw "$B"
check "a switch whose value changed after the cutover is still checked against the target (#3173)" '[ $rc != 0 ] && grep -qF "target_cannot_run_switches=[NOEVIA_RUST_DRIVE_TOOLS ]" <<<"$out"'

cutover r6; sed -i "s/^COWORK_VERSION=.*/COWORK_VERSION=$OV/" "$A/config/.env"; rbw "$B"
check "a live .env that does not name the release is refused" '[ $rc != 0 ] && grep -q "live_env_not_release_1111111" <<<"$out"'
cutover r7; echo tampered >>"$B/.env"; rbw "$B"
check "a backup that fails its checksums is refused" '[ $rc != 0 ] && grep -q backup_checksums <<<"$out"'
cutover r10; touch "$FAKE/up_fail"; rbw "$B"
check "a rollback that fails after its commit says so and how to resume" '[ $rc != 0 ] && grep -q "rollback_error=after_commit" <<<"$out" && grep -qx "COWORK_VERSION=$OV" "$A/config/.env"'
: >"$FAKE/events"; DRY=1 rbw "$B"
check "DRY on an interrupted rollback says it would resume and changes nothing" '[ $rc = 0 ] && grep -q "DRY: would resume" <<<"$out" && ! grep -q "^up" "$FAKE/events" && [ -e "$F/rollback-web-${V:0:7}.committed" ]'
echo "2026-01-01T09:09:09Z" >"$FAKE/c/cowork-egress-rs-1/Started"
rbw "$B"
check "the same command run again resumes and verifies" '[ $rc = 0 ] && grep -q "resuming the rollback committed earlier" <<<"$out" && grep -q "^rollback=verified" <<<"$out" && cmp -s "$A/config/.env" "$B/.env" && [ ! -e "$F/rollback-web-${V:0:7}.committed" ]'
check "an egress restart before the resume is named, not blamed on the rollback" 'grep -q "NOTE: cowork-egress-rs-1 restarted or changed since the interrupted run" <<<"$out"'
# (made by a read-only Compose directory: root ignores that, so this pair of cases runs only as a normal user)
if [ "$(id -u)" != 0 ]; then
cutover r14; later NOEVIA_CODE_EXECUTOR rust web; chmod a-w "$C"; rbw "$B" --drop-unsupported; chmod u+w "$C"
check "an interruption between the .env and the override move reports after_commit" '[ $rc != 0 ] && grep -q "rollback_error=after_commit" <<<"$out" && ! grep -q NOEVIA_CODE_EXECUTOR "$A/config/.env" && grep -q NOEVIA_CODE_EXECUTOR "$C/docker-compose.override.yml"'
rbw "$B"
check "the resume finishes the override edit and reports the dropped switch" '[ $rc = 0 ] && grep -q "override edit finished" <<<"$out" && ! grep -q NOEVIA_CODE_EXECUTOR "$C/docker-compose.override.yml" && grep -qF "dropped_switches=[NOEVIA_CODE_EXECUTOR ]" <<<"$out"'
fi
rbw "$B"
check "#3415: after a finished rollback a third run verifies already_rolled_back=yes without rewriting" '[ $rc = 0 ] && grep -q "^rollback=verified already_rolled_back=yes" <<<"$out" && ! grep -q "^files committed" <<<"$out"'
cutover r11; touch "$FAKE/up_fail"; rbw "$B"; echo QA_HAND_EDIT=1 >>"$A/config/.env"; rbw "$B"
check "no resume over files changed after the interrupted run" '[ $rc != 0 ] && grep -q committed_env_changed_since_the_interrupted_run <<<"$out"'
cutover r12; rm "$A/tools/preflight.bak.before-${V:0:7}/diary-models-check.sh"; envh=$(h "$A/config/.env"); rbw "$B"
check "a missing preflight backup file is refused before anything is committed" '[ $rc != 0 ] && grep -q "missing_pf_bak:diary-models-check.sh" <<<"$out" && [ "$(h "$A/config/.env")" = "$envh" ]'
cutover r13; later NOEVIA_RUST_DRIVE_TOOLS 1 web; printf 'const X: &str = "NOEVIA_RUST_DRIVE_TOOLSX";\n' >"$A/releases/$OV/rs/bins/noevia-server/src/edit.rs"; mkdir -p "$A/releases/$OV/rs/bins/noevia-server/src/tests"; printf 'const K: &str = "NOEVIA_RUST_DRIVE_TOOLS";\n' >"$A/releases/$OV/rs/bins/noevia-server/src/tests/t.rs"; rbw "$B"
check "a longer key name or a test file does not count as the front reading the switch" '[ $rc != 0 ] && grep -qF "target_cannot_run_switches=[NOEVIA_RUST_DRIVE_TOOLS ]" <<<"$out"'
# #2686: only code lines of the side web-switches.txt names count: no comment, no Rust test module, no tests.rs, no other
# binary; a key Core alone reads is kept when the target's Core reads it.
cutover r15; later NOEVIA_RUST_DRIVE_TOOLS 1 web; R=$A/releases/$OV/rs; mkdir -p "$R/bins/noevia-server/src/drive" "$R/bins/web-supervisor/src" "$R/crates/qa/src"
printf '// reads "NOEVIA_RUST_DRIVE_TOOLS"\n/* "NOEVIA_RUST_DRIVE_TOOLS"\n "NOEVIA_RUST_DRIVE_TOOLS" */\nfn a() {} // "NOEVIA_RUST_DRIVE_TOOLS"\n#[cfg(test)]\nmod tests {\n    const K: &str = "NOEVIA_RUST_DRIVE_TOOLS";\n}\n' >"$R/bins/noevia-server/src/drive.rs"
printf 'const K: &str = "NOEVIA_RUST_DRIVE_TOOLS";\n' >"$R/bins/noevia-server/src/drive/tests.rs"; printf 'const K: &str = "NOEVIA_RUST_DRIVE_TOOLS";\n' >"$R/bins/web-supervisor/src/main.rs"
printf '//! "NOEVIA_RUST_DRIVE_TOOLS"\n' >"$R/crates/qa/src/lib.rs"; rbw "$B"
check "#2686: comments, a trailing comment, a test module, tests.rs and another binary do not count as the front reading a key" '[ $rc != 0 ] && grep -qF "target_cannot_run_switches=[NOEVIA_RUST_DRIVE_TOOLS ]" <<<"$out"'
printf 'pub fn on() -> bool { std::env::var("NOEVIA_RUST_DRIVE_TOOLS").is_ok() } // "x"\n' >"$R/crates/qa/src/lib.rs"; rbw "$B"
check "#2686: a code line in a crate does count" '[ $rc = 0 ] && grep -qF "kept_later_keys=[NOEVIA_RUST_DRIVE_TOOLS ]" <<<"$out"'
cutover r16; echo 'NOEVIA_QA_CORE_ONLY ^1$ core' >>"$K/web-switches.txt"; later NOEVIA_QA_CORE_ONLY 1 web; Q=$A/releases/$OV/core/server
printf '// NOEVIA_QA_CORE_ONLY=1 makes the front ...\n' >>"$A/releases/$OV/rs/bins/noevia-server/src/config.rs"; printf "const q = process.env.NOEVIA_QA_CORE_ONLY === '1'; // \"NOEVIA_QA_CORE_ONLYX\"\n" >"$Q/rust-qa.cjs"; rbw "$B"
check "#2686: a switch Core alone reads is kept when the target's Core reads it (the front names it only in a comment)" '[ $rc = 0 ] && grep -qF "kept_later_keys=[NOEVIA_QA_CORE_ONLY ]" <<<"$out" && grep -qx "NOEVIA_QA_CORE_ONLY=1" "$A/config/.env"'
cutover r17; echo 'NOEVIA_QA_CORE_ONLY ^1$ core' >>"$K/web-switches.txt"; later NOEVIA_QA_CORE_ONLY 1 web; Q=$A/releases/$OV/core/server; mkdir -p "$Q/test"
printf 'const q = "NOEVIA_QA_CORE_ONLY";\n' >>"$A/releases/$OV/rs/bins/noevia-server/src/config.rs"; printf "// process.env.NOEVIA_QA_CORE_ONLY\n/**\n * env.NOEVIA_QA_CORE_ONLY\n */\n" >"$Q/rust-qa.cjs"
printf "process.env.NOEVIA_QA_CORE_ONLY\n" >"$Q/rust-qa.test.cjs"; printf "process.env.NOEVIA_QA_CORE_ONLY\n" >"$Q/test/helper.cjs"; rbw "$B"
check "#2686: Core comments, a .test.cjs and a test/ helper do not count, and the front reading a Core-only key does not either" '[ $rc != 0 ] && grep -qF "target_cannot_run_switches=[NOEVIA_QA_CORE_ONLY ]" <<<"$out"'
cutover r8; ( exec 9>>"$F/.switch.lock"; flock 9; DRY=1 bash "$K/rollback-web.sh" "$B" >"$S/locked.out" 2>&1 ); out=$(cat "$S/locked.out")
check "#3415: DRY=1 rollback-web.sh refuses at once while a flip holds the lock" 'grep -q rollback_error=locked_by_a_flip <<<"$out"'
cutover r9; rm -rf "$A/releases/$OV/rs"; rbw "$B"
check "an unreadable target tree is refused" '[ $rc != 0 ] && grep -q target_tree_unreadable <<<"$out"'

# ---------------- noevia#3586: the sealed backup format (no .env copy in the backup) ----------------
# cutover_new <name>: as cutover, but the backup is what a sealed cutover writes: env.sha256 + release-keys.env from
# seal-backup.sh env (no .env), SHA256SUMS over the records. The pre-cutover .env exists only on the SSD (.env.bak.before-<id>).
cutover_new() {
  cutover "$1"; cp "$(dirname "$kit")/backups/encrypt-lib.sh" "$K/"
  mv "$B/.env" "$S/pre.env"; bash "$K/seal-backup.sh" "$B" env "$S/pre.env" >/dev/null || return 1
  (cd "$B" && sha256sum env.sha256 release-keys.env key-before.sha256 >SHA256SUMS)
}
bls() { (cd "$B" && ls -1A | LC_ALL=C sort | tr '\n' ' '); }
cutover_new s86n1; run bash "$K/seal-backup.sh" "$B" envcheck "$A/config/.env.bak.before-${V:0:7}"
check "#3586: the SSD .env.bak.before-<id> is the .env env.sha256 names (what the cutover's envcheck asserts)" '[ $rc = 0 ]'
check "#3586: the sealed backup holds no .env and no value but the release key" '[ "$(bls)" = "SHA256SUMS env.sha256 key-before.sha256 release-keys.env " ] && [ "$(cat "$B/release-keys.env")" = "COWORK_VERSION=$OV" ] && ! grep -rqF "$SECRET" "$B"'
rbw "$B"
check "#3586: rollback-web.sh reads the new format: verified, .env byte-identical to the SSD copy, no value printed" '[ $rc = 0 ] && grep -qx backup_format=env_hash <<<"$out" && grep -q "^rollback=verified" <<<"$out" && cmp -s "$A/config/.env" "$A/config/.env.bak.before-${V:0:7}" && ! grep -qF "$SECRET" <<<"$out"'
check "#3586: the rollback wrote nothing into the backup; its pre-rollback copies are on the SSD, 0600" '[ "$(bls)" = "SHA256SUMS env.sha256 key-before.sha256 release-keys.env " ] && [ "$(stat -c %a "$A/config/.env.pre-rollback-${V:0:7}")" = 600 ] && [ -f "$A/config/override.pre-rollback-${V:0:7}.yml" ]'
cutover s86old; rbw "$B"
check "#3586: the old format (a .env copy in the backup) is still read" '[ $rc = 0 ] && grep -qx backup_format=env_copy <<<"$out" && grep -q "^rollback=verified" <<<"$out"'
cutover_new s86n2; later NOEVIA_RUST_MCP_CALLS 1 web; rbw "$B"
check "#3586: new format: later flips are kept and named, only the release key goes back" '[ $rc = 0 ] && grep -qF "rollback_env_keeps_later_changes=[NOEVIA_RUST_MCP_CALLS ]" <<<"$out" && grep -qx "COWORK_VERSION=$OV" "$A/config/.env" && grep -qx "NOEVIA_RUST_MCP_CALLS=1" "$A/config/.env"'
cutover_new s86n3; echo QA_LATE=1 >>"$A/config/.env.bak.before-${V:0:7}"; eh=$(h "$A/config/.env" "$C/docker-compose.override.yml"); : >"$FAKE/events"; rbw "$B"
check "#3586: an SSD .env copy that does not hash to env.sha256 is refused before anything changes" '[ $rc != 0 ] && grep -q rollback_error=env_bak_mismatch <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$eh" ] && ! grep -q "^up" "$FAKE/events"'
cutover_new s86n4; printf 'COWORK_VERSION=%s\n' "$V" >"$B/release-keys.env"; (cd "$B" && sha256sum env.sha256 release-keys.env key-before.sha256 >SHA256SUMS); eh=$(h "$A/config/.env"); rbw "$B"
check "#3586: release-keys.env that disagrees with the SSD copy is refused by key name" '[ $rc != 0 ] && grep -q "rollback_error=release_keys_mismatch:COWORK_VERSION" <<<"$out" && [ "$(h "$A/config/.env")" = "$eh" ]'
cutover_new s86n5; mv "$A/config/.env.bak.before-${V:0:7}" "$S/gone.env"; eh=$(h "$A/config/.env"); rbw "$B"
check "#3586: with the SSD copy missing the new format cannot roll back: refused, nothing changed" '[ $rc != 0 ] && grep -q rollback_error=missing_bak <<<"$out" && [ "$(h "$A/config/.env")" = "$eh" ]'
cutover_new s86n6; mv "$B/env.sha256" "$S/"; (cd "$B" && sha256sum release-keys.env key-before.sha256 >SHA256SUMS); rbw "$B"
check "#3586: a backup with neither a .env copy nor env.sha256 is refused by name" '[ $rc != 0 ] && grep -q rollback_error=backup_has_no_env_record <<<"$out"'
cutover_new s86n7; echo tampered >>"$B/release-keys.env"; rbw "$B"
check "#3586: the new-format records are covered by SHA256SUMS" '[ $rc != 0 ] && grep -q rollback_error=backup_checksums <<<"$out"'
cutover_new s86n8; touch "$FAKE/up_fail"; rbw "$B"; rm -f "$FAKE/up_fail"; echo "2026-01-01T09:09:09Z" >"$FAKE/c/cowork-egress-rs-1/Started"; rbw "$B"
check "#3586: new format: an interrupted rollback resumes and verifies; still nothing written into the backup" '[ $rc = 0 ] && grep -q "resuming the rollback committed earlier" <<<"$out" && grep -q "^rollback=verified" <<<"$out" && [ "$(bls)" = "SHA256SUMS env.sha256 key-before.sha256 release-keys.env " ]'

# ---------------- check-switch-rows.sh (#2808) ----------------
# tree <name>: a release tree whose front reads "NOEVIA_QA_FRONT" and whose Core reads NOEVIA_QA_CORE and NOEVIA_QA_BOTH.
tree() { S=$work/$1; R=$S/tree; mkdir -p "$R/rs/bins/noevia-server/src" "$R/rs/crates/qa/src" "$R/core/server"
  printf 'pub const SWITCH: &str = "NOEVIA_QA_FRONT";\n' >"$R/rs/bins/noevia-server/src/qa.rs"; printf 'fn b() { let _ = std::env::var("NOEVIA_QA_BOTH"); }\n' >"$R/rs/crates/qa/src/lib.rs"
  printf "const c = process.env.NOEVIA_QA_CORE === '1';\nconst b = env.NOEVIA_QA_BOTH;\n" >"$R/core/server/index.cjs"
  printf 'NOEVIA_QA_FRONT ^1$ front\nNOEVIA_QA_CORE ^1$ core\nNOEVIA_QA_BOTH ^(shadow|on)$ both\n' >"$S/ws.txt"; printf '# rows\nNOEVIA_QA_FRONT rs/bins/noevia-server/src/qa.rs pub const SWITCH: &str = "NOEVIA_QA_FRONT";\n' >"$S/sc.txt"; }
rows() { run env KIT_WEB_SWITCHES="$S/ws.txt" KIT_SWITCH_CODE="$S/sc.txt" bash "$kit/check-switch-rows.sh" "$R"; }
# ---------------- supervisor-script side (#3201) ----------------
supsh() { mkdir -p "$R/noevia/build"; printf '%s\n' "$@" >"$R/noevia/build/web-supervisor.sh"; }
tree s1; printf 'NOEVIA_QA_SUP ^1$ supervisor\nNOEVIA_QA_SUP_ACK ^1$ supervisor\n' >>"$S/ws.txt"
supsh 'strict_switch NOEVIA_QA_SUP   # comment' 'if [ "${NOEVIA_QA_SUP_ACK:-}" = 1 ]; then :; fi' '# NOEVIA_QA_LATER is only a comment'; rows
check "#3201: a key read as a whole word by the supervisor script is a supervisor-side row" '[ $rc = 0 ] && grep -q "^row ok NOEVIA_QA_SUP side=supervisor" <<<"$out" && grep -q "^row ok NOEVIA_QA_SUP_ACK side=supervisor" <<<"$out" && grep -q "^rows=ok web_switch_rows=5" <<<"$out"'
tree s2; printf 'NOEVIA_QA_SUP ^1$ front\n' >>"$S/ws.txt"; supsh 'strict_switch NOEVIA_QA_SUP'; rows
check "#3201: a supervisor key declared front is refused and shows what reads it" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_QA_SUP declared=front code_reads=supervisor" <<<"$out"'
tree s3; printf 'NOEVIA_QA_SUP ^1$ supervisor\nNOEVIA_QA_SUP_X ^1$ supervisor\n' >>"$S/ws.txt"; supsh 'echo "$NOEVIA_QA_SUP_XL"' '# NOEVIA_QA_SUP' 'strict_switch NOEVIA_QA_SUP_NODE' 'x=1 # NOEVIA_QA_SUP_X'; rows
check "#3201: a look-alike (_NODE, _XL), a comment and a trailing comment never count as reading the key" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_QA_SUP declared=supervisor code_reads=none" <<<"$out" && grep -q "^ROW_WRONG NOEVIA_QA_SUP_X declared=supervisor code_reads=none" <<<"$out"'
tree s4; printf 'NOEVIA_QA_SUP ^1$ supervisor\n' >>"$S/ws.txt"; rows
check "#3201: a tree without the supervisor script reads nothing there" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_QA_SUP declared=supervisor code_reads=none" <<<"$out"'
tree s5; printf 'NOEVIA_QA_SUP ^1$ supervisor\nNOEVIA_QA_FRONT2 ^1$ front\n' >>"$S/ws.txt"; supsh 'strict_switch NOEVIA_QA_SUP'; printf 'pub const S: &str = "NOEVIA_QA_SUP"; const T: &str = "NOEVIA_QA_FRONT2";\n' >>"$R/rs/bins/noevia-server/src/qa.rs"; rows
check "#3201: a key the supervisor script and the front both read is not a plain row of either side" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_QA_SUP declared=supervisor code_reads=supervisor+front" <<<"$out" && grep -q "^row ok NOEVIA_QA_FRONT2 side=front" <<<"$out"'
# the repo's own supervisor script and the shipped rows: SUPERVISOR is read there; the front's NODE key is not a row
tree s6; mkdir -p "$R/noevia/build"; sup_src=${SUPERVISOR_SH:-$kit/../../build/web-supervisor.sh}; [ -f "$sup_src" ] || sup_src=$here/../../../build/web-supervisor.sh; cp "$sup_src" "$R/noevia/build/web-supervisor.sh"
check "#3201: the shipped web-switches.txt carries both supervisor rows, default hold in held-switches.txt" 'grep -qx "NOEVIA_RUST_SUPERVISOR ^1\$ supervisor" "$kit/web-switches.txt" && grep -qx "NOEVIA_RUST_SUPERVISOR_ACK ^1\$ supervisor" "$kit/web-switches.txt"'
run bash -c ". '$kit/lib.sh'; kit_reads_sides '$R' NOEVIA_RUST_SUPERVISOR; kit_reads_sides '$R' NOEVIA_RUST_SUPERVISOR_NODE"
check "#3201: this repo's web-supervisor.sh is read as the supervisor side for SUPERVISOR and for its NODE key separately" '[ "$(sed -n 1p <<<"$out")" = supervisor ] && [ "$(sed -n 2p <<<"$out")" = supervisor ]'
cutover r30; echo 'NOEVIA_QA_SUP ^1$ supervisor' >>"$K/web-switches.txt"; later NOEVIA_QA_SUP 1 web; mkdir -p "$A/releases/$OV/noevia/build"; printf 'strict_switch NOEVIA_QA_SUP_OTHER\n' >"$A/releases/$OV/noevia/build/web-supervisor.sh"; rbw "$B"
check "#3201: a rollback onto a release whose supervisor script does not read a set supervisor key is refused" '[ $rc != 0 ] && grep -qF "target_cannot_run_switches=[NOEVIA_QA_SUP ]" <<<"$out"'
cutover r31; echo 'NOEVIA_QA_SUP ^1$ supervisor' >>"$K/web-switches.txt"; later NOEVIA_QA_SUP 1 web; mkdir -p "$A/releases/$OV/noevia/build"; printf 'strict_switch NOEVIA_QA_SUP\n' >"$A/releases/$OV/noevia/build/web-supervisor.sh"; rbw "$B"
check "#3201: a rollback onto a release whose supervisor script reads it keeps the key" '[ $rc = 0 ] && grep -qF "kept_later_keys=[NOEVIA_QA_SUP ]" <<<"$out"'

tree c1; rows
check "#2808: rows read on exactly their side pass" '[ $rc = 0 ] && grep -q "^rows=ok web_switch_rows=3 switch_code_rows=1" <<<"$out" && grep -q "^code rows ok NOEVIA_QA_FRONT" <<<"$out"'
echo 'NOEVIA_QA_FRON ^1$ front' >>"$S/ws.txt"; rows
check "#2808: a mistyped key is refused and named (nothing reads it)" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_QA_FRON declared=front code_reads=none" <<<"$out" && grep -q "^rows=refused" <<<"$out"'
tree c2; sed -i "s/^NOEVIA_QA_BOTH .*/NOEVIA_QA_BOTH ^on\$ front/; s/^NOEVIA_QA_CORE .*/NOEVIA_QA_CORE ^1\$ both/" "$S/ws.txt"; rows
check "#2808: a side that is not the code's is refused both ways" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_QA_BOTH declared=front code_reads=both" <<<"$out" && grep -q "^ROW_WRONG NOEVIA_QA_CORE declared=both code_reads=core" <<<"$out"'
tree c3; printf 'NOEVIA_QA_LATE ^1$ front\n' >>"$S/ws.txt"; printf '// "NOEVIA_QA_LATE"\n#[cfg(test)]\nmod tests { const K: &str = "NOEVIA_QA_LATE"; }\n' >"$R/rs/bins/noevia-server/src/late.rs"; mkdir -p "$R/rs/bins/web-supervisor/src"; printf '"NOEVIA_QA_LATE"\n' >"$R/rs/bins/web-supervisor/src/main.rs"; rows
check "#2808: a key named only in comments, a test module or another binary is read by nothing" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_QA_LATE declared=front code_reads=none" <<<"$out"'
tree c4; printf 'NOEVIA_QA_FRONT rs/bins/noevia-server/src/qa.rs pub const SWITCH: &str = "NOEVIA_QA_FRONTX";\nNOEVIA_QA_NOPE core/server/x.cjs\n' >>"$S/sc.txt"; rows
check "#2808: a switch-code row that does not hold, or names an unknown key, is refused" '[ $rc = 1 ] && grep -q "^CODE_ROW_FAILS NOEVIA_QA_FRONT" <<<"$out" && grep -q "^CODE_ROW_KEY_UNKNOWN NOEVIA_QA_NOPE" <<<"$out"'
tree c5; printf 'NOEVIA_QA_FRONT ^1$\nNOEVIA_QA_CORE ^1$ core\n' >>"$S/ws.txt"; rows
check "#2808: a row without its side, and a repeated row, are refused" '[ $rc = 1 ] && grep -q "^ROW_UNREADABLE NOEVIA_QA_FRONT" <<<"$out" && grep -q "^ROW_DUPLICATE NOEVIA_QA_CORE" <<<"$out"'
tree c6; printf 'NOEVIA_QA_FRON ^1$ front' >>"$S/ws.txt"; rows
check "#2808: a table whose last row has no final newline is refused (read would skip that row)" '[ $rc = 64 ] && grep -q rows_error=table_without_final_newline <<<"$out"'
tree c7; printf 'NOEVIA_QA_DECL ^1$ front\nNOEVIA_QA_ATTR ^1$ front\nNOEVIA_QA_TMOD ^1$ front\n' >>"$S/ws.txt"; F7=$R/rs/bins/noevia-server/src
printf '#[cfg(test)]\nmod tests;\n#[cfg(test)] mod backing_tests;\npub const K: &str = "NOEVIA_QA_DECL";\n#[cfg(test)]\n#[allow(dead_code)]\nmod more {\n    const A: &str = "NOEVIA_QA_ATTR";\n}\n' >"$F7/lib.rs"
printf 'const T: &str = "NOEVIA_QA_TMOD";\n' >"$F7/backing_tests.rs"; mkdir -p "$R/rs/crates/qb/src"
printf '#[cfg(test)] mod qb_tests; // test helpers\nmod real;\n#[cfg(test)] use std::fmt;\nmod inline {\n    pub const B: &str = "NOEVIA_QA_INL";\n}\n' >"$R/rs/crates/qb/src/lib.rs"; printf 'pub const R: &str = "NOEVIA_QA_REAL";\n' >"$R/rs/crates/qb/src/real.rs"
printf 'NOEVIA_QA_REAL ^1$ front\nNOEVIA_QA_INL ^1$ front\n' >>"$S/ws.txt"; rows
check "#2808: a declared test module (mod x;) does not end the file, its own file and an attributed test module do not count" '[ $rc = 1 ] && grep -q "^row ok NOEVIA_QA_DECL side=front" <<<"$out" && grep -q "^ROW_WRONG NOEVIA_QA_ATTR declared=front code_reads=none" <<<"$out" && grep -q "^ROW_WRONG NOEVIA_QA_TMOD declared=front code_reads=none" <<<"$out" && grep -q "^row ok NOEVIA_QA_REAL side=front" <<<"$out" && grep -q "^row ok NOEVIA_QA_INL side=front" <<<"$out"'
# Optional chaining (core chat-framing.cjs: env?.NOEVIA_RUST_FRAMING_SETTINGS with env = process.env) is a read.
tree c8; printf 'pub const S: &str = "NOEVIA_QA_OPT";\n' >>"$R/rs/bins/noevia-server/src/qa.rs"
printf "const o = env?.NOEVIA_QA_OPT === '1';\nconst p = process.env?.NOEVIA_QA_PENV;\nconst x = env?.NOEVIA_QA_OPTXX;\n// env?.NOEVIA_QA_CMT\n" >"$R/core/server/opt.cjs"
printf 'pub const P: &str = "NOEVIA_QA_PENV";\npub const C: &str = "NOEVIA_QA_CMT";\npub const X: &str = "NOEVIA_QA_OPTX";\n' >>"$R/rs/bins/noevia-server/src/qa.rs"
printf 'NOEVIA_QA_OPT ^1$ both\nNOEVIA_QA_PENV ^1$ both\nNOEVIA_QA_OPTX ^1$ both\nNOEVIA_QA_CMT ^1$ both\n' >>"$S/ws.txt"; rows
check "env?.KEY and process.env?.KEY are Core reads; env?.KEYX and a comment-only env?.KEY are not" '[ $rc = 1 ] && grep -q "^row ok NOEVIA_QA_OPT side=both" <<<"$out" && grep -q "^row ok NOEVIA_QA_PENV side=both" <<<"$out" && grep -q "^ROW_WRONG NOEVIA_QA_OPTX declared=both code_reads=front" <<<"$out" && grep -q "^ROW_WRONG NOEVIA_QA_CMT declared=both code_reads=front" <<<"$out"'
# #3217: the shipped table carries NOEVIA_RUST_CODE_RELAY as a both-sides row, so a pair where only one side reads it is refused.
check "#3217: the shipped web-switches.txt carries the NOEVIA_RUST_CODE_RELAY row (^1\$, both)" '[ "$(grep -c "^NOEVIA_RUST_CODE_RELAY " "$kit/web-switches.txt")" = 1 ] && grep -qx "NOEVIA_RUST_CODE_RELAY ^1\$ both" "$kit/web-switches.txt"'
tree k1; grep '^NOEVIA_RUST_CODE_RELAY ' "$kit/web-switches.txt" >"$S/ws.txt"
printf 'pub const K: &str = "NOEVIA_RUST_CODE_RELAY";\n' >>"$R/rs/bins/noevia-server/src/qa.rs"; printf "const r = process.env.NOEVIA_RUST_CODE_RELAY === '1';\n" >"$R/core/server/rust-code-executor.cjs"; : >"$S/sc.txt"; rows
check "#3217: the shipped row passes when the front and Core both read the key" '[ $rc = 0 ] && grep -q "^row ok NOEVIA_RUST_CODE_RELAY side=both" <<<"$out"'
rm "$R/core/server/rust-code-executor.cjs"; rows
check "#3217: and is refused when only the front reads it (rs without its core)" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_RUST_CODE_RELAY declared=both code_reads=front" <<<"$out"'

# noevia-rs#539 / #3208: NOEVIA_RUST_CHAT_FACTS is read by the front only (chat_facts_native.rs; its strict ^1$ refusal lives in config.rs STRICT_ONE_SWITCHES), so the shipped row is `^1$ front`.
check "CHAT_FACTS: the shipped web-switches.txt carries the NOEVIA_RUST_CHAT_FACTS row (^1\$, front) once" '[ "$(grep -c "^NOEVIA_RUST_CHAT_FACTS " "$kit/web-switches.txt")" = 1 ] && grep -qx "NOEVIA_RUST_CHAT_FACTS ^1\$ front" "$kit/web-switches.txt"'
check "CHAT_FACTS: the key is not held (it is a plain front switch, flipped by switch.sh)" '! grep -q "NOEVIA_RUST_CHAT_FACTS" "$kit/held-switches.txt"'
tree k2; grep '^NOEVIA_RUST_CHAT_FACTS ' "$kit/web-switches.txt" >"$S/ws.txt"
printf 'pub const SWITCH: &str = "NOEVIA_RUST_CHAT_FACTS";\n' >>"$R/rs/bins/noevia-server/src/qa.rs"; : >"$S/sc.txt"; rows
check "CHAT_FACTS: the shipped row passes when only the front reads the key" '[ $rc = 0 ] && grep -q "^row ok NOEVIA_RUST_CHAT_FACTS side=front" <<<"$out"'
printf "const r = process.env.NOEVIA_RUST_CHAT_FACTS === '1';\n" >"$R/core/server/qa-facts.cjs"; rows
check "CHAT_FACTS: and is refused when Core reads it too (a pair that needs its own row side)" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_RUST_CHAT_FACTS declared=front code_reads=both" <<<"$out"'
rm "$R/core/server/qa-facts.cjs"; : >"$R/rs/bins/noevia-server/src/qa.rs"; rows
check "CHAT_FACTS: and is refused when no code reads it (a pin without the switch)" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_RUST_CHAT_FACTS declared=front code_reads=none" <<<"$out"'

# PB22: admission latch (front only), sweep guard (both sides, with its two switch-code rows) and the Code relay port (both sides).
check "PB22: the shipped web-switches.txt carries the three PB22 rows once, exact" '[ "$(grep -c "^NOEVIA_RUST_ADMISSION_LATCH " "$kit/web-switches.txt")" = 1 ] && grep -qx "NOEVIA_RUST_ADMISSION_LATCH ^rust\$ front" "$kit/web-switches.txt" && [ "$(grep -c "^NOEVIA_RUST_SWEEP_GUARD " "$kit/web-switches.txt")" = 1 ] && grep -qx "NOEVIA_RUST_SWEEP_GUARD ^rust\$ both" "$kit/web-switches.txt" && [ "$(grep -c "^CODE_ENGINE_RELAY_PORT " "$kit/web-switches.txt")" = 1 ] && grep -qxF "CODE_ENGINE_RELAY_PORT ^[1-9][0-9]{3,4}\$ both" "$kit/web-switches.txt"'
check "PB22: the shipped switch-code.txt carries the two SWEEP_GUARD rows (front constant, Core constant)" '[ "$(grep -c "^NOEVIA_RUST_SWEEP_GUARD " "$kit/switch-code.txt")" = 2 ] && grep -qxF "NOEVIA_RUST_SWEEP_GUARD rs/bins/noevia-server/src/sweep_host.rs pub const SWITCH: &str = \"NOEVIA_RUST_SWEEP_GUARD\";" "$kit/switch-code.txt" && grep -qxF "NOEVIA_RUST_SWEEP_GUARD core/server/rust-model-manager-proxy.cjs const SWEEP_SWITCH = '"'"'NOEVIA_RUST_SWEEP_GUARD'"'"';" "$kit/switch-code.txt"'
check "PB22: none of the new keys is held (key rows only; comments may name them)" '! grep -vE "^[[:space:]]*(#|$)" "$kit/held-switches.txt" | grep -qE "ADMISSION_LATCH|SWEEP_GUARD|CODE_ENGINE_RELAY_PORT"'
tree k3; grep -E '^NOEVIA_RUST_(ADMISSION_LATCH|SWEEP_GUARD) ' "$kit/web-switches.txt" >"$S/ws.txt"; grep '^NOEVIA_RUST_SWEEP_GUARD ' "$kit/switch-code.txt" >"$S/sc.txt"
printf 'pub const SWITCH: &str = "NOEVIA_RUST_ADMISSION_LATCH";\n' >>"$R/rs/bins/noevia-server/src/qa.rs"; printf 'pub const SWITCH: &str = "NOEVIA_RUST_SWEEP_GUARD";\n' >"$R/rs/bins/noevia-server/src/sweep_host.rs"; printf "const SWEEP_SWITCH = 'NOEVIA_RUST_SWEEP_GUARD';\n" >"$R/core/server/rust-model-manager-proxy.cjs"; rows
check "PB22: LATCH (front) and SWEEP_GUARD (both, constants held) pass the shipped rows on a tree that reads them so" '[ $rc = 0 ] && grep -q "^row ok NOEVIA_RUST_ADMISSION_LATCH side=front" <<<"$out" && grep -q "^row ok NOEVIA_RUST_SWEEP_GUARD side=both" <<<"$out"'
rm "$R/core/server/rust-model-manager-proxy.cjs"; rows
check "PB22: SWEEP_GUARD is refused when Core does not read it (a pin pair that does not ship together)" '[ $rc = 1 ] && grep -q "^ROW_WRONG NOEVIA_RUST_SWEEP_GUARD declared=both code_reads=front" <<<"$out"'
tree k4; grep '^CODE_ENGINE_RELAY_PORT ' "$kit/web-switches.txt" >"$S/ws.txt"; : >"$S/sc.txt"
printf 'const P: &str = "CODE_ENGINE_RELAY_PORT";\n' >>"$R/rs/bins/noevia-server/src/qa.rs"; printf "const p = env.CODE_ENGINE_RELAY_PORT;\n" >"$R/core/server/code-machine.cjs"; rows
check "PB22: the relay port row passes when the front and Core both read it" '[ $rc = 0 ] && grep -q "^row ok CODE_ENGINE_RELAY_PORT side=both" <<<"$out"'
setup rp1; for v in 8095 18953 65535; do :; done
for good in 8095 18953; do cp "$A/config/.env" "$S/env.keep"; printf 'NOEVIA_RUST_CODE_RELAY=1\nCODE_ENGINE_RELAY_PORT=%s\n' "$good" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "PB22/PB24: CODE_ENGINE_RELAY_PORT=$good with NOEVIA_RUST_CODE_RELAY=1 is allowed" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'; cp "$S/env.keep" "$A/config/.env"; done
cp "$A/config/.env" "$S/env.keep"; printf 'CODE_ENGINE_RELAY_PORT=8095\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "PB24: port-only .env (CODE_ENGINE_RELAY_PORT without NOEVIA_RUST_CODE_RELAY=1) is refused" '[ $rc = 1 ] && grep -qF "dependencies=[CODE_ENGINE_RELAY_PORT>NOEVIA_RUST_CODE_RELAY]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"
for bad in 0 80 080 70000x 99999999 "8095,8096" abc "-1"; do cp "$A/config/.env" "$S/env.keep"; printf 'CODE_ENGINE_RELAY_PORT=%s\n' "$bad" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "PB22: CODE_ENGINE_RELAY_PORT=<${#bad} chars> is refused by name" '[ $rc = 1 ] && grep -q "^env_values=REFUSED keys=\[CODE_ENGINE_RELAY_PORT\]" <<<"$out"'; cp "$S/env.keep" "$A/config/.env"; done
run env DRY=1 bash "$K/switch.sh" CODE_ENGINE_RELAY_PORT 8095 -
check "PB24: single-key switch.sh CODE_ENGINE_RELAY_PORT 8095 - is refused (port-only would start Node relay)" '[ $rc != 0 ] && grep -qF "env_dependency_missing:CODE_ENGINE_RELAY_PORT>NOEVIA_RUST_CODE_RELAY" <<<"$out"'

cp "$A/config/.env" "$S/env.keep"; printf 'NOEVIA_RUST_CODE_RELAY_LOCAL=1
' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#2122: NOEVIA_RUST_CODE_RELAY_LOCAL without NOEVIA_RUST_CODE_RELAY=1 is refused" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_RUST_CODE_RELAY_LOCAL>NOEVIA_RUST_CODE_RELAY]" <<<"$out"'
printf 'NOEVIA_RUST_CODE_RELAY=1
' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "#2122: NOEVIA_RUST_CODE_RELAY_LOCAL=1 with the relay is allowed" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'; cp "$S/env.keep" "$A/config/.env"
check "#2122: the shipped table carries the local relay row once, front only" '[ "$(grep -c "^NOEVIA_RUST_CODE_RELAY_LOCAL " "$kit/web-switches.txt")" = 1 ] && grep -qxF "NOEVIA_RUST_CODE_RELAY_LOCAL ^1\$ front" "$kit/web-switches.txt"'

check "PB22 area rows: CHAT_PREPARE_IMAGES (^1$ front), MODEL_FACTS (^1$ front), LOAD_REFUSAL (^rust$ front) once each, none held, two switch-code rows" '[ "$(grep -c "^NOEVIA_RUST_CHAT_PREPARE_IMAGES " "$kit/web-switches.txt")" = 1 ] && grep -qxF "NOEVIA_RUST_CHAT_PREPARE_IMAGES ^1\$ front" "$kit/web-switches.txt" && grep -qxF "NOEVIA_RUST_MODEL_FACTS ^1\$ front" "$kit/web-switches.txt" && grep -qxF "NOEVIA_RUST_LOAD_REFUSAL ^rust\$ front" "$kit/web-switches.txt" && ! grep -qE "PREPARE_IMAGES|MODEL_FACTS|LOAD_REFUSAL" "$kit/held-switches.txt" && [ "$(grep -cE "^NOEVIA_RUST_(CHAT_PREPARE_IMAGES|MODEL_FACTS) " "$kit/switch-code.txt")" = 2 ]'
run bash "$kit/check-switch-rows.sh" "$work/none"
check "#2808: an unreadable tree is refused (exit 64)" '[ $rc = 64 ] && grep -q rows_error=tree_unreadable <<<"$out"'

# ---------------- held switches (#3200) ----------------
HV=qa-held-value-9
# PB22: the shipped table releases SUPERVISOR and ACK and keeps NODE held. The mechanism tests below run on the historical three-key
# table (held3) so they keep proving what a held key does; the shipped table has its own checks (setup h0).
held3() { printf '%s\n' '# fixture: the three-key table of the #3200 release (tests the mechanism, not the shipped table)' NOEVIA_RUST_SUPERVISOR NOEVIA_RUST_SUPERVISOR_ACK NOEVIA_RUST_SUPERVISOR_NODE >"$K/held-switches.txt"; }
setup h0; check "PB22/PB24/unhold: the shipped held table releases SUPERVISOR, ACK, MAINT_AUTHORITY, TOOL_EXEC, CHAT_GRANTS, MODEL_ASSIGNMENTS_FACTS, MACHINE_PROBES, DOWNLOAD_TRACKER, CHAT_FENCE, ADMISSION_AUTHORITY, MODEL_STATE_FORGET; keeps NODE held, plus BROWSER (#3754) and WEB_SUPERVISOR_RUST (#4205, held until live canary + owner GO); CLI_SIGN_IN released at the L40 GO; the two Diary switches (TAINT_SCOPE, PERSISTENT_GRANT) released for the Novie switch" '[ "$(grep -vE "^#|^$" "$K/held-switches.txt" | sort | tr "\n" " ")" = "NOEVIA_RUST_BROWSER NOEVIA_RUST_SUPERVISOR_NODE NOEVIA_WEB_SUPERVISOR_RUST " ] && ! grep -qx NOEVIA_RUST_SUPERVISOR "$K/held-switches.txt" && ! grep -qx NOEVIA_RUST_SUPERVISOR_ACK "$K/held-switches.txt" && ! grep -qx NOEVIA_RUST_MAINT_AUTHORITY "$K/held-switches.txt" && ! grep -qx NOEVIA_RUST_TOOL_EXEC "$K/held-switches.txt" && ! grep -qx NOEVIA_RUST_CHAT_GRANTS "$K/held-switches.txt" && ! grep -qx NOEVIA_RUST_MODEL_ASSIGNMENTS_FACTS "$K/held-switches.txt" && ! grep -qx NOEVIA_RUST_MACHINE_PROBES "$K/held-switches.txt" && ! grep -qx NOEVIA_RUST_DOWNLOAD_TRACKER "$K/held-switches.txt" && [ -x "$kit/check-env-held.sh" ]'
# The Novie switch's two keys: free to set, in order, with their one value each.
diary_env() { cp "$S/env.keep" "$A/config/.env"; printf '%s\n' "$@" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"; }
cp "$A/config/.env" "$S/env.keep"
printf '%s\n' NOEVIA_DIARY_TAINT_SCOPE=token NOEVIA_DIARY_PERSISTENT_GRANT=1 >>"$A/config/.env"; run bash "$K/check-env-held.sh" "$A/config/.env"
check "Diary: with the shipped table the two Diary keys are no longer held" '[ $rc = 0 ] && grep -qx env_held=ok <<<"$out"'
diary_env NOEVIA_HERMES_DIARY_BRIDGE=1 NOEVIA_DIARY_TAINT_SCOPE=token NOEVIA_DIARY_PERSISTENT_GRANT=1
check "Diary: bridge, token scope and lasting grants together are accepted" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
diary_env NOEVIA_HERMES_DIARY_BRIDGE=1 NOEVIA_DIARY_PERSISTENT_GRANT=1
check "Diary: lasting grants without the token scope are refused" '[ $rc = 1 ] && grep -qF "NOEVIA_DIARY_PERSISTENT_GRANT>NOEVIA_DIARY_TAINT_SCOPE" <<<"$out"'
diary_env NOEVIA_HERMES_DIARY_BRIDGE=1 NOEVIA_DIARY_TAINT_SCOPE=Token
check "Diary: a misspelt scope is refused" '[ $rc = 1 ] && grep -qF "keys=[NOEVIA_DIARY_TAINT_SCOPE]" <<<"$out"'
# Novie's door (docs/novie-door-into-noevia.md): the switch only with all six of its settings, and only as 1.
door=(NOEVIA_NOVIE_DOOR_ACCOUNT=qa NOEVIA_NOVIE_DOOR_BIND=auto:8098 NOEVIA_NOVIE_DOOR_CLIENT=192.0.2.20 NOEVIA_NOVIE_DOOR_CERT_FILE=/run/c NOEVIA_NOVIE_DOOR_KEY_FILE=/run/k NOEVIA_NOVIE_DOOR_HER_KEY_FILE=/run/h)
diary_env NOEVIA_NOVIE_DOOR=1 "${door[@]}"
check "Novie's door: with all six settings it is accepted" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
for i in "${!door[@]}"; do
  less=("${door[@]}"); unset "less[$i]"; miss=${door[$i]%%=*}
  diary_env NOEVIA_NOVIE_DOOR=1 "${less[@]}"
  check "Novie's door: without $miss it is refused" '[ $rc = 1 ] && grep -qF "NOEVIA_NOVIE_DOOR>$miss" <<<"$out"'
done
diary_env NOEVIA_NOVIE_DOOR=yes "${door[@]}"
check "Novie's door: a misspelt value is refused" '[ $rc = 1 ] && grep -qF "keys=[NOEVIA_NOVIE_DOOR]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"
for line in "NOEVIA_RUST_SUPERVISOR=1" "NOEVIA_RUST_SUPERVISOR_ACK=1"; do
  cp "$A/config/.env" "$S/env.keep"; printf '%s\n' "$line" >>"$A/config/.env"; run bash "$K/check-env-held.sh" "$A/config/.env"
  check "PB22: with the shipped table [${line%%=*}] is no longer held" '[ $rc = 0 ] && grep -qx env_held=ok <<<"$out"'; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "PB22: with the shipped table [${line%%=*}=1] passes the strict value check" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
  cp "$S/env.keep" "$A/config/.env"
done
cp "$A/config/.env" "$S/env.keep"; printf 'NOEVIA_RUST_SUPERVISOR_NODE=1\n' >>"$A/config/.env"; run bash "$K/check-env-held.sh" "$A/config/.env"
check "PB22: with the shipped table the NODE key is still held, named as itself" '[ $rc = 1 ] && grep -qF "keys=[NOEVIA_RUST_SUPERVISOR_NODE]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_SUPERVISOR 1 -
check "PB22: with the shipped table switch.sh may now plan SUPERVISOR (DRY, nothing committed)" '[ $rc = 0 ] && grep -q "^DRY: compose resolves web NOEVIA_RUST_SUPERVISOR=\[1\]" <<<"$out" && ! grep -q switch_error=held_switch_refused <<<"$out"'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_SUPERVISOR_NODE 1 -
check "PB22: with the shipped table switch.sh still refuses the NODE key (held, and no row)" '[ $rc = 64 ] && grep -qE "switch_error=(held_switch_refused|key_refused)" <<<"$out"'
check "Agents S1: NOEVIA_AGENTS_FEED has its ^1\$ front row and its config.rs code row once, and is no longer held" '[ "$(grep -cxF "NOEVIA_AGENTS_FEED ^1\$ front" "$kit/web-switches.txt")" = 1 ] && [ "$(grep -c "^NOEVIA_AGENTS_FEED " "$kit/switch-code.txt")" = 1 ] && ! grep -qx NOEVIA_AGENTS_FEED "$kit/held-switches.txt"'
cp "$A/config/.env" "$S/env.keep"; printf 'NOEVIA_AGENTS_FEED=1\n' >>"$A/config/.env"; run bash "$K/check-env-held.sh" "$A/config/.env"
check "Agents S1: a .env carrying NOEVIA_AGENTS_FEED=1 is no longer refused as held" '[ $rc = 0 ] && grep -qx env_held=ok <<<"$out"'; run bash "$K/check-env-values.sh" "$A/config/.env"
check "Agents S1: NOEVIA_AGENTS_FEED=1 passes the strict value check" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
run bash "$K/check-env-values.sh" "$A/config/.env"; sed -i 's/^NOEVIA_AGENTS_FEED=1$/NOEVIA_AGENTS_FEED=true/' "$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "Agents S1: NOEVIA_AGENTS_FEED=true is refused by the strict value check" '[ $rc != 0 ] && ! grep -qx env_values=ok <<<"$out"'
cp "$S/env.keep" "$A/config/.env"
# The flip and its rollback, end to end on the fixture (what the PB runbook does): DRY, confirmed flip, rollback to byte-identical files.
setup ag; agbefore=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_AGENTS_FEED 1 -; agdg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
check "Agents S1: switch.sh plans NOEVIA_AGENTS_FEED=1 (DRY, nothing changed)" '[ $rc = 0 ] && grep -q "^> NOEVIA_AGENTS_FEED=1" <<<"$out" && [ -n "$agdg" ] && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$agbefore" ]'
tick 61; run env CONFIRM_DRY=$agdg bash "$K/switch.sh" NOEVIA_AGENTS_FEED 1 -
check "Agents S1: the confirmed flip verifies and the container sees NOEVIA_AGENTS_FEED=1" '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_AGENTS_FEED=\[1\]" <<<"$out" && [ "$(cenv NOEVIA_AGENTS_FEED)" = 1 ]'
run bash "$K/rollback-switch.sh" NOEVIA_AGENTS_FEED
check "Agents S1: rollback-switch.sh removes it and both files are byte-identical to before the flip" '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_AGENTS_FEED=\[-\]" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$agbefore" ] && [ "$(cenv NOEVIA_AGENTS_FEED)" = - ]'
setup h1; held3; check "#3200: the held table fixture carries the supervisor keys and check-env-held.sh is executable" '[ -f "$K/held-switches.txt" ] && grep -qx NOEVIA_RUST_SUPERVISOR "$K/held-switches.txt" && grep -qx NOEVIA_RUST_SUPERVISOR_ACK "$K/held-switches.txt" && [ -x "$kit/check-env-held.sh" ]'
run bash "$K/check-env-held.sh" "$A/config/.env"
check "#3200: check-env-held.sh passes a .env without a held key" '[ $rc = 0 ] && grep -qx env_held=ok <<<"$out"'
for line in "NOEVIA_RUST_SUPERVISOR=1" "NOEVIA_RUST_SUPERVISOR=0" "NOEVIA_RUST_SUPERVISOR_ACK=$HV" "export NOEVIA_RUST_SUPERVISOR = \"$HV\"" "  NOEVIA_RUST_SUPERVISOR='1'"; do
  cp "$A/config/.env" "$S/env.keep"; printf '%s\n' "$line" >>"$A/config/.env"; run bash "$K/check-env-held.sh" "$A/config/.env"
  check "#3200: check-env-held.sh refuses [${line%%=*}], names the key, never the value" '[ $rc = 1 ] && grep -q "^env_held=REFUSED keys=\[NOEVIA_RUST_SUPERVISOR" <<<"$out" && ! grep -qF "$HV" <<<"$out"'
  cp "$S/env.keep" "$A/config/.env"
done
printf 'NOEVIA_RUST_SUPERVISOR_NODE=1\n' >>"$A/config/.env"; run bash "$K/check-env-held.sh" "$A/config/.env"
check "#3200: the NODE key is held and named as itself, not as NOEVIA_RUST_SUPERVISOR" '[ $rc = 1 ] && grep -qF "keys=[NOEVIA_RUST_SUPERVISOR_NODE]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"
printf '# NOEVIA_RUST_SUPERVISOR=1\nNOEVIA_RUST_SUPERVISOR=\nNOEVIA_RUST_SUPERVISOR_ACK=""\nXNOEVIA_RUST_SUPERVISOR=1\nNOEVIA_RUST_SUPERVISORX=1\n' >>"$A/config/.env"; run bash "$K/check-env-held.sh" "$A/config/.env"
check "#3200: a comment, an empty or quoted-empty value and a look-alike key are not carried" '[ $rc = 0 ] && grep -qx env_held=ok <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; mv "$K/held-switches.txt" "$K/held.off"; run bash "$K/check-env-held.sh" "$A/config/.env"
check "#3200: a missing held table refuses (a guard without its table never passes)" '[ $rc = 64 ] && grep -q env_held_error=held_table_unreadable <<<"$out"'
printf 'NOEVIA_RUST_SUPERVISOR' >"$K/held-switches.txt"; run bash "$K/check-env-held.sh" "$A/config/.env"
check "#3200: a held table without its final newline refuses" '[ $rc = 64 ] && grep -q held_table_unreadable <<<"$out"'
mv "$K/held.off" "$K/held-switches.txt"; run bash "$K/check-env-held.sh" "$S/nope.env"
check "#3200: a missing .env refuses" '[ $rc = 64 ] && grep -q env_held_error=env_unreadable <<<"$out"'
setup h2; held3; printf 'NOEVIA_RUST_SUPERVISOR=%s\n' "$HV" >>"$A/config/.env"; before=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#3200: switch.sh refuses any forward flip while the .env carries the supervisor key, before any edit, without its value" '[ $rc != 0 ] && grep -q "switch_error=env_carries_held_switch:NOEVIA_RUST_SUPERVISOR" <<<"$out" && ! grep -qF "$HV" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
setup h3; held3; echo 'NOEVIA_RUST_SUPERVISOR ^1$ front' >>"$K/web-switches.txt"; echo 'NOEVIA_RUST_SUPERVISOR_ACK ^1$ front' >>"$K/web-switches.txt"; before=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_SUPERVISOR 1 -
check "#3200: even with a kit row, switch.sh never sets a held key (forward)" '[ $rc = 64 ] && grep -q switch_error=held_switch_refused <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_SUPERVISOR_ACK 1 -
check "#3200: the ACK key is held too" '[ $rc = 64 ] && grep -q switch_error=held_switch_refused <<<"$out"'
mv "$K/held-switches.txt" "$K/held.off"; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#3200: switch.sh with no held table refuses (fail closed)" '[ $rc != 0 ] && grep -q "switch_error=held_table_unreadable" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
mv "$K/held.off" "$K/held-switches.txt"
setup h4; held3; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out"); tick 61; run env CONFIRM_DRY=$dg bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
printf 'NOEVIA_RUST_SUPERVISOR=1\n' >>"$A/config/.env"; run bash "$K/rollback-switch.sh" NOEVIA_RUST_RETRIEVAL
check "#3200: removing a switch (ROLLBACK=1) still works while the .env carries a held key" '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_RUST_RETRIEVAL=\[-\]" <<<"$out"'

# ---------------- #3213: a rollback removes a switch line in ANY form ----------------
# form <setup-name> <printf format of the line(s) to add>: a fixture whose .env carries a comment that mentions the key, other
# keys (one indented) and then the key line in the given form; the override has its switch line. `base` is the .env without it.
K3=NOEVIA_RUST_MCP_CALLS
form() { setup "$1"; printf '# %s=1 (a comment, never the switch)\nQA_OTHER=2\n  QA_INDENT=3\n' "$K3" >>"$A/config/.env"; base=$(h "$A/config/.env"); obase=$(h "$C/docker-compose.override.yml")
  later "$K3" 1 web; grep -v "^$K3=" "$A/config/.env" >"$S/e" && cp "$S/e" "$A/config/.env"; printf "$2" >>"$A/config/.env"; }
rb3() { run bash "$K/rollback-switch.sh" "$K3"; }
ok3() { [ $rc = 0 ] && grep -q "^switch=verified $K3=\[-\]" <<<"$out" && [ "$(h "$A/config/.env")" = "$base" ] && [ "$(h "$C/docker-compose.override.yml")" = "$obase" ] && [ "$(cenv "$K3")" = - ]; }
form f1 'NOEVIA_RUST_MCP_CALLS="1"\n'; rb3; check "#3213: a rollback removes KEY=\"1\" (quoted)" 'ok3'
form f2 'NOEVIA_RUST_MCP_CALLS= 1\n'; rb3; check "#3213: a rollback removes KEY= 1 (blank after the =)" 'ok3'
form f3 'NOEVIA_RUST_MCP_CALLS=1\r\n'; rb3; check "#3213: a rollback removes a CRLF line" 'ok3'
form f4 'NOEVIA_RUST_MCP_CALLS=\n'; rb3; check "#3213: a rollback removes an empty KEY=" 'ok3 && grep -q "\[<empty>\] -> \[-\]" <<<"$out"'
form f5 'export NOEVIA_RUST_MCP_CALLS=1\n'; rb3; check "#3213: a rollback removes export KEY=1" 'ok3'
form f6 'export NOEVIA_RUST_MCP_CALLS=\n'; rb3; check "#3213: a rollback removes export KEY=" 'ok3'
form f7 '   NOEVIA_RUST_MCP_CALLS=1\n'; rb3; check "#3213: a rollback removes an indented line" 'ok3'
form f8 '\tNOEVIA_RUST_MCP_CALLS = "1"\r\n'; rb3; check "#3213: a rollback removes a tab-indented, blank-padded, quoted CRLF line" 'ok3'
form f9 'NOEVIA_RUST_MCP_CALLS=-\n'; rb3; check "#3213: a rollback removes KEY=- (a value that equals the absent marker)" 'ok3 && grep -q "\[<dash>\] -> \[-\]" <<<"$out"'
form f10 'NOEVIA_RUST_MCP_CALLS=1\nexport NOEVIA_RUST_MCP_CALLS="2"\n  NOEVIA_RUST_MCP_CALLS=\n'; rb3; check "#3213: a rollback removes every KEY line when there are several" 'ok3'
form f11 'NOEVIA_RUST_MCP_CALLS=1'; rb3; check "#3213: a rollback removes the last line of a .env with no final newline" 'ok3'
form f12 'QA_LAST=9\n'; printf 'x' >/dev/null; sed -i "s/^QA_OTHER=2\$/QA_OTHER=2\nNOEVIA_RUST_MCP_CALLS=1/" "$A/config/.env"; base=$(grep -v "^$K3=" "$A/config/.env" | h /dev/stdin); rb3
check "#3213: a KEY line in the middle of the file goes and every other line stays byte for byte" '[ $rc = 0 ] && [ "$(h "$A/config/.env")" = "$base" ] && grep -q "^# $K3=1 (a comment" "$A/config/.env" && grep -q "^QA_OTHER=2\$" "$A/config/.env" && grep -q "^  QA_INDENT=3\$" "$A/config/.env" && grep -q "^QA_LAST=9\$" "$A/config/.env"'
form f13 'NOEVIA_RUST_MCP_CALLS=1\n'; printf 'QA_TAIL=1\r\n' >>"$A/config/.env"; base=$(grep -v "^$K3=" "$A/config/.env" | h /dev/stdin); rb3
check "#3213: a CRLF line that stays is untouched" '[ $rc = 0 ] && [ "$(h "$A/config/.env")" = "$base" ] && grep -q "^QA_TAIL=1"$'"'"'\r'"'"'"$" "$A/config/.env"'
form f14 'NOEVIA_RUST_MCP_CALLS=shadow\n'; run env ROLLBACK=1 bash "$K/switch.sh" "$K3" - 1
check "#3213: a rollback with a label that is not the line's value is refused, nothing edited" '[ $rc != 0 ] && grep -q "switch_error=env_value_not_old" <<<"$out" && grep -q "^NOEVIA_RUST_MCP_CALLS=shadow" "$A/config/.env"'
run env ROLLBACK=1 bash "$K/switch.sh" "$K3" - shadow
check "#3213: switch.sh ROLLBACK=1 with the value as its label still works" '[ $rc = 0 ] && grep -q "^switch=verified $K3=\[-\]" <<<"$out"'
form f15 'NOEVIA_RUST_MCP_CALLS=true\n'; rb3; check "#3213: a non-strict value still rolls back (#3208 kept)" 'ok3'
setup f16; printf '# %s=1 only a comment\n  # %s=1\nNOEVIA_RUST_MCP_CALLS_OTHER=1\n' "$K3" "$K3" >>"$A/config/.env"; rb3
check "#3213: a comment or another key that starts with the name is no switch line: nothing to roll back" '[ $rc = 64 ] && grep -q "${K3}_not_set" <<<"$out"'
form f17 'NOEVIA_RUST_MCP_CALLS=1\n'; sed -i "/NOEVIA_RUST_MCP_CALLS: /d" "$C/docker-compose.override.yml"; obase=$(h "$C/docker-compose.override.yml"); rb3
check "#3213: a .env line whose override line is already gone still rolls back (named, not refused)" 'ok3 && grep -q "^NOTE the override has 0 line" <<<"$out"'
form f18 'NOEVIA_RUST_MCP_CALLS=1\n'; echo exited >"$FAKE/c/cowork-web-1/Status"; rb3
check "#3213: a rollback still runs while web is not running" '[ $rc = 0 ] && grep -q "^switch=verified $K3=\[-\]" <<<"$out" && [ "$(h "$A/config/.env")" = "$base" ]'

# ---------------- stamp.sh ----------------
setup t1; run bash -c "echo 'body line' | bash '$K/stamp.sh' '$S/x.GATE' GATE"
check "stamp.sh writes the clock time on the first line" '[ $rc = 0 ] && [ "$(head -1 "$S/x.GATE")" = "GATE written 2026-11-20T12:00:00Z on testhost" ] && grep -qx "body line" "$S/x.GATE"'
run bash -c "echo again | bash '$K/stamp.sh' '$S/x.GATE' GATE"
check "stamp.sh never overwrites a record" '[ $rc != 0 ] && grep -q stamp_error=exists <<<"$out"'
tick 300; run bash -c "echo more | bash '$K/stamp.sh' '$S/x.GATE' AMEND1 --append"
check "stamp.sh --append adds a clock-stamped section" '[ $rc = 0 ] && grep -qx -- "---- AMEND1 appended 2026-11-20T12:05:00Z on testhost ----" "$S/x.GATE"'
printf 'GO from the root, 2026-11-20T04:50Z\n' >"$S/y.GO"; touch -d 2026-11-20T04:38:05Z "$S/y.GO"; run bash "$K/stamp.sh" --check "$S/y.GO"
check "stamp.sh --check names a hand-written time 12 minutes off its write time" '[ $rc = 3 ] && grep -q "04:50Z is 715 s" <<<"$out"'
touch -d 2026-11-20T04:50:30Z "$S/y.GO"; run bash "$K/stamp.sh" --check "$S/y.GO"
check "stamp.sh --check passes a time within two minutes" '[ $rc = 0 ]'
# #2903 item 1: an hour 24-29 is named as a time the clock never wrote (exit 3), and the times after it are still checked.
printf 'GO 25:10Z, then 04:50Z\n' >"$S/z.GO"; touch -d 2026-11-20T04:38:05Z "$S/z.GO"; run bash "$K/stamp.sh" --check "$S/z.GO"
check "#2903: stamp.sh --check names 25:10Z as no time of day and still checks 04:50Z" '[ $rc = 3 ] && grep -q "25:10Z is not a time of day" <<<"$out" && grep -q "04:50Z is 715 s" <<<"$out" && ! grep -qi "invalid date" <<<"$out"'
# #2903 item 2: a NUL byte anywhere in a switch table is refused (a final NUL hid the last row from the newline check).
tree n1; printf 'NOEVIA_QA_FRON ^1$ front\000' >>"$S/ws.txt"; rows
check "#2903: a table whose last byte is a NUL is refused" '[ $rc = 64 ] && grep -q "rows_error=table_has_nul_byte:ws.txt" <<<"$out"'
tree n2; printf 'NOEVIA_QA_\000FRONT ^1$ front\n' >>"$S/ws.txt"; rows
check "#2903: a NUL inside a row is refused, not read as another key" '[ $rc = 64 ] && grep -q "rows_error=table_has_nul_byte:ws.txt" <<<"$out"'
tree n3; printf '\000\n' >>"$S/sc.txt"; rows
check "#2903: a NUL in switch-code.txt is refused too" '[ $rc = 64 ] && grep -q "rows_error=table_has_nul_byte:sc.txt" <<<"$out"'
# #2903 item 3: the anchor key is a plain key name (a '.' would anchor on NOEVIA_RUST_STATS through the regex).
setup n4; before=$(h "$A/config/.env" "$C/docker-compose.override.yml"); echo 'WEB_ANCHOR_KEY=NOEVIA_RUST.STATS' >>"$K/kit.conf"
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#2903: CONF_WEB_ANCHOR_KEY with a regex character is refused before anything" '[ $rc = 64 ] && grep -q "switch_error=conf_web_anchor_key" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
# #2903 item 4: a key that is not a plain key name is refused (it is used in grep and awk; web-switches.txt is checked only in CI).
setup n5; before=$(h "$A/config/.env" "$C/docker-compose.override.yml"); echo 'NOEVIA_QA.X ^1$ front' >>"$K/web-switches.txt"
run env DRY=1 bash "$K/switch.sh" NOEVIA_QA.X 1 -
check "#2903: a key with a regex character is refused even when a row names it" '[ $rc = 64 ] && grep -q "switch_error=key_refused" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before" ]'
check "#2903: the base-compose key check reads the key as text (grep -F)" 'grep -qF "grep -cF -- \"\$k\" \"\$BASE\"" "$K/switch.sh"'
# #2903 item 5: a hand-edited DRY record whose time is not a number is refused, never used in arithmetic.
for bad in x '12:00' '1+1' ''; do
  setup n6; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
  rec=$F/dry/switch-NOEVIA_RUST_RETRIEVAL; printf '%s %s\n' "$bad" "$(cut -d' ' -f2 "$rec")" >"$rec"; tick 61
  run env CONFIRM_DRY=$dg bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
  check "#2903: a DRY record with time '$bad' is refused as unreadable, nothing changed" '[ $rc != 0 ] && grep -q "switch_error=dry_record_unreadable" <<<"$out" && ! grep -q NOEVIA_RUST_RETRIEVAL "$A/config/.env"'
done

# ---------------- PB23: rows, holds, dependency check ----------------
check "PB23 rows: 10 ^1$ front switches, CHAT_FENCE ^1$ both, and TOOL_EXEC family regex once each" 'for r in "CHAT_BRIDGES ^1\$ front" "CHAT_FENCE ^1\$ both" "APPROVAL_REVOKE ^1\$ front" "EMBEDDING_OWNER ^1\$ front" "MODEL_ASSIGNMENTS_FACTS ^1\$ front" "MACHINE_PROBES ^1\$ front" "MAINT_AUTHORITY ^1\$ front" "TOOL_EXEC ^(drive|page-save|mcp|drive,(page-save|mcp)|page-save,(drive|mcp)|mcp,(drive|page-save)|drive,(page-save,mcp|mcp,page-save)|page-save,(drive,mcp|mcp,drive)|mcp,(drive,page-save|page-save,drive))\$ front" "CHAT_GRANTS ^1\$ front" "ADMISSION_AUTHORITY ^1\$ front" "DOWNLOAD_TRACKER ^1\$ front" "MODEL_STATE_FORGET ^1\$ front"; do [ "$(grep -cxF "NOEVIA_RUST_$r" "$kit/web-switches.txt")" = 1 ] || exit 1; done'
check "PB23 rows: 13 switch-code rows (CHAT_FENCE one per side, 11 front-only)" '[ "$(grep -cE "^NOEVIA_RUST_(CHAT_BRIDGES|CHAT_FENCE|APPROVAL_REVOKE|EMBEDDING_OWNER|MODEL_ASSIGNMENTS_FACTS|MACHINE_PROBES|MAINT_AUTHORITY|TOOL_EXEC|CHAT_GRANTS|ADMISSION_AUTHORITY|DOWNLOAD_TRACKER|MODEL_STATE_FORGET) " "$kit/switch-code.txt")" = 13 ]'
setup d1; run bash "$K/check-env-values.sh" "$A/config/.env"; check "PB23 dep: a .env without CHAT_BRIDGES passes" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
cp "$A/config/.env" "$S/env.keep"
printf 'NOEVIA_RUST_CHAT_BRIDGES=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "PB23 dep: CHAT_BRIDGES=1 without USAGE_WRITES is refused, both names, no value" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_RUST_CHAT_BRIDGES>NOEVIA_RUST_USAGE_WRITES]" <<<"$out" && ! grep -qF "$SECRET" <<<"$out"'
printf 'NOEVIA_RUST_USAGE_WRITES=0\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "PB23 dep: USAGE_WRITES=0 does not satisfy it" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_RUST_CHAT_BRIDGES>NOEVIA_RUST_USAGE_WRITES]" <<<"$out"'
printf 'export NOEVIA_RUST_USAGE_WRITES=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "PB23 dep: a later USAGE_WRITES=1 (last assignment wins, export prefix) satisfies it" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
printf 'NOEVIA_RUST_USAGE_WRITES=\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "PB23 dep: a later empty USAGE_WRITES breaks it again" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_RUST_CHAT_BRIDGES>NOEVIA_RUST_USAGE_WRITES]" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; printf 'NOEVIA_RUST_CHAT_BRIDGES=0\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "PB23 dep: CHAT_BRIDGES=0 (explicit off) needs nothing" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; printf 'NOEVIA_RUST_USAGE_WRITES=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "PB23 dep: USAGE_WRITES=1 alone passes (the dependency is one way)" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
setup d2; before=$(h "$A/config/.env" "$C/docker-compose.override.yml"); run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CHAT_BRIDGES 1 -
check "PB23 dep: switch.sh refuses to flip CHAT_BRIDGES on while USAGE_WRITES is not 1, before the gate, nothing changed" '[ $rc != 0 ] && grep -qF "env_dependency_missing:NOEVIA_RUST_CHAT_BRIDGES>NOEVIA_RUST_USAGE_WRITES" <<<"$out" && [ "$before" = "$(h "$A/config/.env" "$C/docker-compose.override.yml")" ]'
printf 'NOEVIA_RUST_USAGE_WRITES=1\n' >>"$A/config/.env"; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CHAT_BRIDGES 1 -
check "PB23 dep: with USAGE_WRITES=1 live switch.sh plans CHAT_BRIDGES (DRY)" '[ $rc = 0 ] && grep -q "^DRY: compose resolves web NOEVIA_RUST_CHAT_BRIDGES=\[1\]" <<<"$out" && ! grep -q env_dependency_missing <<<"$out"'
setup d3; printf 'NOEVIA_RUST_CHAT_BRIDGES=1\n' >>"$A/config/.env"; run env ROLLBACK=1 bash "$K/switch.sh" NOEVIA_RUST_CHAT_BRIDGES - 1
check "PB23 dep: a rollback is never blocked by the dependency check" '! grep -q env_dependency_missing <<<"$out"'
# ---------------- NOEVIA_GATEWAY needs the inference gate and its agent secret (2026-12-11 canary web_up_failed) ----------------
setup g1; cp "$A/config/.env" "$S/env.keep"
printf 'NOEVIA_GATEWAY=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "gateway dep: GATEWAY=1 without MODEL_MANAGER_KIND and the agent secret is refused, names only" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_GATEWAY>MODEL_MANAGER_KIND NOEVIA_GATEWAY>INFERENCE_GATE_AGENT_TOKEN]" <<<"$out" && ! grep -qF "$SECRET" <<<"$out"'
printf 'MODEL_MANAGER_KIND=llamacpp\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "gateway dep: with the gate kind but no agent secret it is still refused" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_GATEWAY>INFERENCE_GATE_AGENT_TOKEN]" <<<"$out"'
printf 'INFERENCE_GATE_AGENT_TOKEN=\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "gateway dep: an empty agent secret does not satisfy it" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_GATEWAY>INFERENCE_GATE_AGENT_TOKEN]" <<<"$out"'
printf 'INFERENCE_GATE_AGENT_TOKEN="  "\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "gateway dep: a blank (spaces) agent secret does not satisfy it" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_GATEWAY>INFERENCE_GATE_AGENT_TOKEN]" <<<"$out"'
printf 'INFERENCE_GATE_AGENT_TOKEN=%s\n' "$SECRET" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "gateway dep: a set agent secret plus llamacpp passes and the value is never printed" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out" && ! grep -qF "$SECRET" <<<"$out"'
sed -i 's/^MODEL_MANAGER_KIND=llamacpp$/MODEL_MANAGER_KIND=none/' "$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "gateway dep: another MODEL_MANAGER_KIND is refused" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_GATEWAY>MODEL_MANAGER_KIND]" <<<"$out" && ! grep -qF "$SECRET" <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; printf 'NOEVIA_GATEWAY=0\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "gateway dep: GATEWAY=0 (off) needs nothing" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
cp "$S/env.keep" "$A/config/.env"; printf 'INFERENCE_GATE_AGENT_TOKEN=%s\nMODEL_MANAGER_KIND=llamacpp\n' "$SECRET" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "gateway dep: the gate keys alone (gateway off) pass (one-way)" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
setup g2; before=$(h "$A/config/.env" "$C/docker-compose.override.yml"); run env DRY=1 bash "$K/switch.sh" NOEVIA_GATEWAY 1 -
check "gateway dep: switch.sh refuses GATEWAY=1 without the gate keys, nothing changed, no value printed" '[ $rc != 0 ] && grep -qF "env_dependency_missing:NOEVIA_GATEWAY>MODEL_MANAGER_KIND NOEVIA_GATEWAY>INFERENCE_GATE_AGENT_TOKEN" <<<"$out" && [ "$before" = "$(h "$A/config/.env" "$C/docker-compose.override.yml")" ]'
setup g3; printf 'NOEVIA_GATEWAY=1\n' >>"$A/config/.env"; run env ROLLBACK=1 bash "$K/switch.sh" NOEVIA_GATEWAY - 1
check "gateway dep: a rollback is never blocked by it" '! grep -q env_dependency_missing <<<"$out"'
# ---------------- env switches added to the table (all-on inventory): rows are accepted, strict values, three dependencies ----------------
setup e1; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CHAT_GRAPH 1 -
check "env rows: a table switch that switch.sh refused before (CHAT_GRAPH=1) is accepted: rc 0, the DRY plan names the key" '[ $rc = 0 ] && grep -qF "DRY: compose resolves web" <<<"$out" && grep -qF "NOEVIA_RUST_CHAT_GRAPH=1" <<<"$out"'
for k in NOEVIA_RUST_CHAT_PROVIDERS NOEVIA_RUST_CHAT_EGRESS NOEVIA_RUST_REASONER_COMPLETION NOEVIA_RUST_PROVIDER_KEY_SEAL NOEVIA_RUST_SIGNIN_TRANSPORT; do
  setup e2; run env DRY=1 bash "$K/switch.sh" "$k" 1 -
  check "env rows: $k stays out of the table (held / dead / L8): switch.sh refuses it" '[ $rc != 0 ]'
done
# Account sign-in (L40): released. Its front row and config.rs code row exist once; a .env carrying it is no longer refused; the
# strict value check takes 1 only; switch.sh may plan it (DRY, nothing committed).
check "CLI sign-in: NOEVIA_FEATURE_CLI_SIGN_IN has its ^1\$ front row and its config.rs code row once, and is no longer held" '[ "$(grep -cxF "NOEVIA_FEATURE_CLI_SIGN_IN ^1\$ front" "$kit/web-switches.txt")" = 1 ] && [ "$(grep -c "^NOEVIA_FEATURE_CLI_SIGN_IN " "$kit/switch-code.txt")" = 1 ] && ! grep -qx NOEVIA_FEATURE_CLI_SIGN_IN "$kit/held-switches.txt"'
setup cs1; printf 'NOEVIA_FEATURE_CLI_SIGN_IN=1\n' >>"$A/config/.env"; run bash "$K/check-env-held.sh" "$A/config/.env"
check "CLI sign-in: a .env carrying NOEVIA_FEATURE_CLI_SIGN_IN=1 is no longer refused as held" '[ $rc = 0 ] && grep -qx env_held=ok <<<"$out"'
run bash "$K/check-env-values.sh" "$A/config/.env"
check "CLI sign-in: =1 passes the strict value check" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
sed -i 's/^NOEVIA_FEATURE_CLI_SIGN_IN=1$/NOEVIA_FEATURE_CLI_SIGN_IN=true/' "$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "CLI sign-in: a non-strict value (true) is refused" '[ $rc = 1 ]'
setup cs2; run env DRY=1 bash "$K/switch.sh" NOEVIA_FEATURE_CLI_SIGN_IN 1 -
check "CLI sign-in: switch.sh may plan NOEVIA_FEATURE_CLI_SIGN_IN=1 (DRY, nothing committed)" '[ $rc = 0 ] && grep -qF "NOEVIA_FEATURE_CLI_SIGN_IN=1" <<<"$out" && ! grep -q held_switch_refused <<<"$out"'
# Subscription turns (L40): one front row and one config.rs code row; never on without sign-in.
check "CLI turns: NOEVIA_FEATURE_CLI_TURNS has its ^1\$ front row and its config.rs code row once" '[ "$(grep -cxF "NOEVIA_FEATURE_CLI_TURNS ^1\$ front" "$kit/web-switches.txt")" = 1 ] && [ "$(grep -c "^NOEVIA_FEATURE_CLI_TURNS " "$kit/switch-code.txt")" = 1 ]'
setup ct1; run env DRY=1 bash "$K/switch.sh" NOEVIA_FEATURE_CLI_TURNS 1 -
check "CLI turns: switch.sh refuses turns while sign-in is off" '[ $rc != 0 ] && grep -qF "NOEVIA_FEATURE_CLI_TURNS>NOEVIA_FEATURE_CLI_SIGN_IN" <<<"$out"'
setup ct2; printf 'NOEVIA_FEATURE_CLI_SIGN_IN=1\n' >>"$A/config/.env"; run env DRY=1 bash "$K/switch.sh" NOEVIA_FEATURE_CLI_TURNS 1 -
check "CLI turns: switch.sh may plan turns when sign-in is on (DRY, nothing committed)" '[ $rc = 0 ] && grep -qF "NOEVIA_FEATURE_CLI_TURNS=1" <<<"$out"'
# Earlier messages for a sign-in: never on without turns.
check "Sign-in history: one front row and one config.rs code row" '[ "$(grep -cxF "NOEVIA_FEATURE_SIGN_IN_HISTORY ^1\$ front" "$kit/web-switches.txt")" = 1 ] && [ "$(grep -c "^NOEVIA_FEATURE_SIGN_IN_HISTORY " "$kit/switch-code.txt")" = 1 ]'
setup sh1; run env DRY=1 bash "$K/switch.sh" NOEVIA_FEATURE_SIGN_IN_HISTORY 1 -
check "Sign-in history: switch.sh refuses it while turns are off" '[ $rc != 0 ] && grep -qF "NOEVIA_FEATURE_SIGN_IN_HISTORY>NOEVIA_FEATURE_CLI_TURNS" <<<"$out"'
for k in NOEVIA_RUST_BROWSER; do
  check "held: $k is a row in held-switches.txt (until its reviewer clears it)" 'grep -qx "'$k'" "$kit/held-switches.txt"'
  setup e2h; run env DRY=1 bash "$K/switch.sh" "$k" 1 -
  check "held: switch.sh refuses to set $k" '[ $rc != 0 ] && grep -qF held_switch_refused <<<"$out"'
done
setup e3; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CHAT_GRAPH true -
check "env rows: a non-strict value (true) is refused" '[ $rc != 0 ]'
setup e4; printf 'NOEVIA_RUST_STORAGE_TOOLS=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "env deps: STORAGE_TOOLS without MCP_CALLS is refused, names only" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_RUST_STORAGE_TOOLS>NOEVIA_RUST_MCP_CALLS]" <<<"$out"'
printf 'NOEVIA_RUST_MCP_CALLS=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "env deps: STORAGE_TOOLS with MCP_CALLS passes" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
setup e5; printf 'NOEVIA_FEATURE_AI_SLOTS=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "env deps: AI_SLOTS without AI_PROVIDERS is refused" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_FEATURE_AI_SLOTS>NOEVIA_FEATURE_AI_PROVIDERS]" <<<"$out"'
printf 'NOEVIA_FEATURE_AI_PROVIDERS=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "env deps: AI_SLOTS with AI_PROVIDERS passes" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
setup e6; printf 'NOEVIA_RUST_FILES_CONTEXT=on\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "env deps: FILES_CONTEXT without RETRIEVAL is refused" '[ $rc = 1 ] && grep -qF "dependencies=[NOEVIA_RUST_FILES_CONTEXT>NOEVIA_RUST_RETRIEVAL]" <<<"$out"'
printf 'NOEVIA_RUST_RETRIEVAL=shadow\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "env deps: FILES_CONTEXT with RETRIEVAL (shadow) passes" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
setup e7; printf 'NOEVIA_RUST_STORAGE_TOOLS=1\n' >>"$A/config/.env"; run env ROLLBACK=1 bash "$K/switch.sh" NOEVIA_RUST_STORAGE_TOOLS - 1
check "env deps: a rollback is never blocked by them" '! grep -q env_dependency_missing <<<"$out"'
# ---------------- the system model is marked by role alone (owner order 2026-12-01): check-system-role.sh ----------------
setup r1
printf '{"routing-x":" System-Routing ","old":"laya","plain":"chat","laya-named":"chat","*":"laya"," pad ":"laya","n":5}' >"$S/roles.json"; run bash "$K/check-system-role.sh" "$S/roles.json"
check "system role: a roles file names its system sections (role name or legacy value), by section name only; the defaults row, a padded key, a non-string value and a laya-named chat do not count" '[ $rc = 0 ] && grep -qx "system_role=present sections=\[routing-x,old\]" <<<"$out"'
printf '{"plain":"chat","laya-named":"chat"}' >"$S/roles.json"; run bash "$K/check-system-role.sh" "$S/roles.json"
check "system role: a roles file with no system section answers none (a name decides nothing)" '[ $rc = 0 ] && grep -qx system_role=none <<<"$out"'
printf '{"a":"laya",}' >"$S/roles.json"; run bash "$K/check-system-role.sh" "$S/roles.json"
check "system role: invalid JSON is unknown (exit 3), never present or none: every runtime reader sees no roles" '[ $rc = 3 ] && grep -qx "system_role=unknown reason=invalid_json" <<<"$out"'
printf '["laya"]' >"$S/roles.json"; run bash "$K/check-system-role.sh" "$S/roles.json"
check "system role: a non-object file is unknown (exit 3)" '[ $rc = 3 ] && grep -qx "system_role=unknown reason=not_an_object" <<<"$out"'
run bash "$K/check-system-role.sh" "$S/none.json"
check "system role: a missing roles file is refused, exit 64" '[ $rc = 64 ] && grep -qx system_role_error=roles_file_missing <<<"$out"'
run bash "$K/check-system-role.sh"
check "system role: no argument is a usage error, exit 64" '[ $rc = 64 ] && grep -qx system_role_error=usage <<<"$out"'
setup d4; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_MODEL_STATE_FORGET 1 -
check "unhold: switch.sh plans [NOEVIA_RUST_MODEL_STATE_FORGET] (DRY; #3301 closed by #3380)" '[ $rc = 0 ] && ! grep -q held_switch_refused <<<"$out"'
before_d4=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_ADMISSION_AUTHORITY 1 -
check "unhold: ADMISSION_AUTHORITY is no longer held but refuses without ADMISSION_LATCH=rust, nothing changed" '[ $rc != 0 ] && ! grep -q held_switch_refused <<<"$out" && grep -qF "env_dependency_missing:NOEVIA_RUST_ADMISSION_AUTHORITY>NOEVIA_RUST_ADMISSION_LATCH" <<<"$out" && [ "$before_d4" = "$(h "$A/config/.env" "$C/docker-compose.override.yml")" ]'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CHAT_FENCE 1 -
check "unhold: CHAT_FENCE is no longer held but refuses without TURN_FENCE=1" '[ $rc != 0 ] && ! grep -q held_switch_refused <<<"$out" && grep -qF "env_dependency_missing:NOEVIA_RUST_CHAT_FENCE>NOEVIA_RUST_TURN_FENCE" <<<"$out"'
cp "$A/config/.env" "$S/env.d4"; printf 'NOEVIA_RUST_ADMISSION_AUTHORITY=1\nNOEVIA_RUST_ADMISSION_LATCH=1\n' >"$S/dep.env"
run bash -c '. "$1/lib.sh"; kit_env_dep_gaps "$2"; kit_env_dep_gaps "$2" NOEVIA_RUST_ADMISSION_LATCH rust | sed "s/^$/<none>/"' _ "$K" "$S/dep.env"
check "unhold: kit_env_dep_gaps judges the latch on the row's required value (rust), not 1" '[ $rc = 0 ] && [ "$(sed -n 1p <<<"$out")" = "NOEVIA_RUST_ADMISSION_AUTHORITY>NOEVIA_RUST_ADMISSION_LATCH" ] && [ "$(sed -n 2p <<<"$out")" = "<none>" ]'
printf 'NOEVIA_RUST_ADMISSION_LATCH=rust\n' >>"$A/config/.env"
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_ADMISSION_AUTHORITY 1 -
check "unhold: with ADMISSION_LATCH=rust live, switch.sh plans ADMISSION_AUTHORITY (DRY)" '[ $rc = 0 ] && grep -q "^DRY: compose resolves web NOEVIA_RUST_ADMISSION_AUTHORITY=\[1\]" <<<"$out"'
printf 'NOEVIA_RUST_ADMISSION_AUTHORITY=1\n' >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
check "unhold: a .env with LATCH=rust + AUTHORITY=1 passes check-env-values.sh and check-env-held.sh" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out" && bash "$K/check-env-held.sh" "$A/config/.env" >/dev/null'
cp "$S/env.d4" "$A/config/.env"; printf 'NOEVIA_RUST_TURN_FENCE=1\n' >>"$A/config/.env"
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CHAT_FENCE 1 -
check "unhold: with TURN_FENCE=1 live, switch.sh plans CHAT_FENCE (DRY)" '[ $rc = 0 ] && grep -q "^DRY: compose resolves web NOEVIA_RUST_CHAT_FENCE=\[1\]" <<<"$out"'
cp "$S/env.d4" "$A/config/.env"
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_SUPERVISOR_NODE 1 -
check "unhold: NOEVIA_RUST_SUPERVISOR_NODE stays held" '[ $rc = 64 ] && grep -q switch_error=held_switch_refused <<<"$out"'
for k in NOEVIA_RUST_MAINT_AUTHORITY NOEVIA_RUST_CHAT_GRANTS NOEVIA_RUST_MODEL_ASSIGNMENTS_FACTS NOEVIA_RUST_MACHINE_PROBES NOEVIA_RUST_DOWNLOAD_TRACKER; do run env DRY=1 bash "$K/switch.sh" $k 1 -
  check "PB24 hold lifted: switch.sh plans [$k] (DRY)" '[ $rc = 0 ] && ! grep -q held_switch_refused <<<"$out"'; done
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_TOOL_EXEC drive,page-save,mcp -
check "PB24 hold lifted: switch.sh plans [NOEVIA_RUST_TOOL_EXEC=drive,page-save,mcp] (DRY)" '[ $rc = 0 ] && ! grep -q held_switch_refused <<<"$out"'
for k in NOEVIA_RUST_CHAT_FENCE NOEVIA_RUST_ADMISSION_AUTHORITY NOEVIA_RUST_MODEL_STATE_FORGET; do
  cp "$A/config/.env" "$S/env.keep"; printf '%s=1\n' "$k" >>"$A/config/.env"; run bash "$K/check-env-held.sh" "$A/config/.env"
  check "unhold: a .env carrying [$k] passes check-env-held.sh" '[ $rc = 0 ]'
  cp "$S/env.keep" "$A/config/.env"
done
setup d5; cp "$A/config/.env" "$S/env.keep"
for v in drive page-save mcp drive,page-save page-save,drive drive,mcp mcp,drive page-save,mcp mcp,page-save drive,page-save,mcp drive,mcp,page-save page-save,drive,mcp page-save,mcp,drive mcp,drive,page-save mcp,page-save,drive; do
  cp "$S/env.keep" "$A/config/.env"; printf 'NOEVIA_RUST_TOOL_EXEC=%s\n' "$v" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "PB24 TOOL_EXEC regex: [$v] matches web-switches.txt" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
done
for v in drive,drive page-save,page-save mcp,mcp drive,mcp,drive 1 all drive,foo; do
  cp "$S/env.keep" "$A/config/.env"; printf 'NOEVIA_RUST_TOOL_EXEC=%s\n' "$v" >>"$A/config/.env"; run bash "$K/check-env-values.sh" "$A/config/.env"
  check "PB24 TOOL_EXEC regex: invalid [$v] refused by check-env-values.sh" '[ $rc = 1 ] && grep -qF "keys=[NOEVIA_RUST_TOOL_EXEC]" <<<"$out"'
done

# #3312: kit_quiet() under set -u must initialise x= and reset x=; why= each iteration so a failing docker ps
# retries until deadline instead of aborting the shell, and rollback-web.sh fw_exit still runs kit_fwr to reconcile
# the firewall allow-list.
setup q1
QBIN=$S/qbin; mkdir -p "$QBIN"
cat >"$QBIN/docker" <<'SH'
#!/bin/bash
cmd=$1; shift
case "$cmd" in
  ps)
    n=$(cat "$QSTATE/ps_calls" 2>/dev/null || echo 0)
    n=$((n+1)); echo "$n" >"$QSTATE/ps_calls"
    mode=$(cat "$QSTATE/ps_mode")
    case "$mode" in
      always-fail) echo "simulated docker ps failure #$n" >&2; exit 1 ;;
      fail-first)
        if [ "$n" = 1 ]; then echo "simulated transient docker ps failure #1" >&2; exit 1; fi
        echo "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" ;;
      fail-after-first)
        if [ "$n" = 1 ]; then echo "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        else echo "simulated docker ps failure #$n" >&2; exit 1; fi ;;
    esac ;;
  inspect)
    fmt=
    while [ $# -gt 0 ]; do
      case "$1" in --format|-f) fmt=$2; shift 2 ;; *) shift ;; esac
    done
    case "$fmt" in
      *NetworkSettings.Networks*) echo "10.0.0.2 " ;;
      *) echo "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef running 2026-11-20T11:00:00Z 0001-01-01T00:00:00Z 1" ;;
    esac ;;
  events)
    exit 0 ;;
  *)
    exit 0 ;;
esac
SH
chmod +x "$QBIN/docker"

# Test 1: persistent docker ps failure on iteration 1 retries until deadline under set -u (no unbound variable)
QSTATE=$S/q1s; mkdir -p "$QSTATE"; echo always-fail >"$QSTATE/ps_mode"; echo "$T0" >"$FAKE/now"
run env PATH="$QBIN:$PATH" QSTATE="$QSTATE" bash -c '
  set -euo pipefail
  . "$1/lib.sh"
  trap '\''rm -f "${KIT_BOUND_LEFT:-}"'\'' EXIT
  kit_quiet cowork web "$2" 60
' _ "$K" "$((T0 - 40))"
check "#3312 kit_quiet: failing docker ps on iteration 1 retries until deadline under set -u (no unbound x)" \
  '[ $rc = 1 ] && grep -q "forward_quiescent=NO reason=ps_failed" <<<"$out" && ! grep -q "unbound variable" <<<"$out" && [ "$(cat "$QSTATE/ps_calls")" -gt 1 ]'

# Test 2: transient docker ps failure on iteration 1 recovers on iteration 2+ and settles to forward_quiescent=yes
QSTATE=$S/q2s; mkdir -p "$QSTATE"; echo fail-first >"$QSTATE/ps_mode"; echo "$T0" >"$FAKE/now"
run env PATH="$QBIN:$PATH" QSTATE="$QSTATE" bash -c '
  set -euo pipefail
  . "$1/lib.sh"
  trap '\''rm -f "${KIT_BOUND_LEFT:-}"'\'' EXIT
  kit_quiet cowork web "$2" 60
' _ "$K" "$((T0 - 40))"
check "#3312 kit_quiet: transient docker ps failure on iteration 1 retries and reaches forward_quiescent=yes" \
  '[ $rc = 0 ] && grep -q "forward_quiescent=yes service=web containers=1" <<<"$out" && ! grep -q "unbound variable" <<<"$out" && [ "$(cat "$QSTATE/ps_calls")" -ge 2 ]'

# Test 3 (#3317 discriminating): docker ps succeeds on iter 1, fails on iter 2 (advancing clock +25s past the 20s stability window),
# then succeeds on iter 3+. Because x= is reset on iter 2, ps/pt MUST reset on iter 3 and require another full 20s stability window
# (checks >= 12); without x= reset, stale x==ps would falsely pass immediately on iter 3 (checks == 3).
QSTATE=$S/q3s; mkdir -p "$QSTATE"; echo fail-second-then-ok >"$QSTATE/ps_mode"; echo "$T0" >"$FAKE/now"
cat >"$QBIN/docker" <<'SH2'
#!/bin/bash
cmd=$1; shift
case "$cmd" in
  ps)
    n=$(cat "$QSTATE/ps_calls" 2>/dev/null || echo 0)
    n=$((n+1)); echo "$n" >"$QSTATE/ps_calls"
    mode=$(cat "$QSTATE/ps_mode")
    case "$mode" in
      always-fail) echo "simulated docker ps failure #$n" >&2; exit 1 ;;
      fail-first)
        if [ "$n" = 1 ]; then echo "simulated transient docker ps failure #1" >&2; exit 1; fi
        echo "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" ;;
      fail-second-then-ok)
        if [ "$n" = 2 ]; then
          echo $(( $(cat "$FAKE/now") + 25 )) >"$FAKE/now"
          echo "simulated docker ps failure #2" >&2; exit 1
        fi
        echo "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" ;;
    esac ;;
  inspect)
    fmt=
    while [ $# -gt 0 ]; do case "$1" in --format|-f) fmt=$2; shift 2 ;; *) shift ;; esac; done
    case "$fmt" in
      *NetworkSettings.Networks*) echo "10.0.0.2 " ;;
      *) echo "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef running 2026-11-20T11:00:00Z 0001-01-01T00:00:00Z 1" ;;
    esac ;;
  events) exit 0 ;;
  *) exit 0 ;;
esac
SH2
chmod +x "$QBIN/docker"
run env PATH="$QBIN:$PATH" QSTATE="$QSTATE" bash -c '
  set -euo pipefail
  . "$1/lib.sh"
  trap '\''rm -f "${KIT_BOUND_LEFT:-}"'\'' EXIT
  kit_quiet cowork web "$2" 90
' _ "$K" "$((T0 - 40))"
check "#3317 kit_quiet: docker ps failure on iter 2 resets x and pt (discriminating: must wait full 20s after iter 3, checks >= 12)" \
  '[ $rc = 0 ] && grep -q "forward_quiescent=yes" <<<"$out" && ! grep -q "unbound variable" <<<"$out" && [ "$(cat "$QSTATE/ps_calls")" -ge 12 ]'

# #3316 regression: dropped switch must NOT appear in kept_later_keys=[...]
cutover r316; later NOEVIA_CODE_EXECUTOR rust web; later NOEVIA_RUST_MCP_CALLS 1 web
mkdir -p "$A/releases/$OV/rs/bins/noevia-server/src" "$A/releases/$OV/core/server"
printf 'pub const K: &str = "NOEVIA_RUST_MCP_CALLS";\n' >"$A/releases/$OV/rs/bins/noevia-server/src/m.rs"
printf 'process.env.NOEVIA_RUST_MCP_CALLS;\n' >"$A/releases/$OV/core/server/m.cjs"
run bash "$K/rollback-web.sh" "$B" --drop-unsupported
check "#3316 rollback-web: dropped switch is excluded from kept_later_keys=[...] ([[ glob match)" \
  '[ $rc = 0 ] && grep -qF "dropped_switches=[NOEVIA_CODE_EXECUTOR ]" <<<"$out" && grep -qF "kept_later_keys=[NOEVIA_RUST_MCP_CALLS ]" <<<"$out" && ! grep -qE "kept_later_keys=\[[^]]*NOEVIA_CODE_EXECUTOR" <<<"$out"'

# Test 4 (#3317: the real lib.sh kit_fw_exit with its 180 s quiet deadline, not a copy): rollback-web.sh fw_exit EXIT trap with transient docker ps failure on iteration 1 still runs kit_fwr and reconciles allow-list
QSTATE=$S/q4s; mkdir -p "$QSTATE"; echo fail-first >"$QSTATE/ps_mode"; echo "$T0" >"$FAKE/now"
FW_LIST=$QSTATE/fw.list; printf '%s\n' '-N NOEVIA_MS02_WEB' >"$FW_LIST"
FW_HOOK=$QSTATE/fw-hook.sh
cat >"$FW_HOOK" <<'SH'
#!/bin/bash
[ "${1:-}" = allow-web ] || exit 1
printf '%s\n%s\n' '-N NOEVIA_MS02_WEB' '-A NOEVIA_MS02_WEB -s 10.0.0.2/32 -j ACCEPT' >"$FW_LIST"
SH
chmod +x "$FW_HOOK"
run env PATH="$QBIN:$PATH" QSTATE="$QSTATE" FW_LIST="$FW_LIST" FW_HOOK="$FW_HOOK" bash -c '
  set -euo pipefail
  . "$1/lib.sh"
  PROJ=cowork; WEB=cowork-web-1; FWH="$FW_HOOK"; FWL=(cat "$FW_LIST"); FWX=1; QS="$2"
  trap '\''XRC=$?; kit_fw_exit $XRC || XRC=$?; rm -f "${KIT_BOUND_LEFT:-}"; exit $XRC'\'' EXIT
  exit 1
' _ "$K" "$((T0 - 40))"
check "#3312 fw_exit: transient docker ps failure on iteration 1 still runs kit_fwr and reconciles allow-list" \
  '[ $rc = 1 ] && grep -q "forward_quiescent=yes" <<<"$out" && grep -q "allow_list=reconciled rules=1" <<<"$out" && ! grep -q "unbound variable" <<<"$out" && grep -qx -- "-A NOEVIA_MS02_WEB -s 10.0.0.2/32 -j ACCEPT" "$FW_LIST"'

# Test 5 (#3317: the real lib.sh kit_fw_exit): rollback-web.sh fw_exit EXIT trap with persistent docker ps failure hits forward_not_quiescent and STILL runs kit_fwr
QSTATE=$S/q5s; mkdir -p "$QSTATE"; echo always-fail >"$QSTATE/ps_mode"; echo "$T0" >"$FAKE/now"
FW_LIST=$QSTATE/fw.list; printf '%s\n' '-N NOEVIA_MS02_WEB' >"$FW_LIST"
run env PATH="$QBIN:$PATH" QSTATE="$QSTATE" FW_LIST="$FW_LIST" FW_HOOK="$FW_HOOK" bash -c '
  set -euo pipefail
  . "$1/lib.sh"
  PROJ=cowork; WEB=cowork-web-1; FWH="$FW_HOOK"; FWL=(cat "$FW_LIST"); FWX=1; QS="$2"
  trap '\''XRC=$?; kit_fw_exit $XRC || XRC=$?; rm -f "${KIT_BOUND_LEFT:-}"; exit $XRC'\'' EXIT
  exit 1
' _ "$K" "$((T0 - 40))"
check "#3312 fw_exit: persistent docker ps failure reports forward_not_quiescent and still reconciles allow-list" \
  '[ $rc = 1 ] && grep -q "forward_quiescent=NO reason=ps_failed" <<<"$out" && grep -q "allow_list_trust=NO reason=forward_not_quiescent" <<<"$out" && grep -q "allow_list=reconciled rules=1" <<<"$out" && ! grep -q "unbound variable" <<<"$out" && grep -qx -- "-A NOEVIA_MS02_WEB -s 10.0.0.2/32 -j ACCEPT" "$FW_LIST"'
check "#3317 kit_fw_exit: the persistent-failure wait runs to the real 180 s deadline (not a test-only 60 s)" \
  'grep -qE "forward_quiescent=NO reason=ps_failed service=web waited=1[89][0-9]s" <<<"$out"'

# #3317: kit_fw_exit with FWX=0 (this run did not recreate web) keeps the exit code and touches nothing; a clean exit (rc 0)
# skips the quiet wait and still reconciles, and an allow-list it cannot reconcile turns rc 0 into 1.
QSTATE=$S/q6s; mkdir -p "$QSTATE"; echo always-fail >"$QSTATE/ps_mode"; echo "$T0" >"$FAKE/now"
FW_LIST=$QSTATE/fw.list; printf '%s\n' '-N NOEVIA_MS02_WEB' >"$FW_LIST"
run env PATH="$QBIN:$PATH" QSTATE="$QSTATE" FW_LIST="$FW_LIST" FW_HOOK="$FW_HOOK" bash -c '
  set -euo pipefail; . "$1/lib.sh"
  PROJ=cowork; WEB=cowork-web-1; FWH="$FW_HOOK"; FWL=(cat "$FW_LIST"); FWX=0
  trap '\''XRC=$?; kit_fw_exit $XRC || XRC=$?; rm -f "${KIT_BOUND_LEFT:-}"; exit $XRC'\'' EXIT
  exit 3
' _ "$K"
check "#3317 kit_fw_exit: FWX=0 keeps the exit code and neither waits nor reconciles" \
  '[ $rc = 3 ] && ! grep -q allow_list <<<"$out" && [ ! -f "$QSTATE/ps_calls" ] && [ "$(cat "$FW_LIST")" = "-N NOEVIA_MS02_WEB" ]'
echo fail-first >"$QSTATE/ps_mode"
run env PATH="$QBIN:$PATH" QSTATE="$QSTATE" FW_LIST="$FW_LIST" FW_HOOK="$QSTATE/no-such-hook.sh" bash -c '
  set -euo pipefail; . "$1/lib.sh"
  PROJ=cowork; WEB=cowork-web-1; FWH="$FW_HOOK"; FWL=(cat "$FW_LIST"); FWX=1
  trap '\''XRC=$?; kit_fw_exit $XRC || XRC=$?; rm -f "${KIT_BOUND_LEFT:-}"; exit $XRC'\'' EXIT
  exit 0
' _ "$K"
check "#3317 kit_fw_exit: a clean exit skips the quiet wait; an allow-list it cannot reconcile (hook missing) turns rc 0 into 1" \
  '[ $rc = 1 ] && ! grep -q allow_list_check <<<"$out" && ! grep -q forward_quiescent <<<"$out" && grep -q "allow_list=NOT_RECONCILED hook_missing=1" <<<"$out" && [ ! -f "$QSTATE/ps_calls" ]'

# #3348: kit_switch_swk takes from the extra switches file only whole, unindented switch-key lines (no comment, indent,
# prefix-lookalike or longer-named key), and never a value.
printf '%s\n' 'NOEVIA_CODE_EXTRA_OK=v-3348' '#NOEVIA_RUST_COMMENTED=1' '  NOEVIA_RUST_INDENTED=1' 'XNOEVIA_RUST_LOOKALIKE=1' \
  'CODE_ENGINE_RELAY_PORT_EXTRA=1' 'noevia_rust_lower=1' 'NOEVIA_OTHER_KEY=1' 'PATH=/bin' >"$S/extra3348.txt"
run bash -c '. "$1/lib.sh"; kit_switch_swk "$1/web-switches.txt" "" "$2"' _ "$kit" "$S/extra3348.txt"
check "#3348 kit_switch_swk: extra file contributes only anchored switch keys" \
  '[ $rc = 0 ] && grep -qE "(^|\|)NOEVIA_CODE_EXTRA_OK(\||$)" <<<"$out" && ! grep -qE "COMMENTED|INDENTED|LOOKALIKE|RELAY_PORT_EXTRA|noevia_rust_lower|NOEVIA_OTHER_KEY|PATH|v-3348" <<<"$out"'


# ---- PB24: paired-key atomic flip & rollback (CODE_ENGINE_RELAY_PORT + NOEVIA_RUST_CODE_RELAY in ONE recreate) ----
run bash "$K/switch.sh" --supports-pair
check "PB24 pair: switch.sh --supports-pair prints pair_mode=supported (rc 0)" '[ $rc = 0 ] && grep -qx pair_mode=supported <<<"$out"'
run bash "$K/rollback-switch.sh" --supports-pair
check "PB24 pair: rollback-switch.sh --supports-pair prints pair_mode=supported (rc 0)" '[ $rc = 0 ] && grep -qx pair_mode=supported <<<"$out"'

setup pair1
before_env=$(h "$A/config/.env"); before_ovr=$(h "$C/docker-compose.override.yml")

# Paired rollback DRY when both absent refuses with primary key _not_set
run env DRY=1 bash "$K/rollback-switch.sh" NOEVIA_RUST_CODE_RELAY CODE_ENGINE_RELAY_PORT
check "PB24 pair: rollback DRY when both keys absent refuses with NOEVIA_RUST_CODE_RELAY_not_set (rc 64)" '[ $rc = 64 ] && grep -q "switch_error=NOEVIA_RUST_CODE_RELAY_not_set" <<<"$out"'

# Argument & validation refusals
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair NOEVIA_RUST_CODE_RELAY 1 -
check "PB24 pair: duplicate key in --pair refused (rc 64)" '[ $rc = 64 ] && grep -q "switch_error=duplicate_key_refused" <<<"$out"'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair UNKNOWN_KEY 1 -
check "PB24 pair: unknown companion key refused (rc 64)" '[ $rc = 64 ] && grep -q "switch_error=key_refused" <<<"$out"'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair NOEVIA_RUST_SUPERVISOR_NODE 1 -
check "PB24 pair: held companion key refused (rc 64)" '[ $rc = 64 ] && grep -q "switch_error=held_switch_refused" <<<"$out"'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT badport -
check "PB24 pair: invalid companion value refused (rc 64)" '[ $rc = 64 ] && grep -q "switch_error=value_refused" <<<"$out"'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095
check "PB24 pair: truncated --pair args refused (rc 64)" '[ $rc = 64 ] && grep -q "switch_error=usage_pair" <<<"$out"'
run env DRY=1 bash "$K/rollback-switch.sh" NOEVIA_RUST_CODE_RELAY NOEVIA_RUST_CODE_RELAY
check "PB24 pair: duplicate key in rollback-switch.sh refused (rc 64)" '[ $rc = 64 ] && grep -q "switch_error=duplicate_key_refused" <<<"$out"'

# Forward paired DRY + aged CONFIRM_DRY applies BOTH keys in EXACTLY ONE recreate
up0=$(grep -c '^up ' "$FAKE/events" || true)
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out" | head -1)
check "PB24 pair: forward DRY plans BOTH keys, records 12-hex digest, does not recreate web" \
  '[ $rc = 0 ] && [[ "$dg" =~ ^[0-9a-f]{12}$ ]] && grep -qF "NOEVIA_RUST_CODE_RELAY=[1] CODE_ENGINE_RELAY_PORT=[8095]" <<<"$out" && [ "$(grep -c "^up " "$FAKE/events" || true)" = "$up0" ]'
echo $((T0 + 70)) >"$FAKE/now"
run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
up1=$(grep -c '^up ' "$FAKE/events" || true)
check "PB24 pair: CONFIRM_DRY applies BOTH keys in EXACTLY ONE recreate and container carries both" \
  '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_RUST_CODE_RELAY=\[1\] CODE_ENGINE_RELAY_PORT=\[8095\] " <<<"$out" && [ $((up1 - up0)) = 1 ] && grep -qx "NOEVIA_RUST_CODE_RELAY=1" "$FAKE/c/cowork-web-1/Env" && grep -qx "CODE_ENGINE_RELAY_PORT=8095" "$FAKE/c/cowork-web-1/Env"'

# Paired rollback DRY + real rollback removes BOTH keys in EXACTLY ONE recreate, byte-identical to pre-flip
run env DRY=1 bash "$K/rollback-switch.sh" NOEVIA_RUST_CODE_RELAY CODE_ENGINE_RELAY_PORT
check "PB24 pair: post-flip rollback DRY plans removing BOTH keys, no recreate" \
  '[ $rc = 0 ] && grep -qF "NOEVIA_RUST_CODE_RELAY=[-] CODE_ENGINE_RELAY_PORT=[-]" <<<"$out" && [ "$(grep -c "^up " "$FAKE/events" || true)" = "$up1" ]'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_CODE_RELAY CODE_ENGINE_RELAY_PORT
up2=$(grep -c '^up ' "$FAKE/events" || true)
check "PB24 pair: paired rollback removes BOTH keys in EXACTLY ONE recreate, .env & override byte-identical to pre-flip" \
  '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_RUST_CODE_RELAY=\[-\] CODE_ENGINE_RELAY_PORT=\[-\] " <<<"$out" && [ $((up2 - up1)) = 1 ] && [ "$(h "$A/config/.env")" = "$before_env" ] && [ "$(h "$C/docker-compose.override.yml")" = "$before_ovr" ] && ! grep -q "NOEVIA_RUST_CODE_RELAY=" "$FAKE/c/cowork-web-1/Env" && ! grep -q "CODE_ENGINE_RELAY_PORT=" "$FAKE/c/cowork-web-1/Env"'

# Paired forward failure (up_fail): automatic restore puts BOTH files back, zero port-only state
setup pair2
before_env2=$(h "$A/config/.env"); before_ovr2=$(h "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
dg2=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out" | head -1)
echo $((T0 + 70)) >"$FAKE/now"
touch "$FAKE/up_fail"
run env CONFIRM_DRY="$dg2" bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
check "PB24 pair: forward up_fail triggers automatic_restore=complete removing BOTH keys (.env & override byte-identical)" \
  '[ $rc = 1 ] && grep -q "automatic_restore=complete" <<<"$out" && [ "$(h "$A/config/.env")" = "$before_env2" ] && [ "$(h "$C/docker-compose.override.yml")" = "$before_ovr2" ] && ! grep -q "CODE_ENGINE_RELAY_PORT=" "$FAKE/c/cowork-web-1/Env" && ! grep -q "NOEVIA_RUST_CODE_RELAY=" "$FAKE/c/cowork-web-1/Env"'

# Paired rollback from PARTIAL port-only state (port set, switch absent) cleans up port in ONE recreate
setup pair3
before_env3=$(h "$A/config/.env"); before_ovr3=$(h "$C/docker-compose.override.yml")
printf 'CODE_ENGINE_RELAY_PORT=8095\n' >>"$A/config/.env"
awk '/^      NOEVIA_RUST_STATS: /{print; print "      CODE_ENGINE_RELAY_PORT: ${CODE_ENGINE_RELAY_PORT:-}"; next} {print}' "$C/docker-compose.override.yml" >"$C/ovr.tmp" && mv "$C/ovr.tmp" "$C/docker-compose.override.yml"
up3a=$(grep -c '^up ' "$FAKE/events" || true)
run bash "$K/rollback-switch.sh" NOEVIA_RUST_CODE_RELAY CODE_ENGINE_RELAY_PORT
up3b=$(grep -c '^up ' "$FAKE/events" || true)
check "PB24 pair: paired rollback cleans partial port-only state in ONE recreate, both absent" \
  '[ $rc = 0 ] && [ $((up3b - up3a)) = 1 ] && [ "$(h "$A/config/.env")" = "$before_env3" ] && [ "$(h "$C/docker-compose.override.yml")" = "$before_ovr3" ] && ! grep -q "CODE_ENGINE_RELAY_PORT=" "$FAKE/c/cowork-web-1/Env"'

# Paired rollback from override-only state (neither key in .env, port line stranded in override) cleans override in ONE recreate
setup pair4
before_env4=$(h "$A/config/.env"); before_ovr4=$(h "$C/docker-compose.override.yml")
awk '/^      NOEVIA_RUST_STATS: /{print; print "      CODE_ENGINE_RELAY_PORT: ${CODE_ENGINE_RELAY_PORT:-}"; next} {print}' "$C/docker-compose.override.yml" >"$C/ovr.tmp" && mv "$C/ovr.tmp" "$C/docker-compose.override.yml"
up4a=$(grep -c '^up ' "$FAKE/events" || true)
run bash "$K/rollback-switch.sh" NOEVIA_RUST_CODE_RELAY CODE_ENGINE_RELAY_PORT
up4b=$(grep -c '^up ' "$FAKE/events" || true)
check "PB24 pair: paired rollback cleans stranded override-only line in ONE recreate" \
  '[ $rc = 0 ] && [ $((up4b - up4a)) = 1 ] && [ "$(h "$A/config/.env")" = "$before_env4" ] && [ "$(h "$C/docker-compose.override.yml")" = "$before_ovr4" ]'


# ---- #3313: dynamic SWK (kit_switch_swk + switchset.sh) covers ADMISSION_LATCH, LOAD_REFUSAL, and future keys ----
run bash -c '. "$1/lib.sh"; kit_switch_swk "$1/web-switches.txt"' _ "$kit"
check "#3313: kit_switch_swk includes NOEVIA_RUST_ADMISSION_LATCH and NOEVIA_RUST_LOAD_REFUSAL from web-switches.txt" \
  '[ $rc = 0 ] && grep -qE "(^|\|)NOEVIA_RUST_ADMISSION_LATCH(\||$)" <<<"$out" && grep -qE "(^|\|)NOEVIA_RUST_LOAD_REFUSAL(\||$)" <<<"$out"'

setup sw3313
sw_env="$A/sw3313.env"
printf 'NOEVIA_RUST_ADMISSION_LATCH=rust\nNOEVIA_RUST_LOAD_REFUSAL=rust\nNOEVIA_RUST_FUTURE_SWITCH=1\nSECRET_TOKEN=must-never-echo-3313\n' >"$sw_env"
run bash -c '. "$1/lib.sh"; kit_switch_swk "$1/web-switches.txt" "$2"' _ "$kit" "$sw_env"
check "#3313: kit_switch_swk picks up future NOEVIA_RUST_* keys from .env and never echoes secrets" \
  '[ $rc = 0 ] && grep -qE "(^|\|)NOEVIA_RUST_FUTURE_SWITCH(\||$)" <<<"$out" && ! grep -q "SECRET_TOKEN" <<<"$out" && ! grep -q "must-never-echo-3313" <<<"$out"'
cp -p "$kit/switchset.sh" "$K/switchset.sh"
printf 'NOEVIA_RUST_ADMISSION_LATCH=rust\nNOEVIA_RUST_LOAD_REFUSAL=rust\nSECRET_API_KEY=qa-secret-never-shown\n' >>"$A/config/.env"
awk '/^      NOEVIA_RUST_STATS: /{print; print "      NOEVIA_RUST_ADMISSION_LATCH: ${NOEVIA_RUST_ADMISSION_LATCH:-}"; print "      NOEVIA_RUST_LOAD_REFUSAL: ${NOEVIA_RUST_LOAD_REFUSAL:-}"; next} {print}' "$C/docker-compose.override.yml" >"$C/ovr.tmp" && mv "$C/ovr.tmp" "$C/docker-compose.override.yml"
printf 'NOEVIA_RUST_ADMISSION_LATCH=rust\nNOEVIA_RUST_LOAD_REFUSAL=rust\nSECRET_API_KEY=qa-secret-never-shown\n' >>"$FAKE/c/cowork-web-1/Env"
run env SWITCHSET_APPDATA="$A" SWITCHSET_COMPOSE_DIR="$C" SWITCHSET_WEB_CONTAINER="cowork-web-1" bash "$K/switchset.sh" "$A/config/.env"
check "#3313: switchset.sh reports ADMISSION_LATCH and LOAD_REFUSAL across env, override, web, and render (no secrets)" \
  '[ $rc = 0 ] && grep -qx "NOEVIA_RUST_ADMISSION_LATCH=rust" <<<"$out" && grep -qx "NOEVIA_RUST_LOAD_REFUSAL=rust" <<<"$out" && grep -qx "env:NOEVIA_RUST_ADMISSION_LATCH=rust" <<<"$out" && grep -qx "env:NOEVIA_RUST_LOAD_REFUSAL=rust" <<<"$out" && grep -qx "override:NOEVIA_RUST_ADMISSION_LATCH" <<<"$out" && grep -qx "override:NOEVIA_RUST_LOAD_REFUSAL" <<<"$out" && grep -qx "web:NOEVIA_RUST_ADMISSION_LATCH=rust" <<<"$out" && grep -qx "web:NOEVIA_RUST_LOAD_REFUSAL=rust" <<<"$out" && ! grep -q "qa-secret-never-shown" <<<"$out"'


# ---- PB24 delta6 residual: hostcheck.sh + post.sh validation of prop/switches.post.txt ----
setup sp_val
PDIR="$S/prop"; mkdir -p "$PDIR"
cat >"$PDIR/switches.txt" <<'EOF'
NOEVIA_RUST_AUTH=1
env:NOEVIA_RUST_AUTH=1
override:NOEVIA_RUST_AUTH
override:NOEVIA_RUST_TOOL_EXEC
web:NOEVIA_RUST_AUTH=1
web:NOEVIA_RUST_TOOL_EXEC=
EOF
LC_ALL=C sort -u "$PDIR/switches.txt" -o "$PDIR/switches.txt"
cat >"$S/batch-switches.env" <<'EOF'
# PB24-style batch including a key with a pre-existing empty override line
NOEVIA_RUST_TOOL_EXEC=drive,page-save,mcp
NOEVIA_RUST_CHAT_GRANTS=1
EOF
{
  grep -vxE "web:(NOEVIA_RUST_TOOL_EXEC|NOEVIA_RUST_CHAT_GRANTS)=" "$PDIR/switches.txt" || true
  printf '%s\n' \
    "NOEVIA_RUST_TOOL_EXEC=drive,page-save,mcp" "env:NOEVIA_RUST_TOOL_EXEC=drive,page-save,mcp" "override:NOEVIA_RUST_TOOL_EXEC" "web:NOEVIA_RUST_TOOL_EXEC=drive,page-save,mcp" \
    "NOEVIA_RUST_CHAT_GRANTS=1" "env:NOEVIA_RUST_CHAT_GRANTS=1" "override:NOEVIA_RUST_CHAT_GRANTS" "web:NOEVIA_RUST_CHAT_GRANTS=1"
} | LC_ALL=C sort -u >"$PDIR/switches.post.txt"

run bash "$kit/check-switches-post.sh" "$PDIR/switches.post.txt" "$kit/held-switches.txt" "$PDIR/switches.txt" "$S/batch-switches.env"
check "PB25 switches.post: valid file passes non-empty + exact line-count formula (6-1-1+8=12) + no held keys" \
  '[ $rc = 0 ] && grep -q "switches_post=ok lines=12 expected=12 pre=6 batch=2 keys=3 held=0" <<<"$out"'

: >"$PDIR/empty.post.txt"
run bash "$kit/check-switches-post.sh" "$PDIR/empty.post.txt" "$kit/held-switches.txt" "$PDIR/switches.txt" "$S/batch-switches.env"
check "PB25 switches.post: empty 0-byte file is refused" '[ $rc = 1 ] && grep -q "empty_or_missing" <<<"$out"'

run bash "$kit/check-switches-post.sh" "$PDIR/does-not-exist.txt" "$kit/held-switches.txt"
check "PB25 switches.post: missing file is refused" '[ $rc = 1 ] && grep -q "empty_or_missing" <<<"$out"'

head -n 11 "$PDIR/switches.post.txt" >"$PDIR/trunc.post.txt"
run bash "$kit/check-switches-post.sh" "$PDIR/trunc.post.txt" "$kit/held-switches.txt" "$PDIR/switches.txt" "$S/batch-switches.env"
check "PB25 switches.post: truncated file fails line_count_mismatch" '[ $rc = 1 ] && grep -q "line_count_mismatch got=11 want=12" <<<"$out"'

{ cat "$PDIR/switches.post.txt"; printf 'NOEVIA_RUST_SUPERVISOR_NODE=1\n'; } | LC_ALL=C sort -u >"$PDIR/held.post.txt"
run bash "$kit/check-switches-post.sh" "$PDIR/held.post.txt" "$kit/held-switches.txt"
check "PB25 switches.post: held key in switches.post.txt is refused by name" '[ $rc = 1 ] && grep -q "held_keys_present:\[NOEVIA_RUST_SUPERVISOR_NODE\]" <<<"$out"'

printf 'RENDER_FAILED\n' >"$PDIR/rf.post.txt"
run bash "$kit/check-switches-post.sh" "$PDIR/rf.post.txt" "$kit/held-switches.txt"
check "PB25 switches.post: RENDER_FAILED content is refused" '[ $rc = 1 ] && grep -q "contains_render_failed" <<<"$out"'

run bash "$kit/check-switches-post.sh" "$PDIR/switches.post.txt" "$PDIR/no-held-file.txt"
check "PB25 switches.post: missing held-switches.txt fails closed" '[ $rc = 1 ] && grep -q "held_table_unreadable" <<<"$out"'

sed 's/NOEVIA_RUST_CHAT_GRANTS=1/NOEVIA_RUST_CHAT_GRANTS=9/' "$PDIR/switches.post.txt" | LC_ALL=C sort -u >"$PDIR/tamper.post.txt"
run bash "$kit/check-switches-post.sh" "$PDIR/tamper.post.txt" "$kit/held-switches.txt" "$PDIR/switches.txt" "$S/batch-switches.env"
check "PB25 switches.post: tampered value with same line count fails content_differs_from_rederived" '[ $rc = 1 ] && grep -q "content_differs_from_rederived" <<<"$out"'

hksp="$S/hk_sp_post"; mkdir -p "$hksp/prop"
cp "$kit/lib.sh" "$kit/held-switches.txt" "$kit/check-switches-post.sh" "$hksp/"
cp "$PDIR/switches.txt" "$PDIR/switches.post.txt" "$hksp/prop/"
cp "$S/batch-switches.env" "$hksp/"
cat >"$hksp/switchset.sh" <<'SSH'
#!/bin/bash
cat "${FAKE_SS_FILE:?}"
SSH
chmod +x "$hksp/switchset.sh"
cat >"$hksp/hostcheck.sh" <<'HSH'
#!/bin/bash
set -u; K=$(cd "$(dirname "$0")" && pwd); P=$K/prop; N=0; F=0
chk(){ N=$((N+1)); if [ "$2" = "$3" ]; then echo "HC ok   $1 $2 ($4)"; else echo "HC DIFF $1 kit=$2 live=$3 ($4)"; F=$((F+1)); fi; }
SS=$(timeout 60 bash "$K/switchset.sh" 2>/dev/null); chk switch_table_sha "$(sha256sum < "$P/switches.txt" 2>/dev/null | cut -c1-12)" "$(printf '%s\n' "$SS" | sha256sum | cut -c1-12)" "prop/switches.txt vs switchset.sh (keys: $(grep -E '^[A-Z_]+=' <<<"$SS" | cut -d= -f1 | tr '\n' ,))"
[ "$F" = 0 ] && { echo hostcheck=OK; exit 0; } || { echo "hostcheck=FAILED differing=$F"; exit 1; }
HSH
cat >"$hksp/post.sh" <<'PSH'
#!/bin/bash
set -u; K=$(cd "$(dirname "$0")" && pwd); F=0; fail(){ echo "POST_FAIL $*"; F=1; }; ok(){ echo "ok $*"; }
[ "$(timeout 60 bash $K/switchset.sh)" = "$(cat $K/prop/switches.post.txt)" ] && ok "switch_set_expected_after_batch keys=$(grep -E '^[A-Z_]+=' $K/prop/switches.post.txt | cut -d= -f1 | tr '\n' ,)" || fail switch_set_changed
[ $F = 0 ] && { echo "post=verified"; exit 0; } || { echo "post=FAILED"; exit 1; }
PSH

cp "$hksp/prop/switches.post.txt" "$S/good.post.txt"
: >"$hksp/prop/switches.post.txt"; : >"$S/empty.ss"
run env FAKE_SS_FILE="$S/empty.ss" bash "$hksp/post.sh"
check "PB25 switches.post (negative): old post.sh FALSE-PASSES when both switches.post.txt and switchset.sh are empty" '[ $rc = 0 ] && grep -q "post=verified" <<<"$out"'

run bash "$kit/wire-host-kit-switches-post.sh" "$hksp"
check "PB25 switches.post: wire-host-kit-switches-post.sh wires hostcheck.sh and post.sh" '[ $rc = 0 ] && grep -q "wire_host_kit_switches_post=ok" <<<"$out"'
run bash "$kit/wire-host-kit-switches-post.sh" "$hksp"
check "PB25 switches.post: wire-host-kit-switches-post.sh is idempotent" '[ $rc = 0 ] && grep -q "wire_host_kit_switches_post=ok" <<<"$out"'

run env FAKE_SS_FILE="$S/empty.ss" bash "$hksp/post.sh"
check "PB25 switches.post: wired post.sh FAILS when both switches.post.txt and switchset.sh are empty" '[ $rc = 1 ] && grep -q "POST_FAIL switch_set_changed" <<<"$out"'
run env FAKE_SS_FILE="$hksp/prop/switches.txt" bash "$hksp/hostcheck.sh"
check "PB25 switches.post: wired hostcheck.sh FAILS when switches.post.txt is empty" '[ $rc = 1 ] && grep -q "HC DIFF prop_switches_post" <<<"$out"'
cp "$S/good.post.txt" "$hksp/prop/switches.post.txt"
run env FAKE_SS_FILE="$hksp/prop/switches.txt" bash "$hksp/hostcheck.sh"
check "PB25 switches.post: wired hostcheck.sh PASSES with valid switches.post.txt" '[ $rc = 0 ] && grep -q "HC ok   prop_switches_post" <<<"$out" && grep -q "hostcheck=OK" <<<"$out"'
run env FAKE_SS_FILE="$hksp/prop/switches.post.txt" bash "$hksp/post.sh"
check "PB25 switches.post: wired post.sh PASSES with valid switches.post.txt and matching switchset.sh" '[ $rc = 0 ] && grep -q "ok switch_set_expected_after_batch" <<<"$out" && grep -q "post=verified" <<<"$out"'

# ---- #3333: CODE_RELAY single-key rollback, exit 3 on WARN, single-key <override-only>, temp-file cleanup ----
setup cr3333a
before_env=$(h "$A/config/.env"); before_ovr=$(h "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out" | head -1)
tick 70
run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
check "#3333 setup: paired CODE_RELAY + CODE_ENGINE_RELAY_PORT flipped on" '[ $rc = 0 ] && [ "$(cenv NOEVIA_RUST_CODE_RELAY)" = 1 ] && [ "$(cenv CODE_ENGINE_RELAY_PORT)" = 8095 ]'
up_a=$(grep -c '^up ' "$FAKE/events" || true)
run bash "$K/rollback-switch.sh" NOEVIA_RUST_CODE_RELAY
up_b=$(grep -c '^up ' "$FAKE/events" || true)
check "#3333: single-key rollback-switch.sh NOEVIA_RUST_CODE_RELAY auto-removes paired CODE_ENGINE_RELAY_PORT in ONE recreate" \
  '[ $rc = 0 ] && [ $((up_b - up_a)) = 1 ] && grep -qF "paired_rollback_adds=CODE_ENGINE_RELAY_PORT" <<<"$out" && [ "$(h "$A/config/.env")" = "$before_env" ] && [ "$(h "$C/docker-compose.override.yml")" = "$before_ovr" ] && [ "$(cenv NOEVIA_RUST_CODE_RELAY)" = - ] && [ "$(cenv CODE_ENGINE_RELAY_PORT)" = - ]'

setup cr3333b
before_env_b=$(h "$A/config/.env"); before_ovr_b=$(h "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out" | head -1)
tick 70
run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
up_a=$(grep -c '^up ' "$FAKE/events" || true)
run bash "$K/rollback-switch.sh" CODE_ENGINE_RELAY_PORT
up_b=$(grep -c '^up ' "$FAKE/events" || true)
check "#3333: single-key rollback-switch.sh CODE_ENGINE_RELAY_PORT auto-removes paired NOEVIA_RUST_CODE_RELAY in ONE recreate" \
  '[ $rc = 0 ] && [ $((up_b - up_a)) = 1 ] && grep -qF "paired_rollback_adds=NOEVIA_RUST_CODE_RELAY" <<<"$out" && [ "$(h "$A/config/.env")" = "$before_env_b" ] && [ "$(h "$C/docker-compose.override.yml")" = "$before_ovr_b" ]'

setup cr3333c
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out" | head -1)
tick 70
run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
run env ROLLBACK=1 bash "$K/switch.sh" NOEVIA_RUST_CODE_RELAY - 1
check "#3333: direct ROLLBACK=1 switch.sh leaving CODE_ENGINE_RELAY_PORT warns and exits 3 (verified_with_warnings)" \
  '[ $rc = 3 ] && grep -q "WARN remaining_dependency_gap:CODE_ENGINE_RELAY_PORT>NOEVIA_RUST_CODE_RELAY" <<<"$out" && grep -q "^switch=verified_with_warnings " <<<"$out"'
# #3364: a single-key rollback of an ABSENT key whose coupled partner is still present removes the partner (the safe direction), exit 0.
run bash "$K/rollback-switch.sh" NOEVIA_RUST_CODE_RELAY
check "#3364: rollback-switch.sh of absent NOEVIA_RUST_CODE_RELAY removes the stranded CODE_ENGINE_RELAY_PORT partner, exit 0" \
  '[ $rc = 0 ] && grep -qF "paired_rollback_adds=CODE_ENGINE_RELAY_PORT" <<<"$out" && grep -q "^switch=verified CODE_ENGINE_RELAY_PORT=\[-\]" <<<"$out" && [ "$(cenv CODE_ENGINE_RELAY_PORT)" = - ] && ! grep -q "^CODE_ENGINE_RELAY_PORT=" "$A/config/.env"'

# #3364: rollback-switch.sh passes switch.sh's exit 3 through: the key IS removed, a dependent key is named in a WARN line.
setup dg3364; before_dg=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_USAGE_WRITES 1 -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out" | head -1); tick 70
run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_USAGE_WRITES 1 -
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_CHAT_BRIDGES 1 -; dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out" | head -1); tick 70
run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_CHAT_BRIDGES 1 -
check "#3364 setup: USAGE_WRITES then CHAT_BRIDGES flipped on" '[ $rc = 0 ] && [ "$(cenv NOEVIA_RUST_USAGE_WRITES)" = 1 ] && [ "$(cenv NOEVIA_RUST_CHAT_BRIDGES)" = 1 ]'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_USAGE_WRITES
check "#3364: rollback-switch.sh of a required key exits 3 (verified_with_warnings), the key is removed and the dependent named" \
  '[ $rc = 3 ] && grep -q "^WARN remaining_dependency_gap:NOEVIA_RUST_CHAT_BRIDGES>NOEVIA_RUST_USAGE_WRITES" <<<"$out" && grep -q "^switch=verified_with_warnings NOEVIA_RUST_USAGE_WRITES=\[-\]" <<<"$out" && [ "$(cenv NOEVIA_RUST_USAGE_WRITES)" = - ] && ! grep -q "^NOEVIA_RUST_USAGE_WRITES=" "$A/config/.env"'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_CHAT_BRIDGES
check "#3364: rolling back the named dependent next exits 0 and both files are back to their pre-flip bytes" \
  '[ $rc = 0 ] && grep -q "^switch=verified NOEVIA_RUST_CHAT_BRIDGES=\[-\]" <<<"$out" && ! grep -q remaining_dependency_gap <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before_dg" ]'

setup cr3333d
before_env_d=$(h "$A/config/.env"); before_ovr_d=$(h "$C/docker-compose.override.yml")
awk '/^      NOEVIA_RUST_STATS: /{print; print "      NOEVIA_RUST_DRIVE_TOOLS: ${NOEVIA_RUST_DRIVE_TOOLS:-}"; next} {print}' "$C/docker-compose.override.yml" >"$C/ovr.tmp" && mv "$C/ovr.tmp" "$C/docker-compose.override.yml"
up_a=$(grep -c '^up ' "$FAKE/events" || true)
run bash "$K/rollback-switch.sh" NOEVIA_RUST_DRIVE_TOOLS
up_b=$(grep -c '^up ' "$FAKE/events" || true)
check "#3333: single-key rollback-switch.sh cleans stranded <override-only> line in ONE recreate" \
  '[ $rc = 0 ] && [ $((up_b - up_a)) = 1 ] && [ "$(h "$A/config/.env")" = "$before_env_d" ] && [ "$(h "$C/docker-compose.override.yml")" = "$before_ovr_d" ]'

setup cr3333e
err_bin="$S/err_bin"; mkdir -p "$err_bin"
cat >"$err_bin/awk" <<'ASH'
#!/usr/bin/env bash
for a in "$@"; do
  case "$a" in *NOEVIA_RUST_DRIVE_TOOLS:*) exit 99 ;; esac
done
exec /usr/bin/awk "$@"
ASH
chmod +x "$err_bin/awk"
run env PATH="$err_bin:$PATH" DRY=1 bash "$K/switch.sh" NOEVIA_RUST_DRIVE_TOOLS 1 -
leftovers=$(find "$A/config" "$C" -maxdepth 1 \( -name ".sw.*" -o -name ".sws.*" \) 2>/dev/null | wc -l | tr -d " ")
check "#3333: mid-loop error in switch.sh cleans up all .sw.* and .sws.* temp files (leftovers=$leftovers)" \
  '[ $rc != 0 ] && [ "$leftovers" = 0 ]'

# ---- PB25 SIGPIPE regressions: rollback-web.sh:81 + qual.sh:99 / diag-full.sh:94 (waitlog) ----
cutover rbw_sigpipe
python3 - "$C/docker-compose.override.yml" <<'PYPAD'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
txt = p.read_text()
anchor = "      NOEVIA_RUST_STATS: ${NOEVIA_RUST_STATS:-0}\n"
assert anchor in txt
pad = "      NOEVIA_RUST_DRIVE_TOOLS: ${NOEVIA_RUST_DRIVE_TOOLS:-}\n" + "".join(
    f"      # web_pad_{i:05d}_0123456789abcdef0123456789abcdef0123456789abcdef\n" for i in range(2500)
)
p.write_text(txt.replace(anchor, anchor + pad, 1))
PYPAD
run env DRY=1 bash "$K/rollback-web.sh" "$B"
check "PB25 SIGPIPE: rollback-web.sh detects stale override line on >128KB override under pipefail+trap-PIPE" \
  '[ $rc = 0 ] && grep -qF "stale_override_lines=[NOEVIA_RUST_DRIVE_TOOLS ]" <<<"$out"'

setup sp_waitlog
wl_bin="$S/wl_bin"; mkdir -p "$wl_bin"
cat >"$wl_bin/docker" <<'DSH'
#!/usr/bin/env bash
if [ "${1:-}" = logs ]; then
  printf '%s\n' '{"event":"egress.control_ready"}'
  python3 -c 'import sys; sys.stdout.write(("log_pad_0123456789abcdef0123456789abcdef0123456789abcdef\n") * 4000)'
  exit $?
fi
exit 1
DSH
chmod +x "$wl_bin/docker"
run env PATH="$wl_bin:$PATH" bash -c 'set -euo pipefail; trap "" HUP PIPE; W=w; docker logs $W 2>&1 | grep -qF "{\"event\":\"egress.control_ready\"}"'
check "PB25 SIGPIPE (negative): old docker logs | grep -qF FAILS with EPIPE on >128KB logs under pipefail+trap-PIPE" '[ $rc != 0 ]'
check "#3363: lib.sh no longer carries the unused kit_waitlog (the host kit's own waitlog is patched by fix-host-kit-sigpipe.sh)" '! grep -q kit_waitlog "$kit/lib.sh"'

sp_hk="$S/hk_sp"; mkdir -p "$sp_hk"
for f in qual.sh diag-full.sh; do
  cat >"$sp_hk/$f" <<'HSH'
#!/bin/bash
set -euo pipefail; trap '' HUP PIPE
W=w
waitlog(){ local p=$1 t0=$(date +%s); while [ $(( $(date +%s)-t0 )) -lt ${2:-60} ]; do docker logs $W 2>&1 | grep -qF "$p" && { echo "$(( $(date +%s)-t0 ))s"; return 0; }; sleep 1; done; echo TIMEOUT; return 1; }
waitlog '{"event":"egress.control_ready"}' 2
HSH
done
run env PATH="$wl_bin:$PATH" bash "$sp_hk/qual.sh"
check "PB25 SIGPIPE (negative): unpatched qual.sh waitlog FAILS (TIMEOUT) on >128KB logs" '[ $rc != 0 ] && grep -q "TIMEOUT" <<<"$out"'
run bash "$kit/fix-host-kit-sigpipe.sh" "$sp_hk"
check "PB25 SIGPIPE: fix-host-kit-sigpipe.sh patches qual.sh and diag-full.sh" '[ $rc = 0 ] && grep -q "fix_host_kit_sigpipe=ok" <<<"$out"'
run bash "$kit/fix-host-kit-sigpipe.sh" "$sp_hk"
check "PB25 SIGPIPE: fix-host-kit-sigpipe.sh is idempotent" '[ $rc = 0 ] && grep -q "fix_host_kit_sigpipe=ok" <<<"$out"'
for f in qual.sh diag-full.sh; do
  run env PATH="$wl_bin:$PATH" bash "$sp_hk/$f"
  check "PB25 SIGPIPE: patched $f waitlog PASSES on >128KB logs under pipefail+trap-PIPE" '[ $rc = 0 ] && grep -qE "^[0-9]+s$" <<<"$out"'
done

# ---- PB25: NOEVIA_RUST_NODE_PRESENCE_EAGER row + kit_switch_swk wiring (qual.sh, diag-full.sh, port4.sh) ----
setup pb25_eager
for v in 1 0 ""; do
  printf 'NOEVIA_RUST_NODE_PRESENCE_EAGER=%s\n' "$v" >"$A/e_ok.env"
  run bash "$K/check-env-values.sh" "$A/e_ok.env"
  check "PB25 eager: check-env-values accepts NOEVIA_RUST_NODE_PRESENCE_EAGER=[$v]" '[ $rc = 0 ] && grep -q "env_values=ok" <<<"$out"'
done
for badv in true on yes 2 " 1" "1 "; do
  printf 'NOEVIA_RUST_NODE_PRESENCE_EAGER=%s\n' "$badv" >"$A/e_bad.env"
  run bash "$K/check-env-values.sh" "$A/e_bad.env"
  check "PB25 eager: check-env-values refuses strict-invalid value for NOEVIA_RUST_NODE_PRESENCE_EAGER without echoing value" \
    '[ $rc = 1 ] && grep -q "NOEVIA_RUST_NODE_PRESENCE_EAGER" <<<"$out" && ! grep -qF "=$badv" <<<"$out"'
done
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_NODE_PRESENCE_EAGER true -
check "PB25 eager: switch.sh refuses non-strict value true (rc 64)" '[ $rc = 64 ] && grep -q "switch_error=value_refused" <<<"$out"'
before_e=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_NODE_PRESENCE_EAGER 1 -
dg_e=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out" | head -1)
check "PB25 eager: forward DRY plans NOEVIA_RUST_NODE_PRESENCE_EAGER=1" '[ $rc = 0 ] && [[ "$dg_e" =~ ^[0-9a-f]{12}$ ]]'
tick 70
run env CONFIRM_DRY="$dg_e" bash "$K/switch.sh" NOEVIA_RUST_NODE_PRESENCE_EAGER 1 -
check "PB25 eager: forward flip sets NOEVIA_RUST_NODE_PRESENCE_EAGER=1" '[ $rc = 0 ] && [ "$(cenv NOEVIA_RUST_NODE_PRESENCE_EAGER)" = 1 ]'
run bash "$K/rollback-switch.sh" NOEVIA_RUST_NODE_PRESENCE_EAGER
check "PB25 eager: rollback restores .env and override byte-identical" '[ $rc = 0 ] && [ "$(cenv NOEVIA_RUST_NODE_PRESENCE_EAGER)" = - ] && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$before_e" ]'

mtree="$S/pb25_tree"
mkdir -p "$mtree/rs/bins/noevia-server/src" "$mtree/core/server"
printf 'pub const EAGER_SWITCH: &str = "NOEVIA_RUST_NODE_PRESENCE_EAGER";\n' >"$mtree/rs/bins/noevia-server/src/node_presence.rs"
grep -E '^NOEVIA_RUST_NODE_PRESENCE_EAGER ' "$kit/web-switches.txt" >"$S/ws_one.txt"
grep -E '^NOEVIA_RUST_NODE_PRESENCE_EAGER ' "$kit/switch-code.txt" >"$S/sc_one.txt"
run env KIT_WEB_SWITCHES="$S/ws_one.txt" KIT_SWITCH_CODE="$S/sc_one.txt" bash "$kit/check-switch-rows.sh" "$mtree"
check "PB25 eager: check-switch-rows passes when front node_presence.rs defines EAGER_SWITCH" '[ $rc = 0 ] && grep -q "row ok NOEVIA_RUST_NODE_PRESENCE_EAGER side=front" <<<"$out" && grep -q "code rows ok NOEVIA_RUST_NODE_PRESENCE_EAGER" <<<"$out"'
: >"$mtree/rs/bins/noevia-server/src/node_presence.rs"
run env KIT_WEB_SWITCHES="$S/ws_one.txt" KIT_SWITCH_CODE="$S/sc_one.txt" bash "$kit/check-switch-rows.sh" "$mtree"
check "PB25 eager: check-switch-rows refuses when node_presence.rs lacks EAGER_SWITCH" '[ $rc = 1 ] && grep -q "ROW_WRONG NOEVIA_RUST_NODE_PRESENCE_EAGER" <<<"$out"'

run bash -c '. "$1/lib.sh"; kit_switch_swk "$1/web-switches.txt"' _ "$kit"
check "PB25 swk: kit_switch_swk includes NOEVIA_RUST_NODE_PRESENCE_EAGER" '[ $rc = 0 ] && grep -qE "(^|\|)NOEVIA_RUST_NODE_PRESENCE_EAGER(\||$)" <<<"$out"'
run bash -c '. "$1/lib.sh"; kit_switch_swk "$2/nonexistent-ws.txt" "$3"' _ "$kit" "$S" "$A/config/.env"
check "PB25 swk: kit_switch_swk fails closed when web-switches.txt is unreadable" '[ $rc != 0 ] && [ -z "$out" ]'
printf 'NOEVIA_RUST_EXTRA_ONE=1\nSECRET_EXTRA_KEY=must-not-appear\n' >"$S/extra.txt"
run bash -c '. "$1/lib.sh"; kit_switch_swk "$1/web-switches.txt" "" "$2"' _ "$kit" "$S/extra.txt"
check "PB25 swk: kit_switch_swk filters extra-file to switch key prefixes only" '[ $rc = 0 ] && grep -qE "(^|\|)NOEVIA_RUST_EXTRA_ONE(\||$)" <<<"$out" && ! grep -q "SECRET_EXTRA_KEY" <<<"$out"'
run bash -c '. "$1/lib.sh"; kit_switch_swk_port "$1/web-switches.txt"' _ "$kit"
check "PB25 swk: kit_switch_swk_port includes web-switches and legacy port keys" '[ $rc = 0 ] && grep -qE "(^|\|)NOEVIA_RUST_NODE_PRESENCE_EAGER(\||$)" <<<"$out" && grep -qE "(^|\|)AUTOTUNE_RUNNER_IMPL(\||$)" <<<"$out" && grep -qE "(^|\|)NOEVIA_RUST_COWORK(\||$)" <<<"$out"'

hk="$S/hostkit_static"; mkdir -p "$hk/prop"
cp "$kit/lib.sh" "$kit/web-switches.txt" "$hk/"
printf 'NOEVIA_RUST_FUTURE_HOST=1\nSECRET_HOST=never-leak\n' >"$S/host.env"
printf 'NOEVIA_RUST_PROP_ONLY=1\n' >"$hk/prop/switches.txt"
for f in qual.sh diag-full.sh; do
  cat >"$hk/$f" <<'HSH'
#!/bin/bash
set -u; K=${1:?}; A=${2:?}; P=$K/prop
SWK='NOEVIA_CODE_EXECUTOR|NOEVIA_CHAT_EXECUTOR'
printf 'SWK_PORT=%s\nSWK=%s\n' "${SWK_PORT:-}" "$SWK"
HSH
done
cat >"$hk/port4.sh" <<'HSH'
#!/bin/bash
set -u; K=$(cd "$(dirname "$0")" && pwd)
fail(){ echo "P4_FAIL $*"; exit 1; }
SWK='NOEVIA_CODE_EXECUTOR|NOEVIA_CHAT_EXECUTOR'
printf 'SWK=%s\n' "$SWK"
HSH
run bash "$hk/qual.sh" "$hk" "$S"
check "PB25 swk (negative): old static qual.sh misses NOEVIA_RUST_NODE_PRESENCE_EAGER" '! grep -q "NOEVIA_RUST_NODE_PRESENCE_EAGER" <<<"$out"'
run bash "$kit/wire-host-kit-swk.sh" "$hk"
check "PB25 swk: wire-host-kit-swk.sh succeeds on static qual/diag-full/port4" '[ $rc = 0 ] && grep -q "wire_host_kit_swk=ok" <<<"$out"'
run bash "$kit/wire-host-kit-swk.sh" "$hk"
check "PB25 swk: wire-host-kit-swk.sh is idempotent on already-wired kit" '[ $rc = 0 ] && grep -q "wire_host_kit_swk=ok" <<<"$out"'
mkdir -p "$S/host_a/config"; cp "$S/host.env" "$S/host_a/config/.env"
for f in qual.sh diag-full.sh; do
  run bash "$hk/$f" "$hk" "$S/host_a"
  check "PB25 swk: wired $f dynamically derives SWK_PORT and SWK incl NODE_PRESENCE_EAGER + env + prop" \
    '[ $rc = 0 ] && grep -q "NOEVIA_RUST_NODE_PRESENCE_EAGER" <<<"$out" && grep -q "NOEVIA_RUST_FUTURE_HOST" <<<"$out" && grep -q "NOEVIA_RUST_PROP_ONLY" <<<"$out" && ! grep -q "SECRET_HOST" <<<"$out"'
done
run env PORT4_ENV="$S/host_a/config/.env" bash "$hk/port4.sh"
check "PB25 swk: wired port4.sh dynamically derives SWK incl NODE_PRESENCE_EAGER + env" \
  '[ $rc = 0 ] && grep -q "NOEVIA_RUST_NODE_PRESENCE_EAGER" <<<"$out" && grep -q "NOEVIA_RUST_FUTURE_HOST" <<<"$out" && ! grep -q "SECRET_HOST" <<<"$out"'

# ---- PB25 kit follow-up: wire verifies lib.sh fns (a); empty/unreadable web-switches fail closed (f); no temp per source (h) ----
: >"$S/ws_empty.txt"; printf '# only a comment\n\n' >"$S/ws_comment.txt"; mkdir -p "$S/ws_dir"
for w in ws_empty.txt ws_comment.txt ws_dir nonexistent-ws.txt; do
  run bash -c '. "$1/lib.sh"; kit_switch_swk_port "$2/$3"' _ "$kit" "$S" "$w"
  check "PB25 kit fix: kit_switch_swk_port fails closed on $w" '[ $rc != 0 ] && [ -z "$out" ]'
  run bash -c '. "$1/lib.sh"; kit_switch_swk --with-legacy "$2/$3" "" ""' _ "$kit" "$S" "$w"
  check "PB25 kit fix: kit_switch_swk --with-legacy fails closed on $w (no legacy-only list)" '[ $rc != 0 ] && [ -z "$out" ]'
done
run bash -c '. "$1/lib.sh"; kit_switch_swk "$2/ws_empty.txt" "" ""' _ "$kit" "$S"
check "PB25 kit fix: kit_switch_swk fails closed on an empty web-switches.txt" '[ $rc != 0 ] && [ -z "$out" ]'
run bash -c '. "$1/lib.sh"; kit_switch_swk_port "$1/web-switches.txt" && kit_switch_swk --with-legacy "$1/web-switches.txt"' _ "$kit"
check "PB25 kit fix: the real web-switches.txt still derives both lists" '[ $rc = 0 ] && grep -q NOEVIA_RUST_NODE_PRESENCE_EAGER <<<"$out"'
# (a) wire refuses a lib.sh without the functions
for miss in kit_switch_swk_port kit_switch_swk with_legacy; do
  hk2="$S/hostkit_nolib_$miss"; mkdir -p "$hk2"; cp -r "$hk"/. "$hk2/"
  case "$miss" in
    with_legacy) sed -i 's/--with-legacy/--legacy-gone/g' "$hk2/lib.sh";;
    *) sed -i "s/^${miss}[[:space:]]*()/_renamed_${miss}()/" "$hk2/lib.sh";;
  esac
  cp "$S/hostkit_static/qual.sh" "$hk2/qual.sh" 2>/dev/null || true
  run bash "$kit/wire-host-kit-swk.sh" "$hk2"
  check "PB25 kit fix: wire-host-kit-swk.sh refuses a lib.sh lacking $miss" '[ $rc = 64 ] && grep -q "wire_swk_error=lib_missing_kit_switch_swk" <<<"$out"'
done
# (h) sourcing lib.sh leaves no temp file behind
n0=$(find /tmp -maxdepth 1 -name 'kit-bound-left.*' 2>/dev/null | wc -l)
for i in 1 2 3; do bash -c '. "$1/lib.sh"' _ "$kit"; done
n1=$(find /tmp -maxdepth 1 -name 'kit-bound-left.*' 2>/dev/null | wc -l)
check "PB25 kit fix: sourcing lib.sh leaves no kit-bound-left temp file (before=$n0 after=$n1)" '[ "$n1" -le "$n0" ]'

# ---------------- #3231: rollback-switch.sh and switch.sh refuse an unreadable .env with env_unreadable (never KEY_not_set) ----------------
setup u3231
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 61; run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
printf 'CANARY_3231=qa-never-echo-3231\n' >>"$A/config/.env"
chmod 000 "$A/config/.env"
if [ -r "$A/config/.env" ]; then
  echo "skip - #3231 tests need a non-root run (root reads a mode-000 file)"
else
  run bash "$K/rollback-switch.sh" NOEVIA_RUST_RETRIEVAL
  check "#3231: rollback-switch.sh says env_unreadable, not KEY_not_set, and prints no contents (exit 64)"     '[ $rc = 64 ] && grep -q "^switch_error=env_unreadable" <<<"$out" && ! grep -q not_set <<<"$out" && ! grep -qF -e qa-never-echo-3231 -e "$SECRET" <<<"$out"'
  run env ROLLBACK=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL - shadow
  check "#3231: switch.sh ROLLBACK=1 on an unreadable .env refuses with env_unreadable (exit 64)"     '[ $rc = 64 ] && grep -q "^switch_error=env_unreadable" <<<"$out" && ! grep -qF -e qa-never-echo-3231 -e "$SECRET" <<<"$out"'
  run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL on shadow
  check "#3231: forward switch.sh on an unreadable .env refuses with env_unreadable (exit 64)"     '[ $rc = 64 ] && grep -q "^switch_error=env_unreadable" <<<"$out" && ! grep -qF -e qa-never-echo-3231 -e "$SECRET" <<<"$out"'
  chmod 600 "$A/config/.env"
  mv "$A/config/.env" "$A/config/.env.away"
  run bash "$K/rollback-switch.sh" NOEVIA_RUST_RETRIEVAL
  check "#3231: rollback-switch.sh on a missing .env refuses with env_unreadable, not KEY_not_set (exit 64)"     '[ $rc = 64 ] && grep -q "^switch_error=env_unreadable" <<<"$out" && ! grep -q not_set <<<"$out"'
  mv "$A/config/.env.away" "$A/config/.env"
  run bash "$K/rollback-switch.sh" NOEVIA_RUST_RETRIEVAL
  check "#3231: readable again, rollback-switch.sh succeeds"     '[ $rc = 0 ] && [ "$(cenv NOEVIA_RUST_RETRIEVAL)" = - ]'
fi

# ---------------- #3230: key_in_base_compose refuses with exit 1 (nothing changed), then rollback-switch.sh succeeds after removing the base line ----------------
setup u3230
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 61; run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
cp -p "$C/docker-compose.yml" "$C/docker-compose.yml.bak3230"
printf '      - NOEVIA_RUST_RETRIEVAL=${NOEVIA_RUST_RETRIEVAL:-}
' >>"$C/docker-compose.yml"
run bash "$K/rollback-switch.sh" NOEVIA_RUST_RETRIEVAL
check "#3230: key_in_base_compose refuses rollback-switch.sh with exit 1 and changes nothing"   '[ $rc = 1 ] && grep -q "switch_error=key_in_base_compose" <<<"$out" && [ "$(cenv NOEVIA_RUST_RETRIEVAL)" = shadow ]'
mv "$C/docker-compose.yml.bak3230" "$C/docker-compose.yml"
run bash "$K/rollback-switch.sh" NOEVIA_RUST_RETRIEVAL
check "#3230: after removing the exact base-compose line, re-running rollback-switch.sh succeeds"   '[ $rc = 0 ] && [ "$(cenv NOEVIA_RUST_RETRIEVAL)" = - ]'

# ---------------- #3214: the guards read the `KEY: value` .env form, the operator's shell and the Compose files ----------------
CV=qa-3214-value-never-printed; HK=NOEVIA_RUST_SUPERVISOR_NODE; WK=NOEVIA_RUST_DRIVE_TOOLS
held() { run bash "$K/check-env-held.sh" "$@"; }
vals() { run bash "$K/check-env-values.sh" "$@"; }
refused_held() { [ $rc = 1 ] && grep -q "^env_held=REFUSED keys=\[$HK\] where=\[$1\]" <<<"$out" && ! grep -qF -e "$CV" -e "$SECRET" <<<"$out"; }
refused_vals() { [ $rc = 1 ] && grep -qF "env_values=REFUSED keys=[$WK] where=[$1]" <<<"$out" && ! grep -qF -e "$CV" -e "$SECRET" <<<"$out"; }
setup e3214; cp "$A/config/.env" "$S/env.keep"; cp "$C/docker-compose.yml" "$S/base.keep"; cp "$C/docker-compose.override.yml" "$S/ovr.keep"
fresh() { cp "$S/env.keep" "$A/config/.env"; cp "$S/base.keep" "$C/docker-compose.yml"; cp "$S/ovr.keep" "$C/docker-compose.override.yml"; }
held "$A/config/.env"; check "#3214: the fixture (.env, base and override) passes check-env-held.sh" '[ $rc = 0 ] && grep -qx env_held=ok <<<"$out"'
vals "$A/config/.env"; check "#3214: the fixture passes check-env-values.sh" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
# (a) the .env `KEY: value` form, which Compose's dotenv parser reads (checked on Compose v2.40.3 and v5.6.1).
for line in "$HK: $CV" "  export $HK : $CV" "$HK:$CV" "$HK: \"$CV\""; do
  fresh; printf '%s\n' "$line" >>"$A/config/.env"; held "$A/config/.env"
  check "#3214 (a): check-env-held.sh refuses the .env form [${line%%:*}:...], naming env: as the source" 'refused_held "$HK@env:"'
done
fresh; printf '%s:\n%s: ""\n# %s: 1\n' "$HK" "$HK" "$HK" >>"$A/config/.env"; held "$A/config/.env"
check "#3214 (a): an empty or commented-out \`KEY:\` line is not a held key" '[ $rc = 0 ]'
fresh; printf '%s: 1\n' "$WK" >>"$A/config/.env"; vals "$A/config/.env"
check "#3214 (a): check-env-values.sh refuses a switch in the \`KEY: value\` form (no kit reader sees it)" 'refused_vals "$WK@env:"'
fresh; printf '%s:\n' "$WK" >>"$A/config/.env"; vals "$A/config/.env"
check "#3214 (a): an empty \`KEY:\` switch line passes check-env-values.sh" '[ $rc = 0 ]'
fresh; printf 'URL_OF_THING=http://qa.test:1\n%s=1\n' "$WK" >>"$A/config/.env"; vals "$A/config/.env"
check "#3214 (a): a value with a colon after \`=\` is still the \`=\` form" '[ $rc = 0 ]'
fresh; printf '%s: %s\nOTHER=1\n' "$WK" "$CV" >"$S/colon.env"
run bash -c ". '$K/lib.sh'; env_key_count '$S/colon.env' $WK; env_drop '$S/colon.env' $WK; env_roll_old '$S/colon.env' $WK"
check "#3214 (a): the rollback readers count, label and remove a \`KEY: value\` line" '[ "$(sed -n 1p <<<"$out")" = 1 ] && [ "$(sed -n 2p <<<"$out")" = OTHER=1 ] && [ "$(sed -n 3p <<<"$out")" = "$CV" ]'
# (b) a key exported in the shell the guard (and the kit's own `up`) runs in.
fresh; run env "$HK=$CV" bash "$K/check-env-held.sh" "$A/config/.env"
check "#3214 (b): check-env-held.sh refuses a held key exported in the shell, never printing it" 'refused_held "$HK@shell"'
run env "$HK=" bash "$K/check-env-held.sh" "$A/config/.env"; check "#3214 (b): an empty shell export is not a held key" '[ $rc = 0 ]'
run env "$WK=$CV" bash "$K/check-env-values.sh" "$A/config/.env"
check "#3214 (b): check-env-values.sh refuses a shell export its row does not allow" 'refused_vals "$WK@shell"'
for v in 1 0 ''; do run env "$WK=$v" bash "$K/check-env-values.sh" "$A/config/.env"; check "#3214 (b): a shell export [$v] the row allows passes" '[ $rc = 0 ]'; done
WKV=$WK; run env "$WKV=true" bash -c "cd '$K' && DRY=1 bash switch.sh NOEVIA_RUST_RETRIEVAL shadow -"
check "#3214 (b): switch.sh refuses a forward flip while the shell exports a bad switch value" '[ $rc != 0 ] && grep -q "switch_error=env_switch_value_not_strict:$WK" <<<"$out"'
run env "$HK=1" bash -c "cd '$K' && DRY=1 bash switch.sh NOEVIA_RUST_RETRIEVAL shadow -"
check "#3214 (b): switch.sh refuses a forward flip while the shell exports a held key" '[ $rc != 0 ] && grep -q "switch_error=env_carries_held_switch:$HK" <<<"$out"'
# (c) the Compose base and override files.
fresh; printf '      %s: "%s"\n' "$HK" "$CV" >>"$C/docker-compose.yml"; held "$A/config/.env"
check "#3214 (c): a held key given a value in docker-compose.yml is refused" 'refused_held "$HK@compose:docker-compose.yml"'
fresh; printf '      - %s=%s\n' "$HK" "$CV" >>"$C/docker-compose.override.yml"; held "$A/config/.env"
check "#3214 (c): a held key in the override's list form is refused" 'refused_held "$HK@compose:docker-compose.override.yml"'
fresh; printf '      - "%s=%s"\n' "$HK" "$CV" >>"$C/docker-compose.yml"; held "$A/config/.env"
check "#3214 (c): a quoted list item is refused" 'refused_held "$HK@compose:docker-compose.yml"'
for line in "      $HK: \${$HK:-1}" "      $HK: \${OTHER_QA:-}" "    environment: {$HK: 1}" "      $HK: >" "      $HK: \$OTHER_QA"; do
  fresh; printf '%s\n' "$line" >>"$C/docker-compose.override.yml"; held "$A/config/.env"
  check "#3214 (c): a default, another variable, a flow mapping or a block scalar is refused [${line#      }]" 'refused_held "$HK@compose:docker-compose.override.yml"'
done
for line in "      $HK: \${$HK:-}" "      $HK: \${$HK}" "      $HK: \$$HK" "      - $HK" "      $HK:" "      $HK: \${$HK:?needed}" "      # $HK: 1" "      OTHER_QA: \${$HK:-1}" "      $HK: '\${$HK-}'"; do
  fresh; printf '%s\n' "$line" >>"$C/docker-compose.override.yml"; held "$A/config/.env"
  check "#3214 (c): a pass-through, a comment or a reference from another key is not a held value [${line#      }]" '[ $rc = 0 ] && grep -qx env_held=ok <<<"$out"'
done
fresh; printf '      %s: "true"\n' "$WK" >>"$C/docker-compose.yml"; vals "$A/config/.env"
check "#3214 (c): check-env-values.sh refuses a switch value in docker-compose.yml" 'refused_vals "$WK@compose:docker-compose.yml"'
fresh; printf '      %s: ${%s:-on}\n' "$WK" "$WK" >>"$C/docker-compose.override.yml"; vals "$A/config/.env"
check "#3214 (c): check-env-values.sh refuses a default its row does not allow" 'refused_vals "$WK@compose:docker-compose.override.yml"'
for line in "      $WK: 1" "      $WK: \"1\"" "      $WK: \${$WK:-}" "      - $WK=1" "      $WK: \${$WK:-1}"; do
  fresh; printf '%s\n' "$line" >>"$C/docker-compose.override.yml"; vals "$A/config/.env"
  check "#3214 (c): a value or pass-through the row allows passes [${line#      }]" '[ $rc = 0 ] && grep -qx env_values=ok <<<"$out"'
done
fresh; printf '      %s: "true"\n' "$WK" >>"$C/docker-compose.override.yml"; run bash -c "cd '$K' && DRY=1 bash switch.sh NOEVIA_RUST_RETRIEVAL shadow -"
check "#3214 (c): switch.sh refuses a forward flip while the override gives a switch a bad value" '[ $rc != 0 ] && grep -q "switch_error=env_switch_value_not_strict:$WK" <<<"$out"'
# Which Compose files: the ones named, else KIT_COMPOSE_DIR, else kit.conf's COMPOSE_DIR; none to be found, or unreadable, refuses.
fresh; printf '      %s: 1\n' "$HK" >"$S/other.yml"; held "$A/config/.env" "$S/other.yml"
check "#3214: Compose files named after the .env are the ones read" 'refused_held "$HK@compose:other.yml"'
held "$A/config/.env" "$S/missing.yml"; check "#3214: a named Compose file that is missing refuses (64)" '[ $rc = 64 ] && grep -qx env_held_error=compose_unreadable <<<"$out"'
vals "$A/config/.env" "$S/missing.yml"; check "#3214: the same for check-env-values.sh (64)" '[ $rc = 64 ] && grep -qx env_values_error=compose_unreadable <<<"$out"'
mkdir -p "$S/cdir"; cp "$S/other.yml" "$S/cdir/docker-compose.yml"; run env KIT_COMPOSE_DIR="$S/cdir" bash "$K/check-env-held.sh" "$A/config/.env"
check "#3214: KIT_COMPOSE_DIR names the Compose project" 'refused_held "$HK@compose:docker-compose.yml"'
run env KIT_COMPOSE_DIR="$S/nope" bash "$K/check-env-held.sh" "$A/config/.env"
check "#3214: a KIT_COMPOSE_DIR without docker-compose.yml refuses (64)" '[ $rc = 64 ] && grep -qx env_held_error=compose_unreadable <<<"$out"'
mv "$K/kit.conf" "$K/kit.conf.off"
if [ ! -e /boot/config/plugins/compose.manager/projects/Cowork/docker-compose.yml ]; then
  held "$A/config/.env"; check "#3214: no kit.conf and no Compose project to be found refuses (64), never passes on the .env alone" '[ $rc = 64 ] && grep -qx env_held_error=compose_unknown <<<"$out"'
  vals "$A/config/.env"; check "#3214: the same for check-env-values.sh (64)" '[ $rc = 64 ] && grep -qx env_values_error=compose_unknown <<<"$out"'
fi
mv "$K/kit.conf.off" "$K/kit.conf"; chmod 000 "$C/docker-compose.override.yml"
if ! cat "$C/docker-compose.override.yml" >/dev/null 2>&1; then
  held "$A/config/.env"; check "#3214: an unreadable override refuses (64)" '[ $rc = 64 ] && grep -qx env_held_error=compose_unreadable <<<"$out"'
fi
chmod 644 "$C/docker-compose.override.yml"; fresh


# ==============================================================================
# #3081, #3095, #3094, #3078, #3085: cutover/rollback lock handoff, egress
# fail-closed, signal stop-and-join + quiescence, shared memory floor, bounds
# ==============================================================================

# ---- #3078: single-source memory floor for release readiness and cutover ----
setup m3078
MI=$S/meminfo
printf 'MemTotal:       32894976 kB\nMemAvailable:   10485759 kB\n' >"$MI"
run bash "$K/check-mem-floor.sh" --stage readiness --conf "$K/kit.conf" --meminfo "$MI"
check "#3078: default 10 GiB floor refuses 1 KiB below (exit 2)" \
  '[ $rc = 2 ] && grep -qx "mem_floor=FAIL stage=readiness avail_kib=10485759 floor_kib=10485760" <<<"$out"'

printf 'MemTotal:       32894976 kB\nMemAvailable:   10485760 kB\n' >"$MI"
run bash "$K/check-mem-floor.sh" --stage readiness --conf "$K/kit.conf" --meminfo "$MI"
check "#3078: default 10 GiB floor passes exactly at floor (exit 0)" \
  '[ $rc = 0 ] && grep -qx "mem_floor=ok stage=readiness avail_kib=10485760 floor_kib=10485760" <<<"$out"'

printf 'MemTotal:       32894976 kB\nMemAvailable:   10485761 kB\n' >"$MI"
run bash "$K/check-mem-floor.sh" --stage pre_commit --conf "$K/kit.conf" --meminfo "$MI"
check "#3078: default 10 GiB floor passes 1 KiB above floor (exit 0)" \
  '[ $rc = 0 ] && grep -qx "mem_floor=ok stage=pre_commit avail_kib=10485761 floor_kib=10485760" <<<"$out"'

# Custom MIN_AVAILABLE_MEM_KIB in kit.conf is shared across readiness, pre_backup, and pre_commit.
printf 'MIN_AVAILABLE_MEM_KIB=12582912\n' >>"$K/kit.conf"
printf 'MemTotal:       32894976 kB\nMemAvailable:   12582911 kB\n' >"$MI"
run bash "$K/check-mem-floor.sh" --stage readiness --conf "$K/kit.conf" --meminfo "$MI"
check "#3078: configured 12 GiB floor in kit.conf refuses 1 KiB below" \
  '[ $rc = 2 ] && grep -qx "mem_floor=FAIL stage=readiness avail_kib=12582911 floor_kib=12582912" <<<"$out"'

printf 'MemTotal:       32894976 kB\nMemAvailable:   12582912 kB\n' >"$MI"
run bash "$K/check-mem-floor.sh" --stage pre_backup --conf "$K/kit.conf" --meminfo "$MI"
check "#3078: configured 12 GiB floor passes at exact boundary" \
  '[ $rc = 0 ] && grep -qx "mem_floor=ok stage=pre_backup avail_kib=12582912 floor_kib=12582912" <<<"$out"'

printf 'MemTotal:       32894976 kB\nMemAvailable:   12582913 kB\n' >"$MI"
run bash -c '
  set -euo pipefail; K=$1; MI=$2; C=$3
  bash "$K/check-mem-floor.sh" --stage pre_backup --conf "$K/kit.conf" --meminfo "$MI"
  # Simulate memory drop during backup before commit
  printf "MemTotal:       32894976 kB\nMemAvailable:   12582911 kB\n" >"$MI"
  if bash "$K/check-mem-floor.sh" --stage pre_commit --conf "$K/kit.conf" --meminfo "$MI"; then
    echo committed >"$C"
  else
    echo "aborted_before_commit rc=$?"
  fi
' _ "$K" "$MI" "$S/committed"
check "#3078: memory drop during backup fails pre_commit check before any commit" \
  '[ $rc = 0 ] && grep -qx "mem_floor=ok stage=pre_backup avail_kib=12582913 floor_kib=12582912" <<<"$out" && grep -qx "mem_floor=FAIL stage=pre_commit avail_kib=12582911 floor_kib=12582912" <<<"$out" && grep -qx "aborted_before_commit rc=2" <<<"$out" && [ ! -e "$S/committed" ]'

run bash "$K/check-mem-floor.sh" --stage readiness --conf "$K/kit.conf" --meminfo "$S/no-such-meminfo"
check "#3078: missing meminfo fails closed (exit 3)" \
  '[ $rc = 3 ] && grep -q "mem_floor=REFUSED stage=readiness reason=meminfo_unreadable" <<<"$out"'

printf 'MemTotal: 32894976 kB\n' >"$MI"
run bash "$K/check-mem-floor.sh" --stage readiness --conf "$K/kit.conf" --meminfo "$MI"
check "#3078: meminfo without MemAvailable fails closed (exit 3)" \
  '[ $rc = 3 ] && grep -q "mem_floor=REFUSED stage=readiness reason=meminfo_unreadable" <<<"$out"'

cp "$K/kit.conf" "$S/bad-floor.conf"; sed -i 's/^MIN_AVAILABLE_MEM_KIB=.*/MIN_AVAILABLE_MEM_KIB=0/' "$S/bad-floor.conf"
printf 'MemAvailable:   20000000 kB\n' >"$MI"
run bash "$K/check-mem-floor.sh" --stage readiness --conf "$S/bad-floor.conf" --meminfo "$MI"
check "#3078: non-positive MIN_AVAILABLE_MEM_KIB=0 fails closed (exit 3)" \
  '[ $rc = 3 ] && grep -qx "mem_floor=REFUSED stage=readiness reason=floor_unreadable" <<<"$out"'

# ---- #3081: cutover automatic rollback lock coordination & release_step_running ----
cutover c3081
cat >"$S/cutover.sh" <<'CUT'
#!/bin/bash
set -euo pipefail
K=$1; B=$2; LOCK=$3; READY=$4; STOP=$5
. "$K/lib.sh"
exec 7>>"$LOCK"; flock -n 7 || { echo cutover_lock_failed; exit 1; }
touch "$READY"
qs=$(kit_epoch)
kit_bound 60 env KIT_CUTOVER_PID=$$ KIT_QUIET_SINCE="$qs" bash "$K/rollback-web.sh" "$B"
rrc=$?
touch "$STOP"; /bin/sleep 0.05
exec 7>&-
echo "cutover_auto_rb_rc=$rrc"
exit "$rrc"
CUT
chmod +x "$S/cutover.sh"
# Probe lock from outside cutover.sh (a subshell inside cutover.sh would fork a second cutover.sh process).
( set +e
  for _ in $(seq 1 100); do [ -f "$S/locked.ready" ] && break; /bin/sleep 0.02; done
  free=0; n=0
  until [ -f "$S/lockprobe.stop" ]; do
    flock -n "$F/.switch.lock" true && free=$((free + 1))
    n=$((n + 1))
    /bin/sleep 0.02
  done
  echo "probes=$n free=$free" >"$S/lockprobe.txt"
) & lp3081=$!
run bash -o pipefail "$S/cutover.sh" "$K" "$B" "$F/.switch.lock" "$S/locked.ready" "$S/lockprobe.stop"
touch "$S/lockprobe.stop"; wait "$lp3081" 2>/dev/null || true
check '#3081: cutover.sh holding fd 7 runs rollback-web.sh via kit_bound KIT_CUTOVER_PID=$$ without release_step_running' \
  '[ $rc = 0 ] && grep -q "lock=held_by_the_cutover pid=" <<<"$out" && grep -q "^rollback=verified" <<<"$out" && ! grep -qE "release_step_running|locked_by_a_flip|cutover_parent_mismatch|cutover_lock_not_held|cutover_lock_inherited" <<<"$out" && [ "$(cat "$FAKE/c/cowork-web-1/Image")" = "$OID" ] && cmp -s "$A/config/.env" "$B/.env" && grep -qE "^probes=[1-9][0-9]* free=0$" "$S/lockprobe.txt" && flock -n "$F/.switch.lock" true'

cutover c3081_badparent
run env KIT_CUTOVER_PID=$$ bash "$K/rollback-web.sh" "$B"
check "#3081: KIT_CUTOVER_PID from a non-cutover.sh parent is refused (cutover_parent_mismatch)" \
  '[ $rc != 0 ] && grep -q "rollback_error=cutover_parent_mismatch" <<<"$out"'

run bash -c 'exec 7>>"$1"; flock -n 7; KIT_CUTOVER_PID=$$ bash "$2/rollback-web.sh" "$3" 7>&-' _ "$F/.switch.lock" "$K" "$B"
check "#3081: bash -c parent cannot spoof cutover.sh (cutover_parent_mismatch)" \
  '[ $rc != 0 ] && grep -q "rollback_error=cutover_parent_mismatch" <<<"$out"'

cutover c3081_inherit
cat >"$S/cutover.sh" <<'CUT'
#!/bin/bash
set -euo pipefail
K=$1; B=$2; LOCK=$3
exec 7>>"$LOCK"; flock -n 7
# Intentionally inherit fd 7 (bypassing kit_bound's 7>&- close): must be refused!
KIT_CUTOVER_PID=$$ bash "$K/rollback-web.sh" "$B"
CUT
run bash "$S/cutover.sh" "$K" "$B" "$F/.switch.lock"
check "#3081/#3085: rollback-web.sh refuses if cutover leaked lock fd 7 (cutover_lock_inherited)" \
  '[ $rc != 0 ] && grep -q "rollback_error=cutover_lock_inherited" <<<"$out"'

cutover c3081_nolock
cat >"$S/cutover.sh" <<'CUT'
#!/bin/bash
set -euo pipefail
K=$1; B=$2; LOCK=$3
. "$K/lib.sh"
# Open fd 7 on lock file WITHOUT flock: must be refused!
exec 7>>"$LOCK"
kit_bound 60 env KIT_CUTOVER_PID=$$ bash "$K/rollback-web.sh" "$B"
CUT
run bash "$S/cutover.sh" "$K" "$B" "$F/.switch.lock"
check "#3081: cutover.sh with unlocked fd 7 is refused (cutover_lock_not_held)" \
  '[ $rc != 0 ] && grep -q "rollback_error=cutover_lock_not_held" <<<"$out"'

cutover c3081_second
cat >"$S/other_cutover.sh" <<'CUT'
#!/bin/bash
/bin/sleep 20
CUT
mkdir -p "$S/sub"; cp "$S/other_cutover.sh" "$S/sub/cutover.sh"
cat >"$S/cutover.sh" <<'CUT'
#!/bin/bash
set -euo pipefail
K=$1; B=$2; LOCK=$3
. "$K/lib.sh"
exec 7>>"$LOCK"; flock -n 7
kit_bound 60 env KIT_CUTOVER_PID=$$ bash "$K/rollback-web.sh" "$B"
CUT
bash "$S/sub/cutover.sh" & second_cut_pid=$!
run bash "$S/cutover.sh" "$K" "$B" "$F/.switch.lock"
kill "$second_cut_pid" 2>/dev/null; wait "$second_cut_pid" 2>/dev/null || true
check "#3081: a second concurrent cutover.sh still triggers release_step_running even with valid KIT_CUTOVER_PID" \
  '[ $rc != 0 ] && grep -q "rollback_error=release_step_running" <<<"$out"'

# Standalone rollback-web.sh (no KIT_CUTOVER_PID) while cutover.sh runs is still refused.
cutover c3081_standalone
printf '#!/bin/bash\n/bin/sleep 20\n' >"$S/cutover.sh"
bash "$S/cutover.sh" & solo_cut_pid=$!
rbw "$B"
kill "$solo_cut_pid" 2>/dev/null; wait "$solo_cut_pid" 2>/dev/null || true
check "#3081: standalone rollback-web.sh without KIT_CUTOVER_PID still refuses while cutover.sh runs" \
  '[ $rc != 0 ] && grep -q "rollback_error=release_step_running" <<<"$out"'

# ---- #3095: fail web rollback verification when egress identity is unavailable ----
cutover e3095_pre
rm -rf "$FAKE/c/cowork-egress-rs-1"
envh=$(h "$A/config/.env" "$C/docker-compose.override.yml"); : >"$FAKE/events"
rbw "$B"
check "#3095: missing/uninspectable egress fails closed BEFORE commit (no empty-equals-empty pass)" \
  '[ $rc != 0 ] && grep -q "rollback_error=egress_inspect_failed_before_commit" <<<"$out" && grep -q "egress_observation_failed" <<<"$out" && ! grep -q "^rollback=verified" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$envh" ] && ! grep -q "^up " "$FAKE/events" && [ ! -e "$F/rollback-web-${V:0:7}.committed" ]'

cutover e3095_zero
echo "0001-01-01T00:00:00Z" >"$FAKE/c/cowork-egress-rs-1/Started"
rbw "$B"
check "#3095: egress container with zero StartedAt fails closed before commit" \
  '[ $rc != 0 ] && grep -q "rollback_error=egress_inspect_failed_before_commit" <<<"$out" && ! grep -q "^rollback=verified" <<<"$out"'

cutover e3095_post
printf 'rm -rf "$FAKE/c/cowork-egress-rs-1"\n' >"$FAKE/on_up"
rbw "$B"
check "#3095: egress inspection failing after up fails closed (never verifies without post-up observation)" \
  '[ $rc != 0 ] && grep -q "rollback_error=egress_inspect_failed_after_up" <<<"$out" && grep -q "rollback_error=after_commit" <<<"$out" && ! grep -q "^rollback=verified" <<<"$out" && [ -f "$F/rollback-web-${V:0:7}.committed" ]'

cutover e3095_resume
touch "$FAKE/up_fail"
rbw "$B"
check "#3095 resume setup: initial rollback commits and stops at up_fail" \
  '[ $rc != 0 ] && grep -q "rollback_error=after_commit" <<<"$out" && [ -f "$F/rollback-web-${V:0:7}.committed" ]'
# Double-failure on resume: empty saved baseline AND egress inspect fails on resume
: >"$F/rollback-web-${V:0:7}.committed.egress"
rm -rf "$FAKE/c/cowork-egress-rs-1"
rbw "$B"
check "#3095: double-failure on resume path fails closed (egress_inspect_failed_on_resume, never verified)" \
  '[ $rc != 0 ] && grep -q "rollback_error=egress_inspect_failed_on_resume" <<<"$out" && ! grep -q "^rollback=verified" <<<"$out" && [ -f "$F/rollback-web-${V:0:7}.committed" ]'
# Restore egress container: resume now observes real egress identity and completes
mkdir -p "$FAKE/c/cowork-egress-rs-1"; echo cowork >"$FAKE/c/cowork-egress-rs-1/Project"; echo "sha256:egress" >"$FAKE/c/cowork-egress-rs-1/Image"; printf 'e%.0s' {1..64} >"$FAKE/c/cowork-egress-rs-1/Id"; echo "2026-01-01T00:00:00Z" >"$FAKE/c/cowork-egress-rs-1/Started"
rbw "$B"
check "#3095: once egress identity is observable again, resume completes and verifies" \
  '[ $rc = 0 ] && grep -q "resuming the rollback committed earlier" <<<"$out" && grep -q "^rollback=verified" <<<"$out" && [ ! -e "$F/rollback-web-${V:0:7}.committed" ]'

# ---- #3094: stop and join an interrupted cutover command before rollback ----
cutover i3094
# Replace candidate up.sh path with a slow script that spawns a child worker and logs end vs rollback start.
CAND_UP=$S/cand-up.sh
cat >"$CAND_UP" <<'CUP'
#!/bin/bash
set -u
LOG=$1; TAG=$2
( trap 'echo "worker_term $(date +%s%N)" >>"$LOG"; exit 0' TERM
  echo "worker_started $$" >>"$LOG"
  exec -a "$TAG" /bin/sleep 60 ) &
wp=$!
echo "cand_started $$ worker=$wp" >>"$LOG"
wait "$wp" || true
echo "cand_exited $(date +%s%N)" >>"$LOG"
CUP
chmod +x "$CAND_UP"

cat >"$S/cutover.sh" <<'CUT'
#!/bin/bash
set -Eeuo pipefail; umask 077; trap '' HUP PIPE
K=$1; B=$2; LOCK=$3; CAND_UP=$4; EVLOG=$5; READY=$6; STOP=$7
. "$K/lib.sh"
trap 'rm -f "${KIT_BOUND_LEFT:-}"' EXIT
exec 5>&1
exec 7>>"$LOCK"; flock -n 7 || { echo cutover_lock_failed; exit 1; }
touch "$READY"
rollback() {
  local why=$1 rr=125
  [ "$BASHPID" = "$$" ] || exit 1
  trap - ERR; trap '' TERM INT; exec >&5 2>&5; set +e
  kit_bound_stop || echo "interrupted_call_left=yes"
  local alive_at_rb; alive_at_rb=$(pgrep -fc "$QA_TAG" || true)
  echo "before_rollback alive=$alive_at_rb $(date +%s%N)" >>"$EVLOG"
  local qs; qs=$(kit_epoch)
  echo "ROLLBACK reason=$why"
  kit_bound 60 env KIT_CUTOVER_PID=$$ KIT_QUIET_SINCE="$qs" bash "$K/rollback-web.sh" "$B"; rr=$?
  [ "$rr" = 0 ] && echo "automatic_rollback=complete" || echo "automatic_rollback=FAILED rc=$rr manual_recovery_required=1"
  touch "$STOP"; /bin/sleep 0.05
  exec 7>&-; exec 7>>"$LOCK"; flock -n 7 && echo "lock=released" || echo "lock=STILL_HELD"
  exit 1
}
trap 'rollback signal_TERM' TERM
trap 'rollback signal_INT' INT
kit_bound 60 bash "$CAND_UP" "$EVLOG" "$QA_TAG"
CUT
chmod +x "$S/cutover.sh"

TAG="noevia_qa_3094_$$"
( set +e
  for _ in $(seq 1 100); do [ -f "$S/locked.ready" ] && break; /bin/sleep 0.02; done
  free=0; n=0
  until [ -f "$S/lockprobe.stop" ]; do
    flock -n "$F/.switch.lock" true && free=$((free + 1))
    n=$((n + 1))
    /bin/sleep 0.02
  done
  echo "probes=$n free=$free" >"$S/lockprobe.txt"
) & lp3094=$!
( set +e
  for _ in $(seq 1 100); do grep -q "^cand_started " "$S/ev.log" 2>/dev/null && break; /bin/sleep 0.05; done
  cpid=$(pgrep -f "^bash $S/cutover.sh " | head -1)
  [ -n "$cpid" ] && kill -TERM "$cpid"
) & sig_pid=$!
run env --default-signal=INT,TERM QA_TAG="$TAG" bash "$S/cutover.sh" "$K" "$B" "$F/.switch.lock" "$CAND_UP" "$S/ev.log" "$S/locked.ready" "$S/lockprobe.stop"
touch "$S/lockprobe.stop"; wait "$lp3094" 2>/dev/null || true; wait "$sig_pid" 2>/dev/null || true
left_3094=$(pgrep -fc "$TAG" || true)
check "#3094: TERM during active candidate recreate stops & joins command+watcher BEFORE rollback, keeps lock until recovery ends" \
  '[ $rc = 1 ] && grep -qE "^interrupt_cleanup jobs=1 below=[0-9]+ left=0 .* watchers=1 " <<<"$out" && grep -q "^ROLLBACK reason=signal_TERM" <<<"$out" && grep -q "^before_rollback alive=0 " "$S/ev.log" && grep -q "^forward_quiescent=yes " <<<"$out" && grep -q "^rollback=verified" <<<"$out" && grep -q "^automatic_rollback=complete" <<<"$out" && grep -q "^lock=released" <<<"$out" && grep -qE "^probes=[1-9][0-9]* free=0$" "$S/lockprobe.txt" && [ "$left_3094" = 0 ] && [ "$(cat "$FAKE/c/cowork-web-1/Image")" = "$OID" ] && flock -n "$F/.switch.lock" true'

# #3094 standalone: TERM to rollback-web.sh during active up.sh stops & joins up.sh before exiting 143.
cutover i3094_sa
TAG_SA="noevia_qa_3094sa_$$"
cat >"$A/tools/preflight/up.sh" <<UPSH
#!/bin/bash
echo "sa_up_started \$\$" >"$S/sa_up.started"
exec -a "$TAG_SA" /bin/sleep 60
UPSH
chmod +x "$A/tools/preflight/up.sh"
( set +e
  for _ in $(seq 1 100); do [ -f "$S/sa_up.started" ] && break; /bin/sleep 0.05; done
  rpid=$(pgrep -f "^bash $K/rollback-web.sh $B$" | head -1)
  [ -n "$rpid" ] && kill -TERM "$rpid"
) & sig_sa=$!
run env --default-signal=INT,TERM bash "$K/rollback-web.sh" "$B"
wait "$sig_sa" 2>/dev/null || true
left_sa=$(pgrep -fc "$TAG_SA" || true)
check "#3094: TERM to standalone rollback-web.sh stops & joins active up.sh, prints rollback_state, exits 143 with no leftovers" \
  '[ $rc = 143 ] && grep -qE "^interrupt_cleanup jobs=[1-9][0-9]* .* left=0 " <<<"$out" && grep -q "^rollback_error=after_commit" <<<"$out" && grep -q "^rollback_state env_COWORK_VERSION=$OV " <<<"$out" && [ "$left_sa" = 0 ]'

# #3094 quiescence: non-quiescent web container (Status=restarting) refuses before writing .env.
cutover i3094_notquiet
echo restarting >"$FAKE/c/cowork-web-1/Status"
envh=$(h "$A/config/.env" "$C/docker-compose.override.yml")
rbw "$B"
check "#3094: non-quiescent web service (restarting) fails closed (forward_not_quiescent) before writing .env" \
  '[ $rc != 0 ] && grep -q "forward_quiescent=NO reason=transitional" <<<"$out" && grep -q "rollback_error=forward_not_quiescent" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$envh" ]'

# ---- #3085: bound post-commit diagnostics and web release rollback ----
# 1) Bounded best-effort post-commit diagnostics (kit_cutover_diagnostics) under hung docker inspect/logs.
cutover b3085_diag
DBIN=$S/dbin; mkdir -p "$DBIN"
TAG_DIAG="noevia_qa_3085diag_$$"
cat >"$DBIN/docker" <<SHIM
#!/bin/bash
if [ "\${1:-}" = logs ] || [ "\${1:-}" = inspect ]; then
  exec -a "$TAG_DIAG" /bin/sleep 120
fi
exec "$here/fake/docker" "\$@"
SHIM
chmod +x "$DBIN/docker"
printf 'bound_timeout=300s call=bash up.sh\n' >"$B/up-web.out"
run env PATH="$DBIN:$PATH" KIT_ROLLBACK_BOUND_CAP=2 bash -c '
  set -euo pipefail; . "$1/lib.sh"
  trap '\''rm -f "${KIT_BOUND_LEFT:-}"'\'' EXIT
  kit_cutover_diagnostics "$2" cowork-web-1 cowork "$3" 30
' _ "$K" "$B" "$A/egress-control"
left_diag=$(pgrep -fc "$TAG_DIAG" || true)
check "#3085: kit_cutover_diagnostics bounds hung docker inspect/logs, stays best-effort (rc 0), reports call_report and leaves no processes" \
  '[ $rc = 0 ] && grep -q "diag_identity_failed rc=124" <<<"$out" && grep -q "diag_web_logs_failed rc=124" <<<"$out" && grep -q "call_report bound_timeout=300s call=bash up.sh" <<<"$out" && [ -s "$B/keydir-failed.stat" ] && ! grep -qF "key-bytes" "$B/keydir-failed.stat" && [ "$left_diag" = 0 ]'

# 2) Bounded rollback ready probe + bounded after_commit rollback_state when docker exec AND post-failure inspect hang.
cutover b3085_rb
RBIN=$S/rbin; mkdir -p "$RBIN"
TAG_RB="noevia_qa_3085rb_$$"
cat >"$RBIN/docker" <<SHIM
#!/bin/bash
if [ "\${1:-}" = exec ]; then
  exec -a "$TAG_RB" /bin/sleep 120
fi
if [ "\${1:-}" = inspect ] && [ -f "$S/hang_inspect" ]; then
  exec -a "$TAG_RB" /bin/sleep 120
fi
exec "$here/fake/docker" "\$@"
SHIM
chmod +x "$RBIN/docker"
run env PATH="$RBIN:$PATH" KIT_ROLLBACK_BOUND_CAP=2 bash "$K/rollback-web.sh" "$B"
left_rb=$(pgrep -fc "$TAG_RB" || true)
check "#3085: hung docker exec ready probe in rollback-web.sh times out within bound, prints rollback_state and leaves no processes" \
  '[ $rc != 0 ] && grep -q "bound_timeout=2s call=docker exec" <<<"$out" && grep -q "rollback_error=ready_version" <<<"$out" && grep -q "rollback_error=after_commit" <<<"$out" && grep -q "rollback_state env_COWORK_VERSION=$OV " <<<"$out" && [ "$left_rb" = 0 ]'

# 3) Even if docker inspect ALSO hangs during after_commit's rollback_state, rollback-web.sh finishes bounded with web_image=unknown.
cutover b3085_statehang
cat >"$RBIN/docker" <<SHIM
#!/bin/bash
if [ "\${1:-}" = exec ]; then
  touch "$S/hang_inspect"
  exec -a "$TAG_RB" /bin/sleep 120
fi
if [ "\${1:-}" = inspect ] && [ -f "$S/hang_inspect" ]; then
  rm -f "$S/hang_inspect"
  exec -a "$TAG_RB" /bin/sleep 120
fi
exec "$here/fake/docker" "\$@"
SHIM
chmod +x "$RBIN/docker"
run env PATH="$RBIN:$PATH" KIT_ROLLBACK_BOUND_CAP=2 bash "$K/rollback-web.sh" "$B"
left_sh=$(pgrep -fc "$TAG_RB" || true)
check "#3085: hung docker inspect inside after_commit rollback_state is bounded and prints web_image=unknown" \
  '[ $rc != 0 ] && grep -q "rollback_error=after_commit" <<<"$out" && grep -qE "rollback_state env_COWORK_VERSION=$OV .* web_image=unknown " <<<"$out" && [ "$left_sh" = 0 ]'

# 4) Bounded automatic rollback overall deadline (kit_bound RBMAX): hung rollback is killed, reports TIMED_OUT + manual_recovery_required, lock released.
cutover b3085_rbmax
TAG_RBM="noevia_qa_3085rbm_$$"
cat >"$A/tools/preflight/up.sh" <<UPSH
#!/bin/bash
exec -a "$TAG_RBM" /bin/sleep 120
UPSH
chmod +x "$A/tools/preflight/up.sh"
cat >"$S/cutover.sh" <<'CUT'
#!/bin/bash
set -euo pipefail
K=$1; B=$2; LOCK=$3
. "$K/lib.sh"
trap 'rm -f "${KIT_BOUND_LEFT:-}"' EXIT
exec 7>>"$LOCK"; flock -n 7
qs=$(kit_epoch)
rr=0
kit_bound 4 env KIT_CUTOVER_PID=$$ KIT_QUIET_SINCE="$qs" bash "$K/rollback-web.sh" "$B" || rr=$?
case "$rr" in
  0) echo "automatic_rollback=complete" ;;
  124) echo "automatic_rollback=TIMED_OUT after=4s manual_recovery_required=1" ;;
  *) echo "automatic_rollback=FAILED rc=$rr manual_recovery_required=1" ;;
esac
exec 7>&-; exec 7>>"$LOCK"; flock -n 7 && echo "lock=released" || echo "lock=STILL_HELD"
exit 1
CUT
chmod +x "$S/cutover.sh"
run bash "$S/cutover.sh" "$K" "$B" "$F/.switch.lock"
left_rbm=$(pgrep -fc "$TAG_RBM" || true)
check "#3085: stalled automatic rollback hits outer kit_bound deadline, reports TIMED_OUT + manual_recovery_required, releases lock, leaves no processes" \
  '[ $rc = 1 ] && grep -q "bound_timeout=4s call=env KIT_CUTOVER_PID=" <<<"$out" && grep -q "automatic_rollback=TIMED_OUT after=4s manual_recovery_required=1" <<<"$out" && grep -q "^lock=released" <<<"$out" && [ "$left_rbm" = 0 ] && flock -n "$F/.switch.lock" true'

# 5) KIT_ROLLBACK_BOUND_CAP can only tighten, never raise or disable a deadline.
run bash -c '
  _rb_bound() { local d=$1 c=${KIT_ROLLBACK_BOUND_CAP:-}; shift; [[ "$c" =~ ^[1-9][0-9]*$ ]] && [ "$c" -lt "$d" ] && d=$c; echo "$d"; }
  for cap in "" 9999 0 -1 abc 15 2; do
    KIT_ROLLBACK_BOUND_CAP="$cap" _rb_bound 15
  done | tr "\n" " "
'
check "#3085: KIT_ROLLBACK_BOUND_CAP only tightens deadlines (never raises, zeroes, or disables)" \
  '[ $rc = 0 ] && [ "$out" = "15 15 15 15 15 15 2 " ]'

# noevia#3504: the automatic memory budget's row and its dependency on the native budget reader.
check "#3504: NOEVIA_RUST_BUDGET_AUTO has its ^(shadow|1)$ front row once and is not held" '[ "$(grep -cxF "NOEVIA_RUST_BUDGET_AUTO ^(shadow|1)\$ front" "$kit/web-switches.txt")" = 1 ] && ! grep -qx NOEVIA_RUST_BUDGET_AUTO "$kit/held-switches.txt"'
setup ba1; before=$(h "$A/config/.env" "$C/docker-compose.override.yml"); run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_BUDGET_AUTO shadow -
check "#3504: switch.sh refuses BUDGET_AUTO without NOEVIA_RUST_INFERENCE_BUDGET=1, nothing changed" '[ $rc != 0 ] && grep -qF "env_dependency_missing:NOEVIA_RUST_BUDGET_AUTO>NOEVIA_RUST_INFERENCE_BUDGET" <<<"$out" && [ "$before" = "$(h "$A/config/.env" "$C/docker-compose.override.yml")" ]'
printf 'NOEVIA_RUST_INFERENCE_BUDGET=1\n' >>"$A/config/.env"; run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_BUDGET_AUTO shadow -
check "#3504: with the native budget on, switch.sh plans BUDGET_AUTO=shadow (DRY)" '[ $rc = 0 ] && grep -q "^DRY: compose resolves web NOEVIA_RUST_BUDGET_AUTO=\[shadow\]" <<<"$out"'
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_BUDGET_AUTO on -
check "#3504: a value outside shadow|1 is refused" '[ $rc != 0 ] && ! grep -q "^DRY: compose resolves web NOEVIA_RUST_BUDGET_AUTO" <<<"$out"'

# noevia#4205: NOEVIA_WEB_SUPERVISOR_RUST is declared as a supervisor switch (^1$) and held until owner GO.
check "#4205: NOEVIA_WEB_SUPERVISOR_RUST has its ^1$ supervisor row once and is held in held-switches.txt" \
  '[ "$(grep -cxF "NOEVIA_WEB_SUPERVISOR_RUST ^1\$ supervisor" "$kit/web-switches.txt")" = 1 ] && grep -qx NOEVIA_WEB_SUPERVISOR_RUST "$kit/held-switches.txt"'

# noevia#4317 H2: switch.sh enforces check-web-nonroot.sh by default (10001), fails closed on root, and logs loud WARN on CHECK_WEB_NONROOT=0.
setup nr_pass
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 61; run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#4317 H2: switch.sh passes by default (10001:10001) even when NOEVIA_WEB_UID is omitted from kit.conf" \
  '[ $rc = 0 ] && grep -q "^switch=verified " <<<"$out"'

setup nr_fail_root
printf '0:0\n' >"$FAKE/c/cowork-web-1/User"
before=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 61; run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#4317 H2: switch.sh fails closed and restores when web runs as root (0:0)" \
  '[ $rc != 0 ] && grep -q "reason=web_running_as_root" <<<"$out" && [ "$before" = "$(h "$A/config/.env" "$C/docker-compose.override.yml")" ]'

setup nr_fail_ps
printf '1 0 0 0 0 docker-init\n10 0 0 0 0 node\n' >"$FAKE/c/cowork-web-1/ps"
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 61; run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#4317 H2: switch.sh fails closed when ps shows root node process" \
  '[ $rc != 0 ] && grep -q "reason=web_running_as_root" <<<"$out"'

setup nr_optout
printf '0:0\n' >"$FAKE/c/cowork-web-1/User"
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 61; run env CONFIRM_DRY="$dg" CHECK_WEB_NONROOT=0 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#4317 H2: explicit CHECK_WEB_NONROOT=0 opt-out logs loud WARN and exits 3 (verified_with_warnings)" \
  '[ $rc = 3 ] && grep -q "WARN web_nonroot_check_skipped" <<<"$out" && grep -q "^switch=verified_with_warnings " <<<"$out"'

# noevia#4317 Phase 2 (H4): switch.sh WEB_HARDENING_MODE=reduced-root (explicit opt-in, fail-closed, no silent fallback)
setup nr_rr_pass
printf 'WEB_HARDENING_MODE=reduced-root\n' >>"$K/kit.conf"
printf '0:0\n' >"$FAKE/c/cowork-web-1/User"
printf 'ALL \n' >"$FAKE/c/cowork-web-1/CapDrop"
printf 'CHOWN DAC_OVERRIDE FOWNER \n' >"$FAKE/c/cowork-web-1/CapAdd"
printf 'no-new-privileges:true \n' >"$FAKE/c/cowork-web-1/SecurityOpt"
printf 'bash /app/web-supervisor.sh --require-hardened --root b \n' >"$FAKE/c/cowork-web-1/Cmd"
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 61; run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#4317 Phase 2: switch.sh passes with explicit WEB_HARDENING_MODE=reduced-root and CapEff=0x0b" \
  '[ $rc = 0 ] && grep -q "^switch=verified " <<<"$out"'

setup nr_rr_fail_extra_cap
printf 'WEB_HARDENING_MODE=reduced-root\n' >>"$K/kit.conf"
printf '0:0\n' >"$FAKE/c/cowork-web-1/User"
printf 'ALL \n' >"$FAKE/c/cowork-web-1/CapDrop"
printf 'CHOWN DAC_OVERRIDE FOWNER SETUID \n' >"$FAKE/c/cowork-web-1/CapAdd"
printf 'no-new-privileges:true \n' >"$FAKE/c/cowork-web-1/SecurityOpt"
printf 'bash /app/web-supervisor.sh --require-hardened --root b \n' >"$FAKE/c/cowork-web-1/Cmd"
before=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 61; run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#4317 Phase 2: switch.sh reduced-root fails closed and restores on extra cap (SETUID)" \
  '[ $rc != 0 ] && grep -q "reason=web_running_as_root" <<<"$out" && [ "$before" = "$(h "$A/config/.env" "$C/docker-compose.override.yml")" ]'

setup nr_rr_no_silent_fallback
printf '0:0\n' >"$FAKE/c/cowork-web-1/User"
printf 'ALL \n' >"$FAKE/c/cowork-web-1/CapDrop"
printf 'CHOWN DAC_OVERRIDE FOWNER \n' >"$FAKE/c/cowork-web-1/CapAdd"
printf 'no-new-privileges:true \n' >"$FAKE/c/cowork-web-1/SecurityOpt"
printf 'bash /app/web-supervisor.sh --require-hardened --root b \n' >"$FAKE/c/cowork-web-1/Cmd"
run env DRY=1 bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
dg=$(sed -n 's/.*CONFIRM_DRY=\([0-9a-f]\{12\}\).*/\1/p' <<<"$out")
tick 61; run env CONFIRM_DRY="$dg" bash "$K/switch.sh" NOEVIA_RUST_RETRIEVAL shadow -
check "#4317 Phase 2: switch.sh refuses silent fallback to reduced-root without WEB_HARDENING_MODE=reduced-root" \
  '[ $rc != 0 ] && grep -q "reason=web_running_as_root" <<<"$out"'


# ==============================================================================
# #3415: PB24 rollback-web.sh patches 16-18 (leftover <12hex>_web cleanup,
# allow-list reconcile/verify on every exit + already_rolled_back fast path,
# cutover-added release-key override removal, .switch.lock wait, $W/ovr stale)
# ==============================================================================

# Helper: configure a fake FW_HOOK and FW_LIST_FILE on the current fixture $K/$S.
setup_fw_3415() {
  FW_LIST_3415=$S/fw.list
  FW_HOOK_3415=$S/fw-hook.sh
  printf "%s\n%s\n" "-N NOEVIA_MS02_WEB" "-A NOEVIA_MS02_WEB -s 10.0.0.2/32 -j ACCEPT" >"$FW_LIST_3415"  # host-hygiene: allow private-ipv4 -- fake docker default fixture IP
  cat >"$FW_HOOK_3415" <<FWSH
#!/bin/bash
if [ "\${1:-}" = allow-web ]; then
  printf "%s\n%s\n" "-N NOEVIA_MS02_WEB" "-A NOEVIA_MS02_WEB -s 10.0.0.2/32 -j ACCEPT" >"$FW_LIST_3415"  # host-hygiene: allow private-ipv4 -- fake docker default fixture IP
  exit 0
fi
exit 1
FWSH
  chmod +x "$FW_HOOK_3415"
  printf "FW_HOOK=%s\nFW_LIST_FILE=%s\n" "$FW_HOOK_3415" "$FW_LIST_3415" >>"$K/kit.conf"
}

# Helper: create an unstarted recreate leftover <12hex>_cowork-web-1.
mk_leftover_3415() {
  LO=0123456789ab_cowork-web-1
  mkdir -p "$FAKE/c/$LO"
  echo cowork >"$FAKE/c/$LO/Project"
  echo web >"$FAKE/c/$LO/Service"
  echo "${1:-created}" >"$FAKE/c/$LO/Status"
  echo "${2:-0001-01-01T00:00:00Z}" >"$FAKE/c/$LO/Started"
  echo "id-leftover" >"$FAKE/c/$LO/Id"
  echo "$OID" >"$FAKE/c/$LO/Image"
}

# (1a) Leftover unstarted <12hex>_web: DRY reports would remove; real run removes it and verifies.
cutover p3415_lo_basic; setup_fw_3415; mk_leftover_3415
run env DRY=1 bash "$K/rollback-web.sh" "$B"
check "#3415 patch18: DRY reports unstarted <12hex>_web leftover without removing it" \
  '[ $rc = 0 ] && grep -q "DRY: would remove the unstarted recreate leftover 0123456789ab_cowork-web-1" <<<"$out" && [ -d "$FAKE/c/$LO" ]'
rbw "$B"
check "#3415 patch18: unstarted <12hex>_web leftover is removed before rollback verifies" \
  '[ $rc = 0 ] && grep -q "removed_unstarted_recreate_leftover=0123456789ab_cowork-web-1 try=1" <<<"$out" && grep -q "^rollback=verified " <<<"$out" && [ ! -d "$FAKE/c/$LO" ]'

# (1b) Leftover disappears with "No such object" (s9) during Id inspect: treated as gone, set -e safe.
cutover p3415_lo_s9; setup_fw_3415; mk_leftover_3415
LBIN=$S/lbin_s9; mkdir -p "$LBIN"
cat >"$LBIN/docker" <<SHIM
#!/bin/bash
if [ "\${1:-}" = inspect ] && [[ "\$*" == *"{{.Id}}"* ]] && [[ "\${@: -1}" =~ ^[0-9a-f]{12}_ ]]; then
  rm -rf "$FAKE/c/\${@: -1}"
  echo "Error: No such object: \${@: -1}" >&2
  exit 1
fi
exec "$here/fake/docker" "\$@"
SHIM
chmod +x "$LBIN/docker"
run env PATH="$LBIN:$PATH" bash "$K/rollback-web.sh" "$B"
check "#3415 patch18 (s9): leftover gone with No such object is treated as gone and rollback verifies" \
  '[ $rc = 0 ] && grep -q "leftover_already_gone=0123456789ab_cowork-web-1" <<<"$out" && grep -q "^rollback=verified " <<<"$out" && [ ! -d "$FAKE/c/$LO" ]'

# (1c) Leftover disappears with "No such container" during StartedAt inspect: treated as gone, set -e safe.
cutover p3415_lo_s9b; setup_fw_3415; mk_leftover_3415
LBIN=$S/lbin_s9b; mkdir -p "$LBIN"
cat >"$LBIN/docker" <<SHIM
#!/bin/bash
if [ "\${1:-}" = inspect ] && [[ "\$*" == *"{{.State.StartedAt}}"* ]] && [[ "\${@: -1}" =~ ^[0-9a-f]{12}_ ]]; then
  rm -rf "$FAKE/c/\${@: -1}"
  echo "Error: No such container: \${@: -1}" >&2
  exit 1
fi
exec "$here/fake/docker" "\$@"
SHIM
chmod +x "$LBIN/docker"
run env PATH="$LBIN:$PATH" bash "$K/rollback-web.sh" "$B"
check "#3415 patch18: leftover gone with No such container on StartedAt inspect is treated as gone" \
  '[ $rc = 0 ] && grep -q "leftover_already_gone=0123456789ab_cowork-web-1" <<<"$out" && grep -q "^rollback=verified " <<<"$out"'

# (1d) Two transient docker inspect errors on {{.Id}} retried, removed on try=3 (s10).
cutover p3415_lo_s10; setup_fw_3415; mk_leftover_3415
LBIN=$S/lbin_s10; mkdir -p "$LBIN"
cat >"$LBIN/docker" <<SHIM
#!/bin/bash
if [ "\${1:-}" = inspect ] && [[ "\$*" == *"{{.Id}}"* ]] && [[ "\${@: -1}" =~ ^[0-9a-f]{12}_ ]]; then
  n=\$(cat "$S/tr.n" 2>/dev/null || echo 0)
  if [ "\$n" -lt 2 ]; then
    echo \$((n+1)) >"$S/tr.n"
    echo "Cannot connect to the Docker daemon" >&2
    exit 1
  fi
fi
exec "$here/fake/docker" "\$@"
SHIM
chmod +x "$LBIN/docker"
run env PATH="$LBIN:$PATH" bash "$K/rollback-web.sh" "$B"
check "#3415 patch18 (s10): two transient docker inspect errors retried, leftover removed on try=3" \
  '[ $rc = 0 ] && grep -q "removed_unstarted_recreate_leftover=0123456789ab_cowork-web-1 try=3" <<<"$out" && grep -q "^rollback=verified " <<<"$out" && [ ! -d "$FAKE/c/$LO" ]'

# (1e) Transient StartedAt inspect error retried cleanly and leftover removed.
cutover p3415_lo_sa_tr; setup_fw_3415; mk_leftover_3415
LBIN=$S/lbin_satr; mkdir -p "$LBIN"
cat >"$LBIN/docker" <<SHIM
#!/bin/bash
if [ "\${1:-}" = inspect ] && [[ "\$*" == *"{{.State.StartedAt}}"* ]] && [[ "\${@: -1}" =~ ^[0-9a-f]{12}_ ]]; then
  n=\$(cat "$S/satr.n" 2>/dev/null || echo 0)
  if [ "\$n" -lt 1 ]; then
    echo \$((n+1)) >"$S/satr.n"
    echo "temporary daemon timeout" >&2
    exit 1
  fi
fi
exec "$here/fake/docker" "\$@"
SHIM
chmod +x "$LBIN/docker"
run env PATH="$LBIN:$PATH" bash "$K/rollback-web.sh" "$B"
check "#3415 patch18: transient StartedAt inspect error is retried and leftover removed" \
  '[ $rc = 0 ] && grep -q "removed_unstarted_recreate_leftover=0123456789ab_cowork-web-1" <<<"$out" && grep -q "^rollback=verified " <<<"$out" && [ ! -d "$FAKE/c/$LO" ]'

# (1f) Persistent docker rm failure exhausts 6 tries and fails closed with leftover_remove_failed.
cutover p3415_lo_rmfail; setup_fw_3415; mk_leftover_3415
LBIN=$S/lbin_rmfail; mkdir -p "$LBIN"
cat >"$LBIN/docker" <<SHIM
#!/bin/bash
if [ "\${1:-}" = rm ] && [[ "\${@: -1}" =~ ^[0-9a-f]{12}_ ]]; then
  echo "\$(( \$(cat "$S/rm.n" 2>/dev/null || echo 0) + 1 ))" >"$S/rm.n"
  echo "rm busy" >&2
  exit 1
fi
exec "$here/fake/docker" "\$@"
SHIM
chmod +x "$LBIN/docker"
run env PATH="$LBIN:$PATH" bash "$K/rollback-web.sh" "$B"
check "#3415 patch18: persistent docker rm failure retries 6 times and fails closed" \
  '[ $rc != 0 ] && [ "$(cat "$S/rm.n")" = 6 ] && grep -q "rollback_error=leftover_remove_failed:0123456789ab_cowork-web-1" <<<"$out"'

# (1g) Unexpected extra container (wrong name / running / non-zero StartedAt) is refused.
cutover p3415_lo_bad1; setup_fw_3415; mk_leftover_3415 running
rbw "$B"
check "#3415 patch18: extra web container in running state is refused" \
  '[ $rc != 0 ] && grep -q "rollback_error=web_service_unexpected_container:0123456789ab_cowork-web-1:running" <<<"$out"'

cutover p3415_lo_bad2; setup_fw_3415; mk_leftover_3415 created 2026-01-01T00:00:01Z
rbw "$B"
check "#3415 patch18: extra <12hex>_web container with non-zero StartedAt is refused" \
  '[ $rc != 0 ] && grep -q "rollback_error=web_service_unexpected_container:0123456789ab_cowork-web-1:created" <<<"$out"'

# (1h) Extra container appearing after up.sh fails with web_service_not_only_the_named_web.
cutover p3415_lo_postup; setup_fw_3415
cat >"$FAKE/on_up" <<ONUP
mkdir -p "$FAKE/c/extra-web-2"
echo cowork >"$FAKE/c/extra-web-2/Project"
echo web >"$FAKE/c/extra-web-2/Service"
echo running >"$FAKE/c/extra-web-2/Status"
ONUP
rbw "$B"
check "#3415 patch18: extra web container present after up.sh fails closed" \
  '[ $rc != 0 ] && grep -q "rollback_error=web_service_not_only_the_named_web" <<<"$out"'

# (2a) Allow-list reconcile on standalone rollback success; missing hook keeps marker and exits non-zero.
cutover p3415_fw_ok; setup_fw_3415
printf "%s\n" "-N NOEVIA_MS02_WEB" >"$FW_LIST_3415"
rbw "$B"
check "#3415 patch17: empty allow-list is reconciled before rollback=verified and marker removed" \
  '[ $rc = 0 ] && grep -q "allow_list=reconciled rules=1" <<<"$out" && grep -q "^rollback=verified " <<<"$out" && [ ! -e "$F/rollback-web-${V:0:7}.committed" ] && [ "$(grep -c "^-A " "$FW_LIST_3415")" = 1 ]'

cutover p3415_fw_miss; setup_fw_3415
printf "%s\n" "-N NOEVIA_MS02_WEB" >"$FW_LIST_3415"
mv "$FW_HOOK_3415" "$FW_HOOK_3415.off"
rbw "$B"
check "#3415 patch17: missing FW_HOOK with empty allow-list exits non-zero and keeps marker" \
  '[ $rc != 0 ] && grep -q "allow_list=NOT_RECONCILED" <<<"$out" && grep -q "rollback_error=allow_list_not_reconciled" <<<"$out" && [ -e "$F/rollback-web-${V:0:7}.committed" ] && ! grep -q "^rollback=verified " <<<"$out"'

# (2b) Wait on .switch.lock + already_rolled_back fast path + allow-list reconcile/verify (s8).
cutover p3415_s8; setup_fw_3415
rbw "$B"
check "#3415 s8 setup: initial rollback succeeds" '[ $rc = 0 ] && grep -q "^rollback=verified image=" <<<"$out"'
h_s8=$(h "$A/config/.env" "$C/docker-compose.override.yml")
( exec 9>>"$F/.switch.lock"; flock 9; /bin/sleep 2 ) & hpid=$!
/bin/sleep 0.3
t0_s8=$(/usr/bin/date +%s)
rbw "$B"
el_s8=$(( $(/usr/bin/date +%s) - t0_s8 ))
wait "$hpid" 2>/dev/null || true
check "#3415 s8: standalone rollback waits for .switch.lock, finds already_rolled_back=yes, exits 0 without rewriting" \
  '[ $rc = 0 ] && [ "$el_s8" -ge 1 ] && grep -q "^rollback=verified already_rolled_back=yes " <<<"$out" && ! grep -q "^files committed" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$h_s8" ]'

# Already-rolled-back fast path reconciles wrong allow-list and fails on missing hook.
printf "%s\n" "-N NOEVIA_MS02_WEB" >"$FW_LIST_3415"
rbw "$B"
check "#3415 s8: already_rolled_back fast path reconciles empty allow-list (exit 0)" \
  '[ $rc = 0 ] && grep -q "allow_list=reconciled rules=1" <<<"$out" && grep -q "^rollback=verified already_rolled_back=yes " <<<"$out" && [ "$(grep -c "^-A " "$FW_LIST_3415")" = 1 ]'

printf "%s\n" "-N NOEVIA_MS02_WEB" >"$FW_LIST_3415"
mv "$FW_HOOK_3415" "$FW_HOOK_3415.off"
rbw "$B"
mv "$FW_HOOK_3415.off" "$FW_HOOK_3415"
check "#3415 s8: already_rolled_back fast path with missing FW_HOOK fails with NOT_RECONCILED (exit 1)" \
  '[ $rc = 1 ] && grep -q "NOT_RECONCILED" <<<"$out" && grep -q "rollback_error=allow_list_not_reconciled" <<<"$out" && ! grep -q "^rollback=verified " <<<"$out"'

# (2c) Already-rolled-back fast path also works on #3586 sealed backup format (env_hash).
cutover_new p3415_arb_envhash; setup_fw_3415
rbw "$B"
check "#3415/#3586 setup: sealed backup initial rollback succeeds" '[ $rc = 0 ] && grep -q "^rollback=verified image=" <<<"$out"'
rbw "$B"
check "#3415/#3586: already_rolled_back fast path works with env_hash backup format" \
  '[ $rc = 0 ] && grep -qx backup_format=env_hash <<<"$out" && grep -q "^rollback=verified already_rolled_back=yes " <<<"$out"'

# (3) Release keys (RELEASE_KEYS minus COWORK_VERSION) returning to absent drop cutover-added web override lines,
# keep backup override lines, are NOT reported as stale, and keep $W/ovr stale warnings for unrelated keys.
cutover p3415_relo; setup_fw_3415
printf "RELEASE_KEYS=COWORK_VERSION,NOEVIA_RUST_MCP_CALLS,NOEVIA_RUST_DRIVE_TOOLS\n" >>"$K/kit.conf"
# Pre-cutover override already had NOEVIA_RUST_DRIVE_TOOLS, did NOT have NOEVIA_RUST_MCP_CALLS.
awk '{print} /NOEVIA_RUST_STATS:/{print "      NOEVIA_RUST_DRIVE_TOOLS: ${NOEVIA_RUST_DRIVE_TOOLS:-}"}' "$C/docker-compose.override.yml" >"$B/override.yml"
(cd "$B" && sha256sum .env key-before.sha256 override.yml >SHA256SUMS)
# Cutover added both keys to .env and both override lines to live override, plus an unrelated override-only stale key.
printf "NOEVIA_RUST_MCP_CALLS=1\nNOEVIA_RUST_DRIVE_TOOLS=1\n" >>"$A/config/.env"
cp "$B/override.yml" "$C/docker-compose.override.yml"
awk '{print} /NOEVIA_RUST_STATS:/{print "      NOEVIA_RUST_MCP_CALLS: ${NOEVIA_RUST_MCP_CALLS:-}"; print "      NOEVIA_RUST_CODE_RELAY: ${NOEVIA_RUST_CODE_RELAY:-}"}' "$C/docker-compose.override.yml" >"$C/o" && mv "$C/o" "$C/docker-compose.override.yml"
up web
# DRY checks exact key count and override removal count without changing files.
h_relo=$(h "$A/config/.env" "$C/docker-compose.override.yml")
run env DRY=1 bash "$K/rollback-web.sh" "$B"
check "#3415 relo: DRY drops only cutover-added release override line, warns on remaining stale line in W/ovr" \
  '[ $rc = 0 ] && grep -q "rollback_removes_release_override_lines=\[NOEVIA_RUST_MCP_CALLS \]" <<<"$out" && grep -q "override lines removed: 1;" <<<"$out" && grep -q "stale_override_lines=\[NOEVIA_RUST_DRIVE_TOOLS NOEVIA_RUST_CODE_RELAY \]" <<<"$out" && ! grep -q "stale_override_lines=.*NOEVIA_RUST_MCP_CALLS" <<<"$out" && [ "$(h "$A/config/.env" "$C/docker-compose.override.yml")" = "$h_relo" ]'
rbw "$B"
check "#3415 relo: rollback removes cutover-added override line and keeps backup override line" \
  '[ $rc = 0 ] && grep -q "^rollback=verified " <<<"$out" && ! grep -q "NOEVIA_RUST_MCP_CALLS" "$C/docker-compose.override.yml" && grep -q "NOEVIA_RUST_DRIVE_TOOLS:" "$C/docker-compose.override.yml" && cmp -s "$A/config/.env" "$B/.env"'

# (3b) Without $B/override.yml, rollback fails safe and does NOT strip a release key override line.
cutover p3415_relo_nobovr; setup_fw_3415
printf "RELEASE_KEYS=COWORK_VERSION,NOEVIA_RUST_MCP_CALLS\n" >>"$K/kit.conf"
later NOEVIA_RUST_MCP_CALLS 1 web
run env DRY=1 bash "$K/rollback-web.sh" "$B"
check "#3415 relo: without backup override.yml, release override line is kept and reported as stale" \
  '[ $rc = 0 ] && ! grep -q "rollback_removes_release_override_lines" <<<"$out" && grep -q "override lines removed: 0;" <<<"$out" && grep -q "stale_override_lines=\[NOEVIA_RUST_MCP_CALLS \]" <<<"$out"'

# (3c) already_rolled_back fast path does NOT skip when a cutover-added release-key override line is still present.
cutover p3415_arb_ovr; setup_fw_3415
printf "RELEASE_KEYS=COWORK_VERSION,NOEVIA_RUST_MCP_CALLS\n" >>"$K/kit.conf"
cp "$C/docker-compose.override.yml" "$B/override.yml"
(cd "$B" && sha256sum .env key-before.sha256 override.yml >SHA256SUMS)
# Simulate rolled-back .env/current/container, except the cutover-added override line was left behind.
sed -i "s/^COWORK_VERSION=.*/COWORK_VERSION=$OV/" "$A/config/.env"
awk '{print} /NOEVIA_RUST_STATS:/{print "      NOEVIA_RUST_MCP_CALLS: ${NOEVIA_RUST_MCP_CALLS:-}"}' "$C/docker-compose.override.yml" >"$C/o" && mv "$C/o" "$C/docker-compose.override.yml"
up web; ln -sfn "$A/releases/$OV" "$A/current"
rbw "$B"
check "#3415 arb: cutover-added release override line still present prevents already_rolled_back skip" \
  '[ $rc != 0 ] && grep -q "live_env_not_release_" <<<"$out" && ! grep -q "already_rolled_back=yes" <<<"$out"'

echo "release-kit web: $passes passed, $fails failed"
[ "$fails" = 0 ]
