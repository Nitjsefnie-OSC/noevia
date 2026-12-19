#!/usr/bin/env bash
# Tests deploy/release-kit/archive-step.sh against a fixture override file, a fake docker and a fake up.sh. No host, no container.
# The missing-source and empty-source fixtures are the 2026-12-11 incident shape: the archive directory is gone (or Docker
# re-created it empty) and the step must stop BEFORE the override is touched or web is recreated.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"; kit="$(dirname "$here")"
work="$(mktemp -d "${TMPDIR:-/tmp}/archive-step.XXXXXX")"; trap 'rm -rf "$work"' EXIT
fails=0; passes=0; out=
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; printf '%s\n' "$out" | sed 's/^/    | /' | tail -25; fi; }
mkdir -p "$work/bin" "$work/k"
cat >"$work/bin/docker" <<'D'
#!/bin/bash
case "$1" in
  inspect) case "$*" in *Health*) echo healthy;; *RestartCount*) echo 0;; esac;;
  exec) [ -z "${QA_EXEC_BAD:-}" ] || exit 1; echo mount_ro_ok; echo /archive;;
esac
D
chmod +x "$work/bin/docker"
cat >"$work/bin/date" <<'D'
#!/bin/bash
# QA_HM pins only the release-window clock read (date -u +%H%M); everything else is the real date.
if [ -n "${QA_HM:-}" ] && [ "$*" = "-u +%H%M" ]; then echo "$QA_HM"; else exec /bin/date "$@"; fi
D
chmod +x "$work/bin/date"
cat >"$work/up.sh" <<'U'
#!/bin/bash
echo "up $*" >>"$QA_UPLOG"
# QA_UP_FAIL=1: every call fails; QA_UP_FAIL_ONCE=1: only the first call fails (the restore call then succeeds)
if [ -n "${QA_UP_FAIL:-}" ]; then exit 1; fi
if [ -n "${QA_UP_FAIL_ONCE:-}" ] && [ "$(wc -l <"$QA_UPLOG" | tr -d " ")" = 1 ]; then exit 1; fi
U
cp "$kit/archive-step.sh" "$work/k/"
EMPTY="$work/empty-bind"; mkdir -p "$EMPTY"; chmod 555 "$EMPTY"   # what install.sh creates beside up.sh (ARCHIVE_UP is $work/up.sh)
export PATH="$work/bin:$PATH" QA_UPLOG="$work/uplog" ARCHIVE_UP="$work/up.sh" ARCHIVE_STATE="$work/state" ARCHIVE_GUARD_CONF="$work/bind-guard.conf" ARCHIVE_NO_WINDOW=1
mkovr() { cat >"$work/override.yml" <<'Y'
services:
  web:
    volumes:
      - ${LLAMACPP_CACHE_DIR}:/cache:ro
    environment:
      LLAMACPP_MODELS_PATH: /models
Y
  export ARCHIVE_OVERRIDE="$work/override.yml"; rm -f "$work/state" "$QA_UPLOG" "$work/bind-guard.conf"; }
run() { out=$(bash "$work/k/archive-step.sh" "$@" 2>&1); rc=$?; }

ARC="$work/ai-models/archive"; export ARCHIVE_DIR="$ARC"
mkovr; before=$(cksum <"$ARCHIVE_OVERRIDE")

run dry; check "missing archive: dry refuses, exit 1" '[ $rc = 1 ] && grep -q "archive_error=archive_missing" <<<"$out"'
run apply; check "missing archive: apply refuses, override untouched, no recreate" '[ $rc = 1 ] && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$QA_UPLOG" ] && [ ! -e "$work/state" ]'
check "missing archive: the step did not create the directory" '[ ! -e "$ARC" ]'

mkdir -p "$ARC"
run apply; check "no sentinel: apply refuses and never creates it" '[ $rc = 1 ] && grep -q "archive_error=archive_sentinel_missing" <<<"$out" && [ ! -e "$ARC/.noevia-bind-id" ] && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$QA_UPLOG" ]'
echo x >"$ARC/model.gguf"; run apply; check "files but no sentinel: still refused" '[ $rc = 1 ] && grep -q archive_sentinel_missing <<<"$out"'
rm -f "$ARC/model.gguf"; : >"$ARC/.noevia-bind-id"; echo p >"$ARC/README.PROTECTED"
run apply; check "empty archive (Docker-created shape): apply refuses, override untouched" '[ $rc = 1 ] && grep -q "archive_error=archive_empty" <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$QA_UPLOG" ]'

