#!/usr/bin/env bash
# Stubs docker and notify with PATH shims; runs on macOS bash 3.2 and Linux.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"
script="$here/sidecar-restart-alert.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/sidecar-alert-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/fix"
fix="$work/fix"; state="$work/state.tsv"; sent="$work/sent.log"
cat > "$work/bin/docker" <<SHIM
#!/usr/bin/env bash
[ -f "$fix/fail" ] && exit 1
case "\$1" in
  ps) cat "$fix/names" ;;
  inspect) name="\${!#}"; [ -f "$fix/\$name" ] || exit 1; cat "$fix/\$name" ;;
  logs) echo "log a"; echo "log b"; echo "log c" ;;
esac
SHIM
cat > "$work/bin/notify" <<SHIM
#!/usr/bin/env bash
{ printf 'CALL|'; printf '%s|' "\$@" | tr '\\n' ' '; echo; } >> "$sent"
SHIM
chmod +x "$work/bin/docker" "$work/bin/notify"
export PATH="$work/bin:$PATH"
t=$'\t'
set_c() { # name id started count exit
  printf '/%s\t%s\t%s\t%s\timg:1\t%s\t%s' "$1" "$2" "$3" "$4" "${5:-0}" "${6:-running}" > "$fix/$1"
}
fails=0; passes=0
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; fi; }
count() { [ -f "$sent" ] && grep -c '^CALL|' "$sent" || echo 0; }
run() { bash "$script" --state "$state" "$@"; }

printf 'cowork-web-1\ncowork-diary-1\nother-thing\n' > "$fix/names"
set_c cowork-web-1 aaa 2026-09-24T01:00:00Z 0
set_c cowork-diary-1 bbb 2026-09-24T01:00:00Z 0
run; rc=$?
check "first run exits 0" '[ $rc -eq 0 ]'
check "first run silent" '[ "$(count)" -eq 0 ]'
check "first run writes state for prefixed containers only" '[ "$(grep -c . "$state")" -eq 2 ]'
run
check "unchanged run silent" '[ "$(count)" -eq 0 ]'

set_c cowork-diary-1 bbb 2026-09-24T08:10:13Z 0
run
check "StartedAt change alerts once" '[ "$(count)" -eq 1 ] && grep -q "cowork-diary-1 restarted" "$sent"'
check "graceful restart is warning" 'grep -q "|-i|warning|" "$sent"'
check "details carry old->new and logs" 'grep -q "01:00:00Z -> 2026-09-24T08:10:13Z" "$sent" && grep -q "log c" "$sent"'
run
check "same change not re-alerted" '[ "$(count)" -eq 1 ]'

set_c cowork-web-1 aaa 2026-09-24T09:00:00Z 1 137
run
check "RestartCount growth is alert level" '[ "$(count)" -eq 2 ] && tail -1 "$sent" | grep -q "|-i|alert|"'

set_c cowork-web-1 ccc 2026-09-24T10:00:00Z 0
run --ack
check "--ack silences" '[ "$(count)" -eq 2 ] && grep -q ccc "$state"'
run
check "after ack no alert" '[ "$(count)" -eq 2 ]'

set_c cowork-web-1 ddd 2026-09-24T11:00:00Z 0
run --dry-run > "$work/dry.out"
check "--dry-run prints, does not notify or move state" '[ "$(count)" -eq 2 ] && grep -q "cowork-web-1 restarted" "$work/dry.out" && grep -q ccc "$state"'
run --ack

printf 'cowork-web-1\n' > "$fix/names"
run
check "gone container alerts" '[ "$(count)" -eq 3 ] && tail -1 "$sent" | grep -q "cowork-diary-1 gone"'
run
check "gone alerted once" '[ "$(count)" -eq 3 ]'

printf 'cowork-web-1\ncowork-new-1\n' > "$fix/names"
set_c cowork-new-1 eee 2026-09-24T12:00:00Z 0
run 2>/dev/null
check "new container is info only" '[ "$(count)" -eq 3 ] && grep -q cowork-new-1 "$state"'

set_c cowork-new-1 eee 2026-09-24T12:00:00Z 0 137 exited
run
check "running -> exited alerts once" '[ "$(count)" -eq 4 ] && tail -1 "$sent" | grep -q "cowork-new-1 stopped" && tail -1 "$sent" | grep -q "|-i|alert|"'
run
check "stopped container not re-alerted" '[ "$(count)" -eq 4 ]'

