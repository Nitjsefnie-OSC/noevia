#!/usr/bin/env bash
# Self-test for memcap.sh and proc-watchdog.py. Never allocates more than ~600 MB; run on the build host (Linux).
#   tools/buildhost/test-buildhost.sh
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
tmp=$(mktemp -d); pids=()
cleanup() { for p in "${pids[@]:-}"; do [ -n "$p" ] && kill -9 "$p" 2>/dev/null; done; rm -rf "$tmp"; }
trap cleanup EXIT
fail=0; pass=0; ok() { echo "PASS $*"; pass=$((pass+1)); }; bad() { echo "FAIL $*"; fail=$((fail+1)); }
HOG='import sys,time; n=int(sys.argv[1])*1024*1024; b=bytearray(n)
for i in range(0,n,4096): b[i]=1
time.sleep(120)'
SMALL='import sys; n=int(sys.argv[1])*1024*1024; b=bytearray(n)
for i in range(0,n,4096): b[i]=1'

# ---- memcap ----
PCRUN_MEM_MAX=300M "$here/memcap.sh" python3 -c "$SMALL" 600 2>"$tmp/e1"; rc=$?
{ [ $rc = 137 ] || [ $rc = 1 ]; } && ok "memcap: 600 MB allocator dies under a 300M cap (rc=$rc; $(head -1 "$tmp/e1"))" || bad "memcap: allocator not stopped rc=$rc"
PCRUN_MEM_MAX=300M "$here/memcap.sh" python3 -c "$SMALL" 50 2>/dev/null; rc=$?
[ $rc = 0 ] && ok "memcap: 50 MB allocator passes under a 300M cap" || bad "memcap: small job failed rc=$rc"
PCRUN_MEM_MAX=0 "$here/memcap.sh" true 2>/dev/null && ok "memcap: PCRUN_MEM_MAX=0 disables" || bad "memcap: disable"
"$here/memcap.sh" --max junk true 2>/dev/null; [ $? = 2 ] && ok "memcap: bad size rejected" || bad "memcap: bad size"
MEMCAP_FORCE_FALLBACK=1 PCRUN_MEM_MAX=300M PCRUN_VMEM_FACTOR=3 "$here/memcap.sh" python3 -c "$SMALL" 2000 2>"$tmp/e2"; rc=$?
[ $rc != 0 ] && grep -q FALLBACK "$tmp/e2" && ok "memcap: fallback (address-space) stops a 2 GB allocation (rc=$rc)" || bad "memcap: fallback rc=$rc"

# ---- memcap PCRUN_ID unit-name handling (stubbed systemd-run) ----
mkdir -p "$tmp/bin"
cat >"$tmp/bin/systemd-run" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"$STUB_LOG"
exit 0
STUB
chmod +x "$tmp/bin/systemd-run"

: >"$tmp/stub1.log"
STUB_LOG="$tmp/stub1.log" PATH="$tmp/bin:$PATH" PCRUN_ID="20261227T010203-42" PCRUN_MEM_MAX=300M "$here/memcap.sh" echo hello 2>"$tmp/e3"; rc=$?
probe_line="$(sed -n '1p' "$tmp/stub1.log")"
exec_line="$(sed -n '2p' "$tmp/stub1.log")"
if [ $rc = 0 ] \
   && [[ "$probe_line" != *"--unit="* ]] \
   && [[ "$exec_line" == *"--collect"* ]] \
   && [[ "$exec_line" == *"--unit=pcrun-20261227T010203-42"* ]] \
   && grep -q "pcrun-20261227T010203-42.scope" "$tmp/e3"; then
  ok "memcap: PCRUN_ID sets --collect and --unit=pcrun-<id> on exec only (not probe)"
else
  bad "memcap: PCRUN_ID unit handling (rc=$rc probe='$probe_line' exec='$exec_line' err='$(cat "$tmp/e3")')"
fi

