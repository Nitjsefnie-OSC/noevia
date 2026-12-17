#!/usr/bin/env bash
# Tests the native supervisor of build/web-supervisor.sh (NOEVIA_RUST_SUPERVISOR=1, sbstndalton/noevia#2702)
# with a stub noevia-server and NO node on PATH: strict switch parsing (no value echoed), the front alone
# (no Node started, no project store, a fresh start id per start), restart with backoff after a crash,
# SIGTERM/SIGINT stop, the stop deadline, the pair child behind NOEVIA_RUST_SUPERVISOR_NODE=1, and the
# --health probe. The pair supervisor itself (switch unset/0) is deploy/tools/test-web-supervisor.sh's.
# PID 1 (tini) is proved in the image (sandbox), not here. Needs bash >= 4.3, like the image.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"
sup="$here/../../build/web-supervisor.sh"
if [ "${BASH_VERSINFO[0]}" -lt 4 ] || { [ "${BASH_VERSINFO[0]}" -eq 4 ] && [ "${BASH_VERSINFO[1]}" -lt 3 ]; }; then
  echo "skip - bash ${BASH_VERSION} has no wait -n (the image's bash does)"; exit 0
fi
work="$(mktemp -d "${TMPDIR:-/tmp}/web-supervisor-native-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT
fails=0; passes=0
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; fi; }
ROUTE_FEATURES="rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store"
BASE_FEATURES="code-net-guard rust-auth $ROUTE_FEATURES store-token-fd"

# A PATH with the tools the script uses and no node at all.
mkdir -p "$work/bin" "$work/nonode"
for t in bash env grep od tr flock mkdir sleep cat rm seq kill date sed head printf; do
  p="$(command -v "$t" 2>/dev/null)" && [ -n "$p" ] && [ "${p#/}" != "$p" ] && ln -sf "$p" "$work/nonode/$t"
done
check "the test PATH has no node" '! PATH="$work/nonode" command -v node >/dev/null 2>&1'

cat > "$work/bin/noevia-server" <<STUB
#!/usr/bin/env bash
if [ "\${1:-}" = --features ]; then printf '%s\\n' \${STUB_FEATURES-$BASE_FEATURES}; exit 0; fi
case "\${1:-}" in --ensure-schema|--ensure-secrets-key)
  echo "step \$1 DATA=\${UI_DATA_DIR-unset} FONLY=\${NOEVIA_FRONT_ONLY-unset}" >> "$work/log"
  if [ -f "$work/fail\$1" ]; then exit 7; fi; exit 0;; esac
n=\$(( \$(cat "$work/starts" 2>/dev/null || echo 0) + 1 )); echo "\$n" > "$work/starts"
stokfd=""
if [ -n "\${NOEVIA_PROJECT_STORE_TOKEN_FD:-}" ]; then
  IFS= read -r -u "\$NOEVIA_PROJECT_STORE_TOKEN_FD" stokfd || true
  exec {NOEVIA_PROJECT_STORE_TOKEN_FD}<&- 2>/dev/null || true
fi
echo "front#\$n UPSTREAM=\${NOEVIA_LEGACY_UPSTREAM:-} START=\${NOEVIA_START_ID-unset} SPORT=\${NOEVIA_PROJECT_STORE_PORT-unset} STOK=\${NOEVIA_PROJECT_STORE_TOKEN-unset} STOKFD=\${stokfd:-unset} FONLY=\${NOEVIA_FRONT_ONLY-unset} DATA=\${UI_DATA_DIR-unset} HOST=\${UI_HOST-unset} PORT=\${UI_PORT-unset} DAV=\${COWORK_DAV_PORT-unset} CLAIM=\${NOEVIA_LEGACY_CLAIM_BIN-unset} CIP=\${NOEVIA_FRONT_CLIENT_IP-unset} ACK=\${NOEVIA_RUST_SUPERVISOR_ACK-unset}" >> "$work/log"
if [ -f "$work/dieall" ]; then echo "front#\$n died fast" >> "$work/log"; exit 4; fi
trap 'echo "front#\$n TERM" >> "$work/log"; if [ -f "$work/stuck" ]; then while :; do sleep 0.05; done; fi; exit 0' TERM
for _ in \$(seq 1 600); do
  if [ -f "$work/die" ]; then rm -f "$work/die"; echo "front#\$n died" >> "$work/log"; exit 3; fi
  sleep 0.05