touch "$fix/fail"
cp "$state" "$work/before"
run 2>/dev/null; rc=$?
check "docker failure exits non-zero, state untouched" '[ $rc -ne 0 ] && cmp -s "$state" "$work/before"'

# One-shot services: expected restarts are silent, crash loops are not.
rm -f "$fix/fail"
printf 'cowork-code-verify-1\n' > "$fix/names"
set_c cowork-code-verify-1 vvv 2026-09-24T13:00:00Z 3
run --ack; base=$(count)
set_c cowork-code-verify-1 vvv 2026-09-24T13:05:00Z 4
run
check "one-shot clean restart is silent" '[ "$(count)" -eq "$base" ] && grep -q 13:05:00Z "$state"'
set_c cowork-code-verify-1 vvv 2026-09-24T13:10:00Z 9 0
run
check "one-shot burst within limit is silent" '[ "$(count)" -eq "$base" ]'
set_c cowork-code-verify-1 vvv 2026-09-24T13:15:00Z 30 0
run
check "one-shot burst above limit alerts" '[ "$(count)" -eq $((base+1)) ] && tail -1 "$sent" | grep -q "|-i|alert|"'
set_c cowork-code-verify-1 vvv 2026-09-24T13:20:00Z 31 1
run
check "one-shot non-zero exit alerts" '[ "$(count)" -eq $((base+2)) ]'
set_c cowork-code-verify-1 www 2026-09-24T13:25:00Z 0 0
run
check "one-shot replaced container alerts" '[ "$(count)" -eq $((base+3)) ]'
set_c cowork-code-verify-1 www 2026-09-24T13:30:00Z 1
NOEVIA_ONESHOT_SERVICES= run
check "disabled allowlist alerts again" '[ "$(count)" -ge $((base+4)) ]'


runq() { run --prefix qa- "$@"; }  # #2915 tests: a neutral prefix
# #2915 item 1: --oneshot-max and the counters are decimal (a leading zero is not octal, 08/09 are no error).
printf 'qa-code-verify-1\n' > "$fix/names"
rm -f "$state"
set_c qa-code-verify-1 xxx 2026-09-25T01:00:00Z 0
runq --ack; base=$(count)
set_c qa-code-verify-1 xxx 2026-09-25T01:05:00Z 10
runq --oneshot-max 010 2>"$work/err"
check "--oneshot-max 010 allows 10 restarts (decimal, not 8)" '[ "$(count)" -eq "$base" ] && [ ! -s "$work/err" ]'
set_c qa-code-verify-1 xxx 2026-09-25T01:10:00Z 15
runq --oneshot-max 08 2>"$work/err"
check "--oneshot-max 08 is 8: a clean burst of 5 stays silent, no shell error" '[ "$(count)" -eq "$base" ] && [ ! -s "$work/err" ]'
set_c qa-code-verify-1 xxx 2026-09-25T01:15:00Z 24
runq --oneshot-max 08 2>"$work/err"
check "--oneshot-max 08: a burst of 9 alerts" '[ "$(count)" -eq $((base+1)) ] && [ ! -s "$work/err" ]'
runq --oneshot-max 0x8 >/dev/null 2>&1; rc=$?
check "--oneshot-max 0x8 is a usage error" '[ $rc -eq 64 ]'
base=$(count)
awk -v FS='\t' -v OFS='\t' '{$4="08"; print}' "$state" > "$state.e" && mv "$state.e" "$state"
set_c qa-code-verify-1 xxx 2026-09-25T01:20:00Z 9
runq 2>"$work/err"
check "a hand-edited RestartCount 08 in the state is 8: one clean restart is silent, no shell error" '[ "$(count)" -eq "$base" ] && [ ! -s "$work/err" ]'

