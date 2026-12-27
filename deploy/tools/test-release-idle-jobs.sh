#!/usr/bin/env bash
# release-idle-jobs (#1391): an unreadable Coding job directory must make the release gate refuse,
# not read as "no jobs". Runs the gate against this commit's core/server/jobs.cjs (monorepo layout; or
# NOEVIA_CORE_DIR=<checkout>) on synthetic state roots only, and through release-idle-jobs.sh with a stub
# `docker`. Needs node and git. Nothing is downloaded and no token is read.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"
repo="$(cd -- "$here/../.." && pwd)"
gate="$here/release-idle-jobs.cjs"
work="$(mktemp -d "${TMPDIR:-/tmp}/idle-jobs-test.XXXXXX")"
trap 'chmod -R u+rwx "$work" 2>/dev/null; rm -rf "$work"' EXIT
fail=0; pass=0
check() { # name expected-status expected-line-regex -- command...
  local name="$1" want="$2" re="$3"; shift 4
  local got status
  got="$("$@" 2>"$work/stderr")"; status=$?
  if [[ "$status" == "$want" && "$got" =~ $re ]]; then pass=$((pass + 1)); echo "ok   $name"
  else fail=$((fail + 1)); echo "FAIL $name: status $status (want $want), output '$got'"; sed 's/^/     /' "$work/stderr" | head -5; fi
}

layout="$(sed -n 's/^NOEVIA_LAYOUT=//p' "$repo/release/versions.lock" | tail -1)"
core="${NOEVIA_CORE_DIR:-}"
if [[ -z "$core" ]]; then
  [[ "$layout" == monorepo ]] \
    || { echo "FAIL release/versions.lock is not the monorepo layout: set NOEVIA_CORE_DIR to a noevia-core checkout"; exit 1; }
  core="$repo/core"
fi
# Since core's completeness-report loads the Rust/WebAssembly module when jobs.cjs is required, core needs
# server/wasm/dav-parse.wasm. Build it exactly as build/web.Dockerfile does: the noevia-rs commit pinned in
# server/dav-parse.lock, exported from this repo's history, built with tools/build-dav-parse-wasm.sh (needs cargo
# with the wasm32-unknown-unknown target), module checksum verified. A core that already has the module is used as is.
# sha256sum is GNU; macOS ships shasum (as assemble-release.sh's sha256_of allows for).
sha256_check() { if command -v sha256sum >/dev/null 2>&1; then sha256sum -c -; else shasum -a 256 -c -; fi; }
wasm="$core/server/wasm/dav-parse.wasm"
dplock="$core/server/dav-parse.lock"
if [[ ! -f "$wasm" && -f "$dplock" ]]; then
  rsref="$(sed -n 's/^NOEVIA_RS_REF=//p' "$dplock")"; rssum="$(sed -n 's/^NOEVIA_RS_SHA256=//p' "$dplock")"; wsum="$(sed -n 's/^DAV_PARSE_WASM_SHA256=//p' "$dplock")"; rssub="$(sed -n 's/^NOEVIA_RS_SUBTREE=//p' "$dplock")"
  [[ "$rsref" =~ ^[0-9a-f]{40}$ && "$rssum" =~ ^[0-9a-f]{64}$ && "$wsum" =~ ^[0-9a-f]{64}$ && ( -z "$rssub" || "$rssub" == "rs" ) ]] || { echo "FAIL core server/dav-parse.lock has no usable pins"; exit 1; }
  command -v cargo >/dev/null || { echo "FAIL cargo (with the wasm32-unknown-unknown target) is needed to build dav-parse.wasm"; exit 1; }
  mkdir -p "$work/rs" "$(dirname "$wasm")"
  rs_cargo="${rsref}:${rssub:+${rssub}/}Cargo.toml"; rs_spec="${rsref}${rssub:+:${rssub}}"
  # pipefail: a failed git archive must fail the export, not leave tar's empty success (#3371 review R2).
  # The pinned build script reads its local target/ even when the caller uses a shared Cargo target.
  git -C "$repo" merge-base --is-ancestor "$rsref" HEAD 2>/dev/null \
    && git -C "$repo" cat-file -e "$rs_cargo" 2>/dev/null \
    && ( set -o pipefail; git -C "$repo" archive "$rs_spec" | tar -x -C "$work/rs" ) \
    && CARGO_TARGET_DIR="$work/rs/target" "$work/rs/tools/build-dav-parse-wasm.sh" "$wasm" >/dev/null 2>"$work/wasm-build.log" \
    && echo "$wsum  $wasm" | sha256_check >/dev/null \
    || { echo "FAIL could not build dav-parse.wasm at noevia-rs $rsref (a commit of this repo's history)"; tail -5 "$work/wasm-build.log" 2>/dev/null; exit 1; }