done
STUB
chmod +x "$work/bin/noevia-server"
reset() { rm -f "$work/log" "$work/starts" "$work/die" "$work/dieall" "$work/stuck" "$work/err" "$work/fail--ensure-schema" "$work/fail--ensure-secrets-key" "$work/slow-od" "$work/od-entered"; rm -rf "$work/data"; mkdir -p "$work/data"; }
# start <env...>: the supervisor in the background with the no-node PATH; sets spid.
start() {
  env -i PATH="$work/nonode" HOME="$work" UI_DATA_DIR="$work/data" NOEVIA_SERVER_BIN="$work/bin/noevia-server" NOEVIA_RUST_SUPERVISOR_ACK=1 "$@" \
    bash "$sup" 2>"$work/err" &
  spid=$!
}
wait_for() { local i; for i in $(seq 1 200); do grep -q -- "$1" "$work/${2:-log}" 2>/dev/null && return 0; sleep 0.05; done; return 1; }
finish() { local i; for i in $(seq 1 260); do kill -0 "$spid" 2>/dev/null || break; sleep 0.05; done; wait "$spid"; }

# Strict switches: anything but unset, "", 0, 1 refuses before any process starts, and the value never shows.
for bad in 2 yes true on " 1" "1 " SECRETVALUE; do
  reset
  env -i PATH="$work/nonode" UI_DATA_DIR="$work/data" NOEVIA_SERVER_BIN="$work/bin/noevia-server" NOEVIA_RUST_SUPERVISOR="$bad" bash "$sup" 2>"$work/err"; rc=$?
  check "NOEVIA_RUST_SUPERVISOR='$bad' refuses (2) without starting" '[ $rc -eq 2 ] && [ ! -e "$work/log" ] && grep -q "must be unset, empty, 0 or 1" "$work/err"'
  [ "$bad" = SECRETVALUE ] && check "the refused value is not echoed" '! grep -q SECRETVALUE "$work/err"'
  env -i PATH="$work/nonode" UI_DATA_DIR="$work/data" NOEVIA_SERVER_BIN="$work/bin/noevia-server" NOEVIA_RUST_SUPERVISOR=1 NOEVIA_RUST_SUPERVISOR_NODE="$bad" bash "$sup" 2>"$work/err"; rc=$?
  check "NOEVIA_RUST_SUPERVISOR_NODE='$bad' refuses (2) without starting" '[ $rc -eq 2 ] && [ ! -e "$work/log" ] && grep -q "SUPERVISOR_NODE must be" "$work/err" && ! grep -q SECRETVALUE "$work/err"'
done

# The hard ACK guard (nfboot2): the switch without NOEVIA_RUST_SUPERVISOR_ACK=1 refuses before anything runs,
# naming the variable only.
for ack in unset "" 0 yes true " 1" SECRETVALUE; do
  reset
  if [ "$ack" = unset ]; then
    env -i PATH="$work/nonode" UI_DATA_DIR="$work/data" NOEVIA_SERVER_BIN="$work/bin/noevia-server" NOEVIA_RUST_SUPERVISOR=1 bash "$sup" 2>"$work/err"; rc=$?
  else
    env -i PATH="$work/nonode" UI_DATA_DIR="$work/data" NOEVIA_SERVER_BIN="$work/bin/noevia-server" NOEVIA_RUST_SUPERVISOR=1 NOEVIA_RUST_SUPERVISOR_ACK="$ack" bash "$sup" 2>"$work/err"; rc=$?
  fi
  check "no ACK ('$ack'): refuses (2), no step, no front" '[ $rc -eq 2 ] && [ ! -e "$work/log" ] && grep -q "needs NOEVIA_RUST_SUPERVISOR_ACK=1" "$work/err"'
  [ "$ack" = SECRETVALUE ] && check "no ACK: the refused value is not echoed" '! grep -q SECRETVALUE "$work/err"'