echo x >"$ARC/model.gguf"
run dry; check "filled archive: dry prints a long-syntax mount with create_host_path false" '[ $rc = 0 ] && grep -q "create_host_path: false" <<<"$out" && grep -qF "source: \${NOEVIA_ARCHIVE_SOURCE:-$EMPTY}" <<<"$out" && grep -q "optional-var NOEVIA_ARCHIVE_SOURCE=$ARC" <<<"$out" && grep -q "NOEVIA_MODEL_ARCHIVE_PATH: /archive" <<<"$out"'
check "dry changed nothing" '[ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$QA_UPLOG" ] && [ ! -e "$work/bind-guard.conf" ]'
run apply; check "filled archive: apply edits the override and recreates web once" '[ $rc = 0 ] && grep -q "archive=applied" <<<"$out" && grep -q "create_host_path: false" "$ARCHIVE_OVERRIDE" && [ "$(wc -l <"$QA_UPLOG" | tr -d " ")" = 1 ] && [ -s "$work/state" ]'
check "M-A: the override has a DEFAULT for the variable (no :? that breaks every Compose call outside up.sh)" '! grep -q "NOEVIA_ARCHIVE_SOURCE:?" "$ARCHIVE_OVERRIDE" && grep -qF "NOEVIA_ARCHIVE_SOURCE:-$EMPTY}" "$ARCHIVE_OVERRIDE"'
check "M-A: interpolated with the variable UNSET (a plain docker compose config), the source is the empty directory" 'src=$(sed -n "s/^ *source: \${NOEVIA_ARCHIVE_SOURCE:-\(.*\)}\$/\1/p" "$ARCHIVE_OVERRIDE") && [ "$src" = "$EMPTY" ] && [ -d "$src" ] && [ -z "$(ls -A "$src")" ]'
check "apply wrote exactly one optional-var line for the archive" '[ "$(grep -c "^optional-var NOEVIA_ARCHIVE_SOURCE=$ARC\$" "$work/bind-guard.conf")" = 1 ]'
run apply; check "a second apply is refused" '[ $rc = 1 ] && grep -q already_applied <<<"$out"'

run rollback; check "rollback with the archive present works" '[ $rc = 0 ]'
check "M-F: rollback drops the optional-var line (no stale BIND DEGRADED for a mount nobody uses)" '! grep -q "^optional-var NOEVIA_ARCHIVE_SOURCE=" "$work/bind-guard.conf"'
run apply; [ $rc = 0 ] || echo "setup apply failed"
rm -rf "$ARC"
run rollback; check "rollback works with the archive gone and restores the override byte for byte" '[ $rc = 0 ] && grep -q "archive=rolled_back" <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ]'

unset ARCHIVE_DIR; mkovr
run apply; check "no ARCHIVE_DIR: refused with exit 64" '[ $rc = 64 ] && grep -q archive_dir_not_set <<<"$out"'
export ARCHIVE_DIR="$ARC"; mkdir -p "$ARC"; : >"$ARC/.noevia-bind-id"
ARCHIVE_ALLOW_EMPTY=1 run dry; check "deliberate first fill: ARCHIVE_ALLOW_EMPTY=1 lets an empty archive through" '[ $rc = 0 ]'
echo x >"$ARC/model.gguf"; unset ARCHIVE_NO_WINDOW
QA_HM=1200 run apply; check "outside the release window apply is refused, override untouched" '[ $rc = 64 ] && grep -q release_window <<<"$out" && [ ! -e "$QA_UPLOG" ]'
QA_HM=0800 run apply; check "inside the release window apply goes ahead" '[ $rc = 0 ] && grep -q "archive=applied" <<<"$out"'
QA_HM=1200 run rollback; check "I10: rollback is exempt from the release window" '[ $rc = 0 ] && grep -q "archive=rolled_back" <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ]'
export ARCHIVE_NO_WINDOW=1