: >"$tmp/stub_scope.log"
STUB_LOG="$tmp/stub_scope.log" PATH="$tmp/bin:$PATH" PCRUN_ID="foo.scope" PCRUN_MEM_MAX=300M "$here/memcap.sh" echo hello 2>"$tmp/e3b"; rc=$?
exec_scope="$(sed -n '2p' "$tmp/stub_scope.log")"
if [ $rc = 0 ] \
   && [[ "$exec_scope" == *"--unit=pcrun-foo"* ]] \
   && [[ "$exec_scope" != *"--unit=pcrun-foo.scope"* ]] \
   && grep -q "pcrun-foo.scope" "$tmp/e3b" \
   && ! grep -q "pcrun-foo.scope.scope" "$tmp/e3b"; then
  ok "memcap: trailing .scope in PCRUN_ID is not double-suffixed"
else
  bad "memcap: .scope suffix handling (rc=$rc exec='$exec_scope' err='$(cat "$tmp/e3b")')"
fi

: >"$tmp/stub2.log"
STUB_LOG="$tmp/stub2.log" PATH="$tmp/bin:$PATH" PCRUN_ID="" PCRUN_MEM_MAX=300M "$here/memcap.sh" echo hello 2>"$tmp/e4"; rc=$?
if [ $rc = 0 ] && ! grep -q -- '--unit=' "$tmp/stub2.log"; then
  ok "memcap: unset PCRUN_ID omits --unit="
else
  bad "memcap: unset PCRUN_ID (rc=$rc log='$(cat "$tmp/stub2.log")')"
fi

PCRUN_ID="bad/id space" PCRUN_MEM_MAX=300M "$here/memcap.sh" true 2>"$tmp/e5"; rc=$?
if [ $rc = 2 ] && grep -q "bad PCRUN_ID" "$tmp/e5"; then
  ok "memcap: invalid PCRUN_ID rejected (rc=2)"
else
  bad "memcap: invalid PCRUN_ID (rc=$rc err='$(cat "$tmp/e5")')"
fi

# ---- watchdog ----
# Always set WATCHDOG_CMD_FILTER to a unique per-run marker so tests never touch unrelated live processes.
tag="d33wt-$$"
export WATCHDOG_LOGDIR=$tmp/wd THRESH_MB=200 WINDOW_S=2 WATCHDOG_MATCH_EXTRA="${tag}-hog" WATCHDOG_CMD_FILTER="${tag}-hog" WATCHDOG_LABEL="Test watchdog"
python3 -c "$HOG" 300 "${tag}-hog" & big=$!; pids+=($big)
python3 -c "$HOG" 50 "${tag}-hog" & small=$!; pids+=($small)
bash -c 'exec -a llama-server python3 -c "$0" 300 "$1"' "$HOG" "${tag}-hog" & llama=$!; pids+=($llama)
sleep 2
python3 "$here/proc-watchdog.py" --dry >"$tmp/dry.out"
kill -0 $big 2>/dev/null && grep -q "DRY would kill pid=$big " "$tmp/dry.out" && [ ! -s "$tmp/wd/inbox-outbox.txt" ] && ok "watchdog --dry reports pid $big, kills nothing, queues nothing" || bad "watchdog --dry ($(cat "$tmp/dry.out"))"
python3 "$here/proc-watchdog.py"
sleep 0.5
kill -0 $big 2>/dev/null && bad "watchdog: 300 MB hog (over 200 MB) still alive" || ok "watchdog: 300 MB hog killed after the confirmation window"
kill -0 $small 2>/dev/null && ok "watchdog: 50 MB process (under threshold) untouched" || bad "watchdog: killed an under-threshold process"
kill -0 $llama 2>/dev/null && ok "watchdog: llama-named 300 MB process never killed" || bad "watchdog: killed the llama-named process"
grep -E "KILLED pid=$big rss=0\.[0-9]GB cwd=.* cmd='python3" "$tmp/wd/watchdog.log" >/dev/null && ok "watchdog.log has pid, RSS, cwd, cmd" || bad "watchdog.log: $(cat "$tmp/wd/watchdog.log")"
[ "$(wc -l <"$tmp/wd/inbox-outbox.txt")" = 1 ] && grep -q "Test watchdog -> Overseer: killed python3 [0-9]* GB cwd " "$tmp/wd/inbox-outbox.txt" && ok "exactly one inbox line queued: $(cat "$tmp/wd/inbox-outbox.txt")" || bad "inbox line: $(cat "$tmp/wd/inbox-outbox.txt" 2>&1)"
python3 "$here/proc-watchdog.py"; [ "$(wc -l <"$tmp/wd/inbox-outbox.txt")" = 1 ] && ok "second run adds nothing" || bad "second run queued again"