fi
jobs="$core/server/jobs.cjs"
[[ -f "$jobs" ]] || { echo "FAIL no $jobs"; exit 1; }
run() { node "$gate" --state-root "$1" --jobs-module "$jobs" "${@:2}"; }

user=11111111-2222-4333-8444-555555555555
mkroot() { local r="$work/$1"; mkdir -p "$r/users/$user"; echo "$r"; }
# A real job journal, written by core's own job store (synthetic project id).
addjob() { # account-dir: one new (queued) Coding job
  node -e '
    const { createJobs } = require(process.argv[1]);
    process.stdout.write(createJobs({ dir: process.argv[2], kinds: ["code"] }).create({ kind: "code", projectId: "qa-synthetic-project", capabilities: [] }));
  ' "$jobs" "$1"
}

empty="$(mkroot empty)"
check "no jobs directory anywhere is idle" 0 '^jobs_gate=idle accounts=1 asleep=0$' -- run "$empty"

active="$(mkroot active)"
addjob "$active/users/$user" >/dev/null
check "an active (queued) Coding job is busy" 2 '^jobs_gate=busy active=1 asleep=0$' -- run "$active"

# #4711: a question may wait for days. Parked in the journal it holds nothing and a restart leaves it alone; one
# whose program still runs is ended by a restart, so that one stays busy.
# askjob <account-dir> <rows as JSON [[type, data], ...]> [minutes ago]
askjob() {
  node -e '
    const { createJobs } = require(process.argv[1]);
    const at = Date.now() - Number(process.argv[4] || 0) * 60000;
    const store = createJobs({ dir: process.argv[2], kinds: ["code"], now: () => at });
    const id = store.create({ kind: "code", projectId: "qa-synthetic-project", capabilities: [] });
    store.append(id, "job.started", {});
    for (const [type, data] of JSON.parse(process.argv[3])) store.append(id, type, data);
  ' "$jobs" "$1" "$2" "${3:-0}"
}
question() { printf '["approval.requested",{"action":"%s","title":"QA"%s}]' "$1" "${2:-}"; }
sleeping="$(question execute_command ',"asleep":true,"parked":{"id":"qa-card","kind":"asleep"}')"
review="$(question review_change ',"parked":{"id":"qa-card","kind":"review"}')"
yes='["approval.decided",{"decision":"approve","action":"review_change"}]'
idle_case() { local r; r="$(mkroot "$1")"; askjob "$r/users/$user" "$3" "${4:-0}"; check "$2" 0 '^jobs_gate=idle accounts=1 asleep=1$' -- run "$r"; }
busy_case() { local r; r="$(mkroot "$1")"; askjob "$r/users/$user" "$3" "${4:-0}"; check "$2" 2 '^jobs_gate=busy active=1 asleep=0$' -- run "$r"; }
idle_case asleep "a question asleep for nine hours is idle (#4711)" "[$sleeping]" 540
idle_case review "a finished change that waits for its answer is idle" "[$review]" 540
idle_case answered "a finished change, answered and not ended yet, is idle" "[$review,$yes]"
busy_case young "a question asked three minutes ago, its program still there, is busy" "[$(question execute_command)]" 3
busy_case old-version "a question of a version that parks none is busy, however old" "[$(question review_change)]" 540
busy_case unknown-kind "a parked question of an unknown kind is busy" "[$(question execute_command ',"parked":{"id":"qa-card","kind":"dreaming"}')]" 540
busy_case unknown-parked "a parked note that is not one is busy" "[$(question execute_command ',"parked":true')]" 540
busy_case no-id "a parked question without its id is busy" "[$(question execute_command ',"parked":{"kind":"asleep"}')]" 540
busy_case woken "a sleeping question that was answered runs again: busy" "[$sleeping,[\"approval.decided\",{\"decision\":\"approve\",\"action\":\"execute_command\",\"id\":\"qa-card\"}]]"
busy_case other-answer "an answer to another question is busy" "[$review,[\"approval.decided\",{\"decision\":\"deny\",\"action\":\"execute_command\"}]]"
busy_case went-on "a task that went on after the answer is busy" "[$review,$yes,[\"progress\",{\"stage\":\"running\"}]]"
busy_case running "a running task is busy" "[]" 540