# I9: up.sh failing during apply must restore the override and recreate web again, not leave a half-applied override
mkovr; before=$(cksum <"$ARCHIVE_OVERRIDE")
QA_UP_FAIL_ONCE=1 run apply; check "I9: failed recreate: exit 1, web_recreate_failed, override restored byte for byte, state removed" '[ $rc = 1 ] && grep -q "archive_error=web_recreate_failed" <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$work/state" ]'
check "I9: web was recreated a second time to put the old mount back" '[ "$(wc -l <"$QA_UPLOG" | tr -d " ")" = 2 ]'
run apply; check "I9: a new apply is possible afterwards (no stale state)" '[ $rc = 0 ] && grep -q "archive=applied" <<<"$out"'
run rollback >/dev/null

# the post-apply check: web must see the sentinel on a read-only /archive, else roll back
mkovr; before=$(cksum <"$ARCHIVE_OVERRIDE")
QA_EXEC_BAD=1 run apply; check "mount check failed in web: rolled back, override restored" '[ $rc = 1 ] && grep -q "archive_error=mount_check_failed" <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$work/state" ]'
# a stale conf line pointing elsewhere is replaced, not duplicated
mkovr; printf '%s\n' "optional-var NOEVIA_ARCHIVE_SOURCE=/old/place" "sentinel /srv/db" >"$work/bind-guard.conf"
run apply; check "conf: stale archive line replaced, unrelated lines kept" '[ $rc = 0 ] && [ "$(grep -c "^optional-var NOEVIA_ARCHIVE_SOURCE=" "$work/bind-guard.conf")" = 1 ] && grep -q "^sentinel /srv/db\$" "$work/bind-guard.conf" && ! grep -q /old/place "$work/bind-guard.conf"'

# M-C: the fallback directory must be empty, read-only and present before the override is written
mkovr; before=$(cksum <"$ARCHIVE_OVERRIDE")
chmod 755 "$EMPTY"; run apply
check "M-C: a writable fallback directory: refused before the override is touched" '[ $rc = 1 ] && grep -q "archive_error=empty_bind_dir_writable" <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$QA_UPLOG" ]'
echo stale >"$EMPTY/fake-model.gguf"; chmod 555 "$EMPTY"; run apply
check "M-C: a fallback directory with files in it: refused (it would be mounted as the archive)" '[ $rc = 1 ] && grep -q "archive_error=empty_bind_dir_not_empty" <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ]'
chmod 755 "$EMPTY"; rm -f "$EMPTY/fake-model.gguf"; chmod 555 "$EMPTY"; mv "$EMPTY" "$work/empty-moved"; run apply
check "M-C: a missing fallback directory: refused, names install.sh" '[ $rc = 1 ] && grep -q "archive_error=empty_bind_dir_missing" <<<"$out" && grep -q install.sh <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ]'
run dry; check "M-C: dry refuses the same way" '[ $rc = 1 ] && grep -q empty_bind_dir_missing <<<"$out"'
run rollback; check "M-C: rollback needs no fallback directory (only removes the mount)" '! grep -q empty_bind_dir <<<"$out"'
mv "$work/empty-moved" "$EMPTY"
# M-F: a failed apply leaves no optional-var line behind
mkovr; QA_UP_FAIL_ONCE=1 run apply
check "M-F: failed recreate: the optional-var line is removed again" '[ $rc = 1 ] && ! grep -q "^optional-var NOEVIA_ARCHIVE_SOURCE=" "$work/bind-guard.conf" 2>/dev/null'
# M-G: web never healthy after the rollback: say so
mkovr; run apply; [ $rc = 0 ] || echo "setup apply failed"
cat >"$work/bin/docker" <<'D'
#!/bin/bash
case "$1" in inspect) case "$*" in *Health*) echo starting;; *RestartCount*) echo 0;; esac;; esac
D
cat >"$work/bin/sleep" <<'D'
#!/bin/bash
exit 0
D
chmod +x "$work/bin/sleep"
run rollback
check "M-G: web not healthy after rollback: exit 1 with a message, override restored, state kept" '[ $rc = 1 ] && grep -q "archive_error=web_not_healthy_after_rollback" <<<"$out" && [ -s "$work/state" ]'

echo "archive-step tests: $passes passed, $fails failed"; [ "$fails" = 0 ]