done
reset
env -i PATH="$work/nonode" UI_DATA_DIR="$work/data" NOEVIA_SERVER_BIN="$work/bin/noevia-server" NOEVIA_RUST_SUPERVISOR=1 NOEVIA_RUST_SUPERVISOR_NODE=1 bash "$sup" 2>"$work/err"; rc=$?
check "no ACK: the pair child (NOEVIA_RUST_SUPERVISOR_NODE=1) refuses too" '[ $rc -eq 2 ] && [ ! -e "$work/log" ] && grep -q "needs NOEVIA_RUST_SUPERVISOR_ACK=1" "$work/err"'

# Node's start-up without Node: --ensure-schema, then --ensure-secrets-key, once, before the first front.
reset; start NOEVIA_RUST_SUPERVISOR=1 UI_HOST=0.0.0.0 COWORK_DAV_PORT=8090 NOEVIA_FRONT_ONLY=0
check "boot: the front starts" 'wait_for "front#1 UPSTREAM"'
check "boot: schema, then key, then the front" '[ "$(grep -o "^step --ensure-[a-z-]*\|^front#1" "$work/log" | tr "\n" " ")" = "step --ensure-schema step --ensure-secrets-key front#1 " ]'
check "boot: both steps get the data directory, without NOEVIA_FRONT_ONLY" '[ "$(grep -c "^step .* DATA=$work/data FONLY=unset$" "$work/log")" = 2 ]'
check "boot: the front alone gets NOEVIA_FRONT_ONLY=1 (an inherited 0 is replaced)" 'grep -q "front#1 .*FONLY=1 " "$work/log"'
check "boot: UI_HOST, UI_PORT and COWORK_DAV_PORT reach the front as given" 'grep -q "front#1 .* DATA=$work/data HOST=0.0.0.0 PORT=unset DAV=8090 " "$work/log"'
check "boot: no pair shaping (store, claim helper, client-address flag)" 'grep -q "front#1 .*SPORT=unset STOK=unset .*CLAIM=unset CIP=unset" "$work/log"'
touch "$work/die"
check "boot: a restart" 'wait_for "front#2 UPSTREAM"'
check "boot: the steps ran once, not per restart" '[ "$(grep -c "^step --ensure-schema" "$work/log")" = 1 ]'
kill -TERM "$spid"; finish
for step in --ensure-schema --ensure-secrets-key; do
  reset; touch "$work/fail$step"; start NOEVIA_RUST_SUPERVISOR=1; finish; rc=$?
  check "boot: a failing $step refuses (1), no front" '[ $rc -eq 1 ] && [ ! -e "$work/starts" ] && grep -q "noevia-server $step failed (7); refusing to start" "$work/err"'
done
reset; touch "$work/fail--ensure-schema"; start NOEVIA_RUST_SUPERVISOR=1; finish
check "boot: after a failing schema step the key step never runs" '! grep -q "^step --ensure-secrets-key" "$work/log"'
# UI_DATA_DIR unset: the pair's default ($PWD/server/ui-data), handed to the steps and the front.
reset; mkdir -p "$work/app"
( cd "$work/app" && exec env -i PATH="$work/nonode" HOME="$work" NOEVIA_SERVER_BIN="$work/bin/noevia-server" NOEVIA_RUST_SUPERVISOR=1 NOEVIA_RUST_SUPERVISOR_ACK=1 bash "$sup" 2>"$work/err" ) & spid=$!
check "boot: UI_DATA_DIR unset is the pair's default, for steps and front" 'wait_for "front#1 UPSTREAM" && grep -q "front#1 .* DATA=$work/app/server/ui-data " "$work/log" && grep -q "^step --ensure-schema DATA=$work/app/server/ui-data " "$work/log"'
kill -TERM "$spid" 2>/dev/null; finish; rm -rf "$work/app"