both="$(mkroot both)"
askjob "$both/users/$user" "[$sleeping]" 540; askjob "$both/users/$user" "[]"
check "one asleep and one running is busy" 2 '^jobs_gate=busy active=1 asleep=1$' -- run "$both"

# The words the gate knows are the words the code harness writes.
for pair in 'executor.rs PARKED_ASLEEP asleep' 'review_gate.rs PARKED_REVIEW review'; do
  read -r file const word <<<"$pair"
  if grep -qF "const $const: &str = \"$word\";" "$repo/rs/crates/code-harness/src/$file"; then pass=$((pass + 1)); echo "ok   code-harness writes parked.kind $word"
  else fail=$((fail + 1)); echo "FAIL code-harness/src/$file no longer has $const = $word: teach release-idle-jobs.cjs the new word"; fi
done

if [[ "$(id -u)" != 0 ]]; then
  unreadable="$(mkroot unreadable)"
  mkdir -p "$unreadable/users/$user/jobs"; chmod 000 "$unreadable/users/$user/jobs"
  check "an unreadable account jobs directory is busy, not empty (#1391)" 2 '^jobs_gate=busy reason=job-state-unknown$' -- run "$unreadable"
  # The bug this replaces: the lenient list() the earlier cutover gates called reads it as no jobs.
  lenient="$(node -e 'const { createJobs } = require(process.argv[1]); process.stdout.write(String(createJobs({ dir: process.argv[2] }).list({ kind: "code" }).length));' "$jobs" "$unreadable/users/$user")"
  if [[ "$lenient" == 0 ]]; then pass=$((pass + 1)); echo "ok   control: lenient list() reads the same directory as 0 jobs"; else fail=$((fail + 1)); echo "FAIL control: lenient list() gave '$lenient'"; fi
  chmod 700 "$unreadable/users/$user/jobs"

  users_unreadable="$(mkroot users-unreadable)"
  chmod 000 "$users_unreadable/users"
  check "an unreadable users directory is busy" 2 '^jobs_gate=busy reason=users-unreadable$' -- run "$users_unreadable"
  chmod 700 "$users_unreadable/users"
else
  echo "skip unreadable cases: running as root"
fi

symlinked="$(mkroot symlinked)"
mkdir -p "$work/elsewhere"; ln -s "$work/elsewhere" "$symlinked/users/$user/jobs"
check "a symlinked jobs directory is busy" 2 '^jobs_gate=busy reason=job-state-unknown$' -- run "$symlinked"

linked_account="$(mkroot linked-account)"
ln -s "$work/elsewhere" "$linked_account/users/22222222-2222-4333-8444-555555555555"
check "an account entry that is a symlink is busy" 2 '^jobs_gate=busy reason=account-not-a-directory$' -- run "$linked_account"

# #2922: an account directory whose name is not valid UTF-8 is unknown state, never "no jobs".
badname="$(mkroot badname)"
node -e 'const fs = require("fs"); fs.mkdirSync(Buffer.concat([Buffer.from(process.argv[1] + "/users/"), Buffer.from([0xff, 0xfe, 0x41])]));' "$badname"
check "an account directory with a non-UTF-8 name is busy, not idle (#2922)" 2 '^jobs_gate=busy reason=account-not-a-directory$' -- run "$badname"