# ---- watchdog: WATCHDOG_CMD_FILTER isolates unrelated processes over threshold ----
mkdir -p "$tmp/wd-filter"
python3 -c "$HOG" 260 "${tag}-unmatched" & unf=$!; pids+=($unf)
sleep 2
WATCHDOG_LOGDIR="$tmp/wd-filter" WATCHDOG_CGROUP_ROOT="$tmp/no-cg" THRESH_MB=200 GROUP_THRESH_MB=180 \
  WINDOW_S=0 WATCHDOG_MATCH_EXTRA="${tag}-unmatched" WATCHDOG_CMD_FILTER="${tag}-never-matches" \
  python3 "$here/proc-watchdog.py" --once
sleep 0.5
kill -0 "$unf" 2>/dev/null && [ ! -s "$tmp/wd-filter/watchdog.log" ] \
  && ok "watchdog: WATCHDOG_CMD_FILTER ignores unmatched process over threshold" \
  || bad "watchdog: WATCHDOG_CMD_FILTER killed unmatched process"
kill -9 "$unf" 2>/dev/null; wait "$unf" 2>/dev/null || true

# ---- watchdog: compiler process candidate ----
mkdir -p "$tmp/wd-rustc" "$tmp/bin"
ln -sf "$(command -v python3)" "$tmp/bin/rustc"
"$tmp/bin/rustc" -c "$HOG" 260 "${tag}-rustc" & rustc_pid=$!; pids+=($rustc_pid)
sleep 2
WATCHDOG_LOGDIR="$tmp/wd-rustc" THRESH_MB=200 GROUP_THRESH_MB=24576 WINDOW_S=0 WATCHDOG_MATCH_EXTRA="" \
  WATCHDOG_CMD_FILTER="${tag}-rustc" python3 "$here/proc-watchdog.py" --dry --once >"$tmp/rustc.out"
grep -q "DRY would kill pid=$rustc_pid " "$tmp/rustc.out" \
  && ok "watchdog: flags rustc process over threshold" \
  || bad "watchdog: rustc not flagged ($(cat "$tmp/rustc.out"))"
kill -9 "$rustc_pid" 2>/dev/null; wait "$rustc_pid" 2>/dev/null || true

# ---- watchdog: multi-process cwd group check ----
mkdir -p "$tmp/wd-grp" "$tmp/grp-cwd"
(cd "$tmp/grp-cwd" && exec python3 -c "$HOG" 130 "${tag}-grp") & g1=$!; pids+=($g1)
(cd "$tmp/grp-cwd" && exec python3 -c "$HOG" 130 "${tag}-grp") & g2=$!; pids+=($g2)
sleep 2
WATCHDOG_LOGDIR="$tmp/wd-grp" WATCHDOG_CGROUP_ROOT="$tmp/no-cg" THRESH_MB=200 GROUP_THRESH_MB=180 \
  WINDOW_S=1 WATCHDOG_MATCH_EXTRA="${tag}-grp" WATCHDOG_CMD_FILTER="${tag}-grp" WATCHDOG_LABEL="Test watchdog" \
  python3 "$here/proc-watchdog.py"
sleep 0.5
if ! kill -0 "$g1" 2>/dev/null && ! kill -0 "$g2" 2>/dev/null \
   && grep -q "GROUP KILLED cwd=$tmp/grp-cwd" "$tmp/wd-grp/watchdog.log" \
   && [ "$(wc -l <"$tmp/wd-grp/inbox-outbox.txt")" = 1 ]; then
  ok "watchdog: cwd group kills two 130 MB workers (260 MB > 180 MB)"