# The front alone, no Node: legacy upstream UI_PORT+1000 (nothing there), no project store, a start id.
reset; start NOEVIA_RUST_SUPERVISOR=1
check "native: the front starts with no node on PATH" 'wait_for "front#1 UPSTREAM"'
check "native: legacy upstream is UI_PORT+1000 on loopback" 'grep -q "front#1 UPSTREAM=http://127.0.0.1:9021 " "$work/log"'
check "native: a 32-hex start id" 'grep -Eq "front#1 .*START=[0-9a-f]{32} " "$work/log"'
check "native: no project store port or token (no Node to serve)" 'grep -q "front#1 .*SPORT=unset STOK=unset" "$work/log"'
check "native: says it runs alone" 'grep -q "native supervisor: running noevia-server alone, no Node" "$work/err"'
# Crash: restarted after 1 s with a new start id.
touch "$work/die"
check "native: a crashed front is restarted" 'wait_for "front#2 UPSTREAM"'
check "native: the crash is logged with its code and the backoff" 'grep -q "noevia-server exited (3); restarting in 1s" "$work/err"'
s1=$(sed -n 's/^front#1 .*START=\([0-9a-f]*\) .*/\1/p' "$work/log"); s2=$(sed -n 's/^front#2 .*START=\([0-9a-f]*\) .*/\1/p' "$work/log")
check "native: each start gets its own start id" '[ -n "$s1" ] && [ -n "$s2" ] && [ "$s1" != "$s2" ]'
touch "$work/die"
check "native: second crash backs off 2 s" 'wait_for "restarting in 2s" err'
check "native: and restarts again" 'wait_for "front#3 UPSTREAM"'
# SIGTERM: the front is stopped, the supervisor exits 0 and starts nothing more.
kill -TERM "$spid"; finish; rc=$?
check "native: SIGTERM exits 0" '[ $rc -eq 0 ]'
check "native: SIGTERM reaches the front" 'grep -q "front#3 TERM" "$work/log"'
sleep 1.2
check "native: nothing restarts after a stop" '[ "$(cat "$work/starts")" = 3 ]'
# SIGTERM during the backoff sleep: exits 0 without another start.
reset; start NOEVIA_RUST_SUPERVISOR=1; wait_for "front#1 UPSTREAM"; touch "$work/die"; wait_for "restarting in 1s" err
kill -TERM "$spid"; finish; rc=$?
check "native: a stop during the backoff exits 0" '[ $rc -eq 0 ]'
sleep 1.2
check "native: and does not start the front again" '[ "$(cat "$work/starts")" = 1 ]'
# SIGINT works the same. (A background job of a script starts with SIGINT ignored, which bash cannot
# trap; tini hands it over default, so the test resets it the same way before exec.)
if command -v python3 >/dev/null 2>&1; then
  reset
  env -i PATH="$work/nonode" HOME="$work" UI_DATA_DIR="$work/data" NOEVIA_SERVER_BIN="$work/bin/noevia-server" NOEVIA_RUST_SUPERVISOR=1 NOEVIA_RUST_SUPERVISOR_ACK=1 \
    "$(command -v python3)" -c 'import os, signal, sys; signal.signal(signal.SIGINT, signal.SIG_DFL); os.execv(sys.argv[1], sys.argv[1:])' \
    "$(command -v bash)" "$sup" 2>"$work/err" & spid=$!
  wait_for "front#1 UPSTREAM"
  kill -INT "$spid"; finish; rc=$?
  check "native: SIGINT exits 0 and stops the front" '[ $rc -eq 0 ] && grep -q "front#1 TERM" "$work/log"'