corrupt="$(mkroot corrupt)"
mkdir -p "$corrupt/users/$user/jobs"; : > "$corrupt/users/$user/jobs/33333333-2222-4333-8444-555555555555.jsonl"
check "an empty job journal is busy" 2 '^jobs_gate=busy reason=job-state-unknown$' -- run "$corrupt"

many="$(mkroot many)"; mkdir -p "$many/users/44444444-2222-4333-8444-555555555555"
check "more accounts than the cap is busy" 2 '^jobs_gate=busy reason=too-many-accounts$' -- run "$many" --cap 1

check "a missing state root is busy" 2 '^jobs_gate=busy reason=state-root-unreadable$' -- run "$work/no-such-root"

# A job store that predates strict mode would read unknown state as empty: the gate refuses to run.
cat > "$work/lenient-jobs.cjs" <<'JS'
module.exports.createJobs = () => ({ list: () => [] });
JS
check "a job store without strict mode cannot pass the gate" 3 '^jobs_gate=error reason=job-store-not-strict$' -- node "$gate" --state-root "$empty" --jobs-module "$work/lenient-jobs.cjs"
check "no job store cannot pass the gate" 3 '^jobs_gate=error reason=no-job-store$' -- node "$gate" --state-root "$empty" --jobs-module "$work/missing.cjs"

# Through the wrapper: a stub docker runs the piped script with node and the synthetic root.
mkdir -p "$work/bin"
cat > "$work/bin/docker" <<SHIM
#!/usr/bin/env bash
[ "\$1" = exec ] || exit 1
shift; [ "\$1" = -i ] && shift; [ "\$1" = cowork-web-1 ] || exit 125
[ -n "\${STUB_HANG:-}" ] && exec sleep 5
node - --state-root "\$STUB_ROOT" --jobs-module "$jobs"
SHIM
chmod +x "$work/bin/docker"
# The wrapper calls timeout(1) (coreutils; on CI). Without it (a Mac) a pass-through stands in.
if ! command -v timeout >/dev/null; then printf '#!/usr/bin/env bash\nshift; exec "$@"\n' > "$work/bin/timeout"; chmod +x "$work/bin/timeout"; fi
check "wrapper: idle passes" 0 '^jobs_gate=idle' -- env PATH="$work/bin:$PATH" STUB_ROOT="$empty" bash "$here/release-idle-jobs.sh"
check "wrapper: busy refuses" 2 '^jobs_gate=busy' -- env PATH="$work/bin:$PATH" STUB_ROOT="$symlinked" bash "$here/release-idle-jobs.sh"
check "wrapper: a docker failure is an error, never idle" 3 '^jobs_gate=error reason=exec-failed$' -- env PATH="$work/bin:$PATH" STUB_ROOT="$empty" bash "$here/release-idle-jobs.sh" --container no-such

# A hung docker exec refuses (timeout's 124 is mapped to 3); a fake `timeout` keeps the test fast.
mkdir -p "$work/hangbin"; cp "$work/bin/docker" "$work/hangbin/docker"
cat > "$work/hangbin/timeout" <<'SHIM'
#!/usr/bin/env bash
[ "$1" = 60 ] || exit 99
shift; "$@" & pid=$!; ( sleep 1; kill "$pid" 2>/dev/null ) & w=$!
wait "$pid"; s=$?; kill "$w" 2>/dev/null
[ "$s" -ge 128 ] && exit 124; exit "$s"
SHIM
chmod +x "$work/hangbin/timeout"
check "wrapper: a hung docker exec is refused after the timeout" 3 '^jobs_gate=error reason=timeout$' -- env PATH="$work/hangbin:$PATH" STUB_ROOT="$empty" STUB_HANG=1 bash "$here/release-idle-jobs.sh"

echo "release-idle-jobs: $pass passed, $fail failed"
[[ "$fail" == 0 ]]