# #2915 item 1: the remote fail counter in <state>.remote is decimal too.
cat > "$work/remote-stub.sh" <<'STUB'
remote_load_env() { :; }
remote_services() { printf 'decision\n'; }
remote_probe() { echo 'unreachable|no answer within 3s'; }
remote_machine() { echo qa-machine; }
remote_legacy_name() { :; }
STUB
printf 'decision\tunreachable\t08\t0\n' > "$state.remote"
base=$(count)
REMOTE_SERVICES_SCRIPT="$work/remote-stub.sh" NOEVIA_REMOTE_SERVICES=decision runq 2>"$work/err"
check "remote fail counter 08 reads as 8: the 9th failure alerts once, no shell error" '[ "$(count)" -eq $((base+1)) ] && tail -1 "$sent" | grep -q "decision down on qa-machine" && grep -q "after 9 consecutive" "$sent" && [ ! -s "$work/err" ] && grep -q "^decision${t}unreachable${t}9${t}1$" "$state.remote"'
rm -f "$state.remote"

# #2915 item 2: an empty inspect field (here Config.Image) does not move the later fields.
printf 'qa-blank-1\n' > "$fix/names"
rm -f "$state"
printf '/qa-blank-1\tbbb1\t2026-09-25T02:00:00Z\t0\t\t0\trunning' > "$fix/qa-blank-1"
runq --ack; base=$(count)
printf '/qa-blank-1\tbbb1\t2026-09-25T02:00:00Z\t0\t\t137\texited' > "$fix/qa-blank-1"
runq
check "empty Config.Image: running -> exited still alerts as stopped with its exit code" '[ "$(count)" -eq $((base+1)) ] && tail -1 "$sent" | grep -q "qa-blank-1 stopped" && tail -1 "$sent" | grep -q "exit code 137"'
printf '/qa-blank-1\tbbb1\t2026-09-25T02:30:00Z\t0\t\t0\trunning' > "$fix/qa-blank-1"
runq
check "empty Config.Image: a graceful restart (exit 0) is a warning, not an alert" '[ "$(count)" -eq $((base+2)) ] && tail -1 "$sent" | grep -q "|-i|warning|" && tail -1 "$sent" | grep -q "exit code 0; status running"'

# #2915 item 3: changing --prefix does not report the old prefix's containers as gone.
printf 'qa-old-web-1\nqa-new-web-1\n' > "$fix/names"
set_c qa-old-web-1 aaa 2026-09-25T03:00:00Z 0
set_c qa-new-web-1 nnn 2026-09-25T03:00:00Z 0
rm -f "$state"; run --prefix qa-old-; base=$(count)
run --prefix qa-new- 2>/dev/null
check "after a --prefix change no old-prefix container is reported gone" '[ "$(count)" -eq "$base" ] && ! grep -q "qa-old-web-1 gone" "$sent"'
run --prefix qa-new-
check "the new prefix's state holds only its own containers" '[ "$(count)" -eq "$base" ] && ! grep -q "^qa-old-web-1" "$state" && grep -q "^qa-new-web-1" "$state"'

# #3530: a typo in --prefix or an invalid --prefix refuses with exit 2 and preserves the old state.
cp "$state" "$work/before-typo"
base=$(count)
run --prefix qa-typo- 2>"$work/err"; rc=$?
check "#3530: mistyped --prefix exits 2, explains why, sends no alert, and preserves state" '[ $rc -eq 2 ] && grep -q "qa-typo-" "$work/err" && grep -q "refusing to drop old state" "$work/err" && [ "$(count)" -eq "$base" ] && cmp -s "$state" "$work/before-typo"'

run --prefix "" 2>"$work/err"; rc=$?
check "#3530: empty --prefix exits 2 with error and preserves state" '[ $rc -eq 2 ] && grep -q "invalid --prefix" "$work/err" && cmp -s "$state" "$work/before-typo"'

run --prefix "qa bad*" 2>"$work/err"; rc=$?
check "#3530: malformed --prefix exits 2 with error and preserves state" '[ $rc -eq 2 ] && grep -q "invalid --prefix" "$work/err" && cmp -s "$state" "$work/before-typo"'

# #3530: when all containers of the SAME prefix genuinely vanish, it still alerts gone (not treated as typo).
printf 'other-unrelated-1\n' > "$fix/names"
run --prefix qa-new- 2>"$work/err"; rc=$?
check "#3530: all containers of matching prefix vanishing still exits 0 and alerts gone" '[ $rc -eq 0 ] && [ "$(count)" -eq $((base+1)) ] && tail -1 "$sent" | grep -q "qa-new-web-1 gone"'

echo "$passes passed, $fails failed"
[ "$fails" -eq 0 ]
