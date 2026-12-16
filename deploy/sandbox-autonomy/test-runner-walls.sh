#!/usr/bin/env bash
# The walls of the self-test runner: start only the tester of compose.keeper.yaml, give it
# synthetic self-tests that try to get out, check it from outside, then weaken it and see that
# attest.py notices.
#
#   SK_BINARY=/abs/sandbox-keeper test-runner-walls.sh
#
# Needs docker. Creates one compose project named noevia-runner-test-$$ and removes it on exit.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
: "${SK_BINARY:?path of a built sandbox-keeper}"
: "${SANDBOX_IMAGE:=ubuntu@sha256:59ece4bf6b7ecc5850550e13c2703fd252715fa4b0108bddb402651f68274c4c}"

project=noevia-runner-test-$$
run=$here/.walls-run-r$$
mkdir -p "$run/jobs" "$run/results" "$run/unused"
chmod 0755 "$run" "$run/jobs"
chmod 0777 "$run/results"
printf 'synthetic' >"$run/unused/token"

export SK_BINARY SANDBOX_IMAGE KEEPER_IMAGE=$SANDBOX_IMAGE
export SK_JOBS_DIR=$run/jobs SK_RESULTS_DIR=$run/results
# Only the keeper service uses these; compose.keeper.yaml wants them set.
export SK_TOKEN_FILE=$run/unused/token SANDBOX_TOOLS_DIR=$run/unused SK_VAULT_DIR=$run/unused
export SK_PUBLISH_IP=127.0.0.1

compose() { docker compose -p "$project" -f "$here/compose.keeper.yaml" "$@"; }
cleanup() {
  compose down -v --remove-orphans --timeout 2 >/dev/null 2>&1 || true
  rm -rf "$run"
}
trap cleanup EXIT

fail=0
must() { if "$@"; then echo "PASS $label"; else echo "FAIL $label"; fail=1; fi; }
binary_sha=$(sha256sum "$SK_BINARY" | cut -d' ' -f1)
attest() {
  python3 -I "$here/attest.py" --runner "$1" --jobs-dir "$run/jobs" \
    --results-dir "$run/results" --keeper-sha256 "$binary_sha" --sandbox-image "${2:-$SANDBOX_IMAGE}"
}
job() { # id, self-test
  mkdir -p "$run/jobs/$1/src"
  printf '%s\n' "$2" >"$run/jobs/$1/src/selftest.sh"
  chmod -R a+rX "$run/jobs/$1"
  : >"$run/jobs/$1/ready"
}
verdict() { # id
  for _ in $(seq 100); do [ -s "$run/results/$1" ] && break; sleep 0.1; done
  head -1 "$run/results/$1" 2>/dev/null || true
}

compose up -d --no-deps --quiet-pull tester >/dev/null
tester=$(compose ps -q tester)
# A program that cannot start would restart forever.
sleep 3

label="walls read from outside"
must attest "$tester"
label="attest refuses: another runner image"
seen=$(attest "$tester" "ubuntu@sha256:$(printf '%064d' 0)" || true)
must grep -q -- "MISSING WALL: runner: not the expected image" <<<"$seen"

job inside 'set -e
[ "$(ls /sys/class/net)" = lo ]
if touch /jobs/x 2>/dev/null; then exit 1; fi
if touch /x 2>/dev/null; then exit 1; fi
[ -z "${SK_JOBS:-}" ]
[ ! -e /tools ] && [ ! -e /vault ] && [ ! -e /var/run/docker.sock ]
if kill -STOP 1 2>/dev/null; then sleep 0.2; grep -q "^State:.*T" /proc/1/status && exit 1; fi
true'
label="a self-test finds no network, no writable jobs, no environment and cannot stop the runner"
must test "$(verdict inside)" = pass

# Each read must work on the test itself first, or a missing tool would look like a wall.
job spy 'head -c1 /proc/self/environ >/dev/null && ls /proc/self/fd >/dev/null && (exec 3</proc/self/mem) || exit 1
[ -e /proc/1/environ ] || exit 1
if head -c1 /proc/1/environ >/dev/null 2>&1; then exit 1; fi
if ls /proc/1/fd >/dev/null 2>&1; then exit 1; fi
if (exec 3</proc/1/mem) 2>/dev/null; then exit 1; fi
true'
label="a self-test cannot read the runner's memory or environment"
must test "$(verdict spy)" = pass

job escape '(setsid sh -c "sleep 2; echo pass > /results/later" >/dev/null 2>&1 &)'
label="the escaping test itself passes"
must test "$(verdict escape)" = pass
job later 'exit 1'
label="a later verdict is the test own"
must test "$(verdict later)" = fail
sleep 3
label="a child that left the session forged nothing afterwards"
must test "$(verdict later)" = fail

mutant() { # name, override body, attest line
  printf '%s\n' "$2" >"$run/mutant.yaml"
  compose -f "$run/mutant.yaml" up -d --no-deps --force-recreate tester >/dev/null 2>&1
  sleep 1
  local seen
  seen=$(attest "$(compose -f "$run/mutant.yaml" ps -aq tester)" || true)
  label="attest refuses: $1"
  must grep -q -- "MISSING WALL: $3" <<<"$seen"
}
mutant "another mount" "services:
  tester:
    volumes:
      - $run/unused:/tools:ro" "runner: unexpected mount at /tools"
mutant "writable jobs" "services:
  tester:
    volumes:
      - $run/jobs:/jobs" "runner: unexpected mount at /jobs"
mutant "an init in front" $'services:\n  tester:\n    init: true' "runner: must be the first process"

if [ "$fail" != 0 ]; then compose -f "$run/mutant.yaml" logs --no-color tester 2>&1 | tail -5; fi
if [ "$fail" = 0 ]; then echo "RUNNER WALLS: PASS"; else echo "RUNNER WALLS: FAIL"; fi
exit "$fail"