fi
# A front that ignores SIGTERM is killed at the 8 s deadline.
reset; start NOEVIA_RUST_SUPERVISOR=1; wait_for "front#1 UPSTREAM"; touch "$work/stuck"
t0=$SECONDS; kill -TERM "$spid"; finish; rc=$?; took=$((SECONDS - t0))
check "native: a stuck front is killed at the deadline (exit 0, 7-11 s)" '[ $rc -eq 0 ] && [ $took -ge 7 ] && [ $took -le 11 ] && grep -q "stop deadline reached" "$work/err"'
# The crash cap: the 6th crash within 60 s ends the supervisor non-zero (1), no further start.
reset; touch "$work/dieall"; t0=$SECONDS; start NOEVIA_RUST_SUPERVISOR=1
for _ in $(seq 1 900); do kill -0 "$spid" 2>/dev/null || break; sleep 0.05; done; wait "$spid"; rc=$?; took=$((SECONDS - t0))
check "crash cap: exits 1 after 5 restarts (6 starts, ~31 s)" '[ $rc -eq 1 ] && [ "$(cat "$work/starts")" = 6 ] && [ $took -ge 29 ] && [ $took -le 40 ]'
check "crash cap: says why" 'grep -q "noevia-server exited (4); 5 restarts within 60 s, giving up (crash loop)" "$work/err"'
sleep 1.2
check "crash cap: nothing restarts after it" '[ "$(cat "$work/starts")" = 6 ]'
# noevia#3199: the crash caps replayed on synthetic clocks (deterministic, no sleeping): the script's own crash_cap
# block (between its crash-cap markers), driven the way the native loop drives it. sim <run seconds> <max crashes>:
# a front that runs that long before each crash, the backoff doubling to 30 s; prints "<cap> <starts> <seconds>"
# (cap 0: still restarting after max crashes).
cap_src="$(sed -n '/# crash-cap:begin/,/# crash-cap:end/p' "$sup")"
check "crash cap: the block is found in the script" 'grep -q "^  crash_cap() {" <<<"$cap_src" && grep -q "crash-cap:end" <<<"$cap_src"'
eval "$cap_src"
sim() { local run=$1 max=$2 now=1000 started n=0 cap=0
  restarts=() backoff=1
  while [ "$n" -lt "$max" ]; do
    started=$now; n=$((n + 1)); now=$((now + run))
    crash_cap "$now" "$started"; cap=$?
    [ "$cap" = 0 ] || break
    now=$((now + backoff)); backoff=$((backoff * 2)); [ "$backoff" -gt 30 ] && backoff=30
  done
  echo "$cap $n $((now - 1000))"
}
read -r c n t <<<"$(sim 0 100)"
check "crash cap (sim): an instant crash loop ends at the fast cap, 6th start, ~31 s" '[ "$c" = 1 ] && [ "$n" = 6 ] && [ "$t" -ge 29 ] && [ "$t" -le 40 ]'
read -r c n t <<<"$(sim 25 100)"
check "crash cap (sim): a slow loop (25 s runs, 30 s backoff) never hits the fast cap but ends at the slow cap, 11th start, < 15 min" '[ "$c" = 2 ] && [ "$n" = 11 ] && [ "$t" -lt 900 ]'
read -r c n t <<<"$(sim 59 100)"
check "crash cap (sim): a loop of 59 s runs also ends at the slow cap (11th start)" '[ "$c" = 2 ] && [ "$n" = 11 ]'
read -r c n t <<<"$(sim 70 100)"
check "crash cap (sim): a front crashing every ~71 s (backoff reset to 1 s each time) ends at the slow cap" '[ "$c" = 2 ] && [ "$n" = 11 ] && [ "$t" -lt 900 ]'
read -r c n t <<<"$(sim 120 100)"
check "crash cap (sim): a crash every ~2 min (8 in 15 min) is restarted every time" '[ "$c" = 0 ] && [ "$n" = 100 ]'
read -r c n t <<<"$(sim 900 50)"
check "crash cap (sim): a crash after each 15 min run is always restarted" '[ "$c" = 0 ] && [ "$n" = 50 ]'
# A sustained healthy run clears the history: 9 slow crashes, a 15 min run, then 10 more slow crashes are allowed.
restarts=() backoff=1; now=1000; caps=""
for i in $(seq 1 9); do started=$now; now=$((now + 25)); crash_cap "$now" "$started"; caps="$caps$?"; now=$((now + 30)); done
k9=${#restarts[@]}
started=$now; now=$((now + 900)); crash_cap "$now" "$started"; healthy=$?; kh=${#restarts[@]}; bh=$backoff
for i in $(seq 1 9); do started=$now; now=$((now + 25)); crash_cap "$now" "$started"; caps="$caps$?"; now=$((now + 30)); done
started=$now; now=$((now + 25)); crash_cap "$now" "$started"; last=$?
check "crash cap (sim): 9 slow crashes are restarted and recorded" '[ "$k9" = 9 ] && [ "${caps:0:9}" = 000000000 ]'
check "crash cap (sim): a 15 min run clears the history and the backoff (the next crash is a first one)" '[ "$healthy" = 0 ] && [ "$kh" = 1 ] && [ "$bh" = 1 ]'
check "crash cap (sim): after the healthy run 9 more slow crashes are restarted, the 11th since it trips the slow cap" '[ "${caps:9}" = 000000000 ] && [ "$last" = 2 ]'
# A run of a minute resets the backoff only; the history (and so the slow cap) stays.
restarts=(100 200 300) backoff=30; crash_cap 400 330; r=$?
check "crash cap (sim): a 70 s run resets the backoff to 1 s and keeps the history" '[ "$r" = 0 ] && [ "$backoff" = 1 ] && [ "${#restarts[@]}" = 4 ]'
# Restarts older than 15 min fall out of the history.
restarts=(0 10 20 30 40 50 60 70 80) backoff=30; crash_cap 1000 990; r=$?
check "crash cap (sim): restarts older than 15 min are forgotten" '[ "$r" = 0 ] && [ "${restarts[*]}" = 1000 ]'
unset -f crash_cap sim

# The SIGTERM race (#3191 residual b): a TERM while a start is under way (here: inside the start id's od,
# before `child_pid=$!`) still stops the front at once, not at Docker's SIGKILL 10 s later.
real_od="$(readlink "$work/nonode/od")"
cat > "$work/slowod" <<STUB
#!$(command -v bash)
if [ -f "$work/slow-od" ]; then rm -f "$work/slow-od"; : > "$work/od-entered"; sleep 1; fi
exec "$real_od" "\$@"
STUB
chmod +x "$work/slowod"; rm -f "$work/nonode/od"; ln -s "$work/slowod" "$work/nonode/od"
reset; touch "$work/slow-od"; start NOEVIA_RUST_SUPERVISOR=1
for _ in $(seq 1 100); do [ -e "$work/od-entered" ] && break; sleep 0.05; done
t0=$SECONDS; kill -TERM "$spid"; finish; rc=$?; took=$((SECONDS - t0))
check "SIGTERM race: a TERM during the start exits 0 within 4 s" '[ $rc -eq 0 ] && [ $took -le 4 ]'
check "SIGTERM race: the TERM landed inside the start" '[ -e "$work/od-entered" ] && grep -q "native supervisor: running" "$work/err"'
check "SIGTERM race: no front left running" '! pgrep -f "$work/bin/noevia-server" >/dev/null 2>&1'
rm -f "$work/nonode/od"; ln -s "$real_od" "$work/nonode/od"
# The same during the backoff sleep's start.
reset; start NOEVIA_RUST_SUPERVISOR=1; wait_for "front#1 UPSTREAM"; touch "$work/die"; wait_for "restarting in 1s" err
kill -TERM "$spid"; t0=$SECONDS; finish; rc=$?
check "SIGTERM in the backoff: exits 0 promptly" '[ $rc -eq 0 ] && [ $((SECONDS - t0)) -le 2 ]'

# The Node-free front checks still refuse.
reset; start NOEVIA_RUST_SUPERVISOR=1 STUB_FEATURES="code-net-guard $ROUTE_FEATURES"; finish; rc=$?
check "native: a front without rust-auth refuses (2), nothing starts" '[ $rc -eq 2 ] && [ ! -e "$work/starts" ]'
reset; start NOEVIA_RUST_SUPERVISOR=1 STUB_FEATURES="code-net-guard rust-auth rust-usage"; finish; rc=$?
check "native: a front missing route features refuses (2)" '[ $rc -eq 2 ] && grep -q "lacks the front route feature" "$work/err"'
reset; start NOEVIA_RUST_SUPERVISOR=1 NOEVIA_FRONT=node; finish; rc=$?
check "native: NOEVIA_FRONT=node refuses (2)" '[ $rc -eq 2 ] && [ ! -e "$work/starts" ]'
reset; start NOEVIA_RUST_SUPERVISOR=1 UI_PORT=65000; finish; rc=$?
check "native: a UI_PORT with no room for the legacy port refuses (2)" '[ $rc -eq 2 ] && [ ! -e "$work/starts" ]'
# #3512: more than 5 digits is refused before the range test reads it (no shell error), nothing started.
for p in 18446744073709559637 000000000000000008021; do
  reset; start NOEVIA_RUST_SUPERVISOR=1 UI_PORT="$p"; finish; rc=$?
  check "native: UI_PORT=$p (more than 5 digits) refuses (2) with no shell error" '[ $rc -eq 2 ] && [ ! -e "$work/starts" ] && grep -q "leaves no room for the legacy port" "$work/err" && ! grep -qiE "integer|expected|base|syntax" "$work/err"'
done
# The pair lock: a pair (or another front) holding the data directory's lock blocks the start.
reset; exec 8>"$work/data/embedding-pair.lock"; flock -n 8
start NOEVIA_RUST_SUPERVISOR=1; finish; rc=$?
check "native: a held pair lock refuses (2)" '[ $rc -eq 2 ] && grep -q "not quiescent" "$work/err" && [ ! -e "$work/starts" ]'
exec 8>&-
# Retired switches are still scrubbed and never reach the front.
reset; start NOEVIA_RUST_SUPERVISOR=1 NOEVIA_PROJECT_STORE_TOKEN=inheritedinheritedinheritedinherited NOEVIA_START_ID=deadbeefdeadbeefdeadbeefdeadbeef
wait_for "front#1 UPSTREAM"
check "native: an inherited store token or start id never reaches the front" 'grep -q "STOK=unset" "$work/log" && ! grep -q deadbeefdeadbeef "$work/log"'
kill -TERM "$spid"; finish

# NOEVIA_RUST_SUPERVISOR_NODE=1: the child is this script in pair mode (node probes and all); restarted too.
if command -v node >/dev/null 2>&1; then
  real_node="$(command -v node)"
  mkdir -p "$work/withnode"; cp -P "$work/nonode/"* "$work/withnode/"
  cat > "$work/withnode/node" <<STUB
#!/usr/bin/env bash
if [ "\${1:-}" = -e ]; then exec "$real_node" "\$@"; fi
echo "node UI_PORT=\${UI_PORT:-} SUP=\${NOEVIA_RUST_SUPERVISOR-unset}" >> "$work/log"
trap 'echo "node TERM" >> "$work/log"; exit 0' TERM
for _ in \$(seq 1 600); do sleep 0.05; done
STUB
  chmod +x "$work/withnode/node"
  reset
  env -i PATH="$work/withnode" HOME="$work" UI_DATA_DIR="$work/data" NOEVIA_SERVER_BIN="$work/bin/noevia-server" NOEVIA_RUST_SUPERVISOR=1 NOEVIA_RUST_SUPERVISOR_NODE=1 NOEVIA_RUST_SUPERVISOR_ACK=1 NOEVIA_FRONT_ONLY=1 \
    bash "$sup" 2>"$work/err" & spid=$!
  check "pair child: Node starts on the legacy port" 'wait_for "node UI_PORT=9021"'
  check "pair child: the child runs with the switch off (the pair supervisor)" 'grep -q "node UI_PORT=9021 SUP=0" "$work/log"'
  check "pair child: the front starts beside it with the project store via fd (never env)" 'wait_for "front#1 UPSTREAM=http://127.0.0.1:9021" && grep -Eq "front#1 .*SPORT=10021 STOK=unset STOKFD=[0-9a-f]{64}" "$work/log"'
  check "pair child: an inherited NOEVIA_FRONT_ONLY never reaches a front beside Node" 'grep -q "front#1 .*FONLY=unset" "$work/log"'
  check "pair child: no Node-free boot steps beside Node" '! grep -q "^step " "$work/log"'
  touch "$work/die"
  check "pair child: a crashed pair is restarted as a pair" 'wait_for "front#2 UPSTREAM" && grep -q "the Core/front pair exited" "$work/err"'
  kill -TERM "$spid"; finish; rc=$?
  check "pair child: SIGTERM stops front and Node, exit 0" '[ $rc -eq 0 ] && grep -q "front#2 TERM" "$work/log" && [ "$(grep -c "node TERM" "$work/log")" -ge 2 ]'
else
  echo "skip - no node on this host: the pair child (NOEVIA_RUST_SUPERVISOR_NODE=1) is not run"
fi

# --health: GET /api/setup/status; non-zero when nothing listens (curl, or bash /dev/tcp without curl).
env -i PATH="$work/nonode" UI_PORT=1 NOEVIA_RUST_SUPERVISOR=1 bash "$sup" --health >/dev/null 2>&1; rc=$?
check "--health fails when the front is not listening (no node, no curl)" '[ $rc -ne 0 ]'
if command -v python3 >/dev/null 2>&1; then
  hp="$work/hport"
  python3 -c '
import http.server, socketserver, sys
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(s):
        s.send_response(200 if s.path == "/api/setup/status" else 404); s.send_header("Content-Length", "2"); s.end_headers(); s.wfile.write(b"{}")
    def log_message(s, *a): pass
srv = socketserver.TCPServer(("127.0.0.1", 0), H); open(sys.argv[1], "w").write(str(srv.server_address[1])); srv.handle_request(); srv.handle_request()
' "$hp" & hpid=$!
  for _ in $(seq 1 100); do [ -s "$hp" ] && break; sleep 0.05; done
  env -i PATH="$work/nonode" UI_PORT="$(cat "$hp")" NOEVIA_RUST_SUPERVISOR=1 bash "$sup" --health; rc=$?
  check "--health passes on a 200 (bash /dev/tcp, no node, no curl)" '[ $rc -eq 0 ]'
  if command -v curl >/dev/null 2>&1; then
    ln -sf "$(command -v curl)" "$work/nonode/curl"
    env -i PATH="$work/nonode" UI_PORT="$(cat "$hp")" NOEVIA_RUST_SUPERVISOR=1 bash "$sup" --health; rc=$?
    check "--health passes on a 200 (curl)" '[ $rc -eq 0 ]'
    rm -f "$work/nonode/curl"
  fi
  kill "$hpid" 2>/dev/null; wait "$hpid" 2>/dev/null
fi

echo "passed $passes, failed $fails"
[ "$fails" -eq 0 ]