else
  bad "watchdog: cwd group (g1=$(kill -0 "$g1" 2>/dev/null && echo alive || echo dead) g2=$(kill -0 "$g2" 2>/dev/null && echo alive || echo dead) log='$(cat "$tmp/wd-grp/watchdog.log" 2>&1)')"
fi

# ---- watchdog: Loop 1 single-PID runaway does NOT kill innocent 50 MB sibling in same cwd ----
mkdir -p "$tmp/wd-sib" "$tmp/sib-cwd"
(cd "$tmp/sib-cwd" && exec python3 -c "$HOG" 250 "${tag}-sib-runaway") & s_big=$!; pids+=($s_big)
(cd "$tmp/sib-cwd" && exec python3 -c "$HOG" 50 "${tag}-sib-small") & s_small=$!; pids+=($s_small)
sleep 2
WATCHDOG_LOGDIR="$tmp/wd-sib" WATCHDOG_CGROUP_ROOT="$tmp/no-cg" THRESH_MB=200 GROUP_THRESH_MB=180 \
  WINDOW_S=1 WATCHDOG_MATCH_EXTRA="${tag}-sib-(runaway|small)" WATCHDOG_CMD_FILTER="${tag}-sib-(runaway|small)" WATCHDOG_LABEL="Test watchdog" \
  python3 "$here/proc-watchdog.py"
sleep 0.5
if ! kill -0 "$s_big" 2>/dev/null && kill -0 "$s_small" 2>/dev/null \
   && ! grep -q "GROUP KILLED" "$tmp/wd-sib/watchdog.log" \
   && [ "$(wc -l <"$tmp/wd-sib/inbox-outbox.txt")" = 1 ]; then
  ok "watchdog: single-PID kill spares innocent 50 MB sibling in same cwd"
else
  bad "watchdog: sibling spared (big=$(kill -0 "$s_big" 2>/dev/null && echo alive || echo dead) small=$(kill -0 "$s_small" 2>/dev/null && echo alive || echo dead) log='$(cat "$tmp/wd-sib/watchdog.log" 2>&1)')"
fi
kill -9 "$s_small" 2>/dev/null; wait "$s_small" 2>/dev/null || true

# ---- watchdog: pcrun-*.scope cgroup checks (anon vs page cache, timeout wrapper, protected service) ----
# Both pcrun-cache.scope and pcrun-prot.scope place 2 candidates (>180 MB combined) in the same cwd so
# any by_cwd bypass of scope protections would falsely kill them. Put llama-server FIRST in cgroup.procs
# to verify scoped_pids still collects all later members.
mkdir -p "$tmp/wd-cg" "$tmp/cg/pcrun-runaway.scope" "$tmp/cg/pcrun-cache.scope" "$tmp/cg/pcrun-prot.scope" \
  "$tmp/cache-cwd" "$tmp/prot-cwd"
