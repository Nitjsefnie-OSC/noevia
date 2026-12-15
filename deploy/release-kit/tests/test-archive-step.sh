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
  exec) echo mount_ro_ok; echo /archive;;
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
U
cp "$kit/archive-step.sh" "$work/k/"
export PATH="$work/bin:$PATH" QA_UPLOG="$work/uplog" ARCHIVE_UP="$work/up.sh" ARCHIVE_STATE="$work/state" ARCHIVE_NO_WINDOW=1
mkovr() { cat >"$work/override.yml" <<'Y'
services:
  web:
    volumes:
      - ${LLAMACPP_CACHE_DIR}:/cache:ro
    environment:
      LLAMACPP_MODELS_PATH: /models
Y
  export ARCHIVE_OVERRIDE="$work/override.yml"; rm -f "$work/state" "$QA_UPLOG"; }
run() { out=$(bash "$work/k/archive-step.sh" "$@" 2>&1); rc=$?; }

ARC="$work/ai-models/archive"; export ARCHIVE_DIR="$ARC"
mkovr; before=$(cksum <"$ARCHIVE_OVERRIDE")

run dry; check "missing archive: dry refuses, exit 1" '[ $rc = 1 ] && grep -q "archive_error=archive_missing" <<<"$out"'
run apply; check "missing archive: apply refuses, override untouched, no recreate" '[ $rc = 1 ] && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$QA_UPLOG" ] && [ ! -e "$work/state" ]'
check "missing archive: the step did not create the directory" '[ ! -e "$ARC" ]'

mkdir -p "$ARC"
run apply; check "empty archive (Docker-created shape): apply refuses, override untouched" '[ $rc = 1 ] && grep -q "archive_error=archive_empty" <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$QA_UPLOG" ]'

echo x >"$ARC/model.gguf"
run dry; check "filled archive: dry prints a long-syntax mount with create_host_path false" '[ $rc = 0 ] && grep -q "create_host_path: false" <<<"$out" && grep -q "source: $ARC" <<<"$out" && grep -q "NOEVIA_MODEL_ARCHIVE_PATH: /archive" <<<"$out"'
check "dry changed nothing" '[ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ] && [ ! -e "$QA_UPLOG" ]'
run apply; check "filled archive: apply edits the override and recreates web once" '[ $rc = 0 ] && grep -q "archive=applied" <<<"$out" && grep -q "create_host_path: false" "$ARCHIVE_OVERRIDE" && [ "$(wc -l <"$QA_UPLOG" | tr -d " ")" = 1 ] && [ -s "$work/state" ]'
run apply; check "a second apply is refused" '[ $rc = 1 ] && grep -q already_applied <<<"$out"'

rm -rf "$ARC"
run rollback; check "rollback works with the archive gone and restores the override byte for byte" '[ $rc = 0 ] && grep -q "archive=rolled_back" <<<"$out" && [ "$(cksum <"$ARCHIVE_OVERRIDE")" = "$before" ]'

unset ARCHIVE_DIR; mkovr
run apply; check "no ARCHIVE_DIR: refused with exit 64" '[ $rc = 64 ] && grep -q archive_dir_not_set <<<"$out"'
export ARCHIVE_DIR="$ARC"; mkdir -p "$ARC"
ARCHIVE_ALLOW_EMPTY=1 run dry; check "deliberate first fill: ARCHIVE_ALLOW_EMPTY=1 lets an empty archive through" '[ $rc = 0 ]'
echo x >"$ARC/model.gguf"; unset ARCHIVE_NO_WINDOW
QA_HM=1200 run apply; check "outside the release window apply is refused, override untouched" '[ $rc = 64 ] && grep -q release_window <<<"$out" && [ ! -e "$QA_UPLOG" ]'
QA_HM=0800 run apply; check "inside the release window apply goes ahead" '[ $rc = 0 ] && grep -q "archive=applied" <<<"$out"'

echo "archive-step tests: $passes passed, $fails failed"; [ "$fails" = 0 ]