python3 -c "$HOG" 40 "${tag}-cg-runaway" & cr=$!; pids+=($cr)
bash -c 'exec -a timeout python3 -c "$0" 20 "$1"' "$HOG" "${tag}-cg-wrapper" & cw=$!; pids+=($cw)
(cd "$tmp/cache-cwd" && exec python3 -c "$HOG" 100 "${tag}-cg-cache") & cc1=$!; pids+=($cc1)
(cd "$tmp/cache-cwd" && exec python3 -c "$HOG" 100 "${tag}-cg-cache") & cc2=$!; pids+=($cc2)
bash -c 'exec -a llama-server python3 -c "$0" 20 "$1"' "$HOG" "${tag}-cg-llama" & cp_llama=$!; pids+=($cp_llama)
(cd "$tmp/prot-cwd" && exec python3 -c "$HOG" 100 "${tag}-cg-prot") & cp_cand1=$!; pids+=($cp_cand1)
(cd "$tmp/prot-cwd" && exec python3 -c "$HOG" 100 "${tag}-cg-prot") & cp_cand2=$!; pids+=($cp_cand2)
sleep 1.5
printf '%s\n%s\n' "$cr" "$cw" >"$tmp/cg/pcrun-runaway.scope/cgroup.procs"
printf 'anon %d\nfile %d\n' $((250*1024*1024)) $((10*1024*1024)) >"$tmp/cg/pcrun-runaway.scope/memory.stat"
printf '%s\n%s\n' "$cc1" "$cc2" >"$tmp/cg/pcrun-cache.scope/cgroup.procs"
printf 'anon %d\nfile %d\n' $((20*1024*1024)) $((500*1024*1024)) >"$tmp/cg/pcrun-cache.scope/memory.stat"
printf '%s\n%s\n%s\n' "$cp_llama" "$cp_cand1" "$cp_cand2" >"$tmp/cg/pcrun-prot.scope/cgroup.procs"
printf 'anon %d\nfile %d\n' $((250*1024*1024)) $((10*1024*1024)) >"$tmp/cg/pcrun-prot.scope/memory.stat"
WATCHDOG_LOGDIR="$tmp/wd-cg" WATCHDOG_CGROUP_ROOT="$tmp/cg" THRESH_MB=500 GROUP_THRESH_MB=180 \
  WINDOW_S=0 WATCHDOG_MATCH_EXTRA="${tag}-cg-.*" WATCHDOG_CMD_FILTER="${tag}-cg-.*" WATCHDOG_LABEL="Test watchdog" \
  python3 "$here/proc-watchdog.py" --once
sleep 0.5
if ! kill -0 "$cr" 2>/dev/null && kill -0 "$cw" 2>/dev/null \
   && grep -q "GROUP KILLED scope=pcrun-runaway.scope" "$tmp/wd-cg/watchdog.log"; then
  ok "watchdog: pcrun scope kills candidate even with timeout wrapper present"
else
  bad "watchdog: pcrun-runaway.scope (cr=$(kill -0 "$cr" 2>/dev/null && echo alive || echo dead) cw=$(kill -0 "$cw" 2>/dev/null && echo alive || echo dead) log='$(cat "$tmp/wd-cg/watchdog.log" 2>&1)')"
fi
kill -0 "$cc1" 2>/dev/null && kill -0 "$cc2" 2>/dev/null \
  && ok "watchdog: page-cache-only scope with 2 candidates (>180 MB cwd sum) untouched" \
  || bad "watchdog: killed page-cache-only scope via by_cwd bypass"
kill -0 "$cp_cand1" 2>/dev/null && kill -0 "$cp_cand2" 2>/dev/null && kill -0 "$cp_llama" 2>/dev/null \
  && ok "watchdog: scope containing llama-server with 2 candidates (>180 MB cwd sum) untouched" \
  || bad "watchdog: touched protected scope via by_cwd bypass"

# ---- watchdog: shared /tmp cwd is excluded from by_cwd ----
mkdir -p "$tmp/wd-tmp"
(cd /tmp && exec python3 -c "$HOG" 100 "${tag}-tmp-shared") & t1=$!; pids+=($t1)
(cd /tmp && exec python3 -c "$HOG" 100 "${tag}-tmp-shared") & t2=$!; pids+=($t2)
sleep 1.5
WATCHDOG_LOGDIR="$tmp/wd-tmp" WATCHDOG_CGROUP_ROOT="$tmp/no-cg" THRESH_MB=500 GROUP_THRESH_MB=180 \
  WINDOW_S=0 WATCHDOG_MATCH_EXTRA="${tag}-tmp-shared" WATCHDOG_CMD_FILTER="${tag}-tmp-shared" WATCHDOG_LABEL="Test watchdog" \
  python3 "$here/proc-watchdog.py" --once
sleep 0.5
kill -0 "$t1" 2>/dev/null && kill -0 "$t2" 2>/dev/null \
  && ok "watchdog: shared /tmp cwd excluded from by_cwd group kill" \
  || bad "watchdog: killed processes sharing /tmp cwd"

echo "TOTAL: $pass passed, $fail failed"
[ $fail = 0 ] && echo "ALL PASS" || { echo "SOME FAILED"; exit 1; }
