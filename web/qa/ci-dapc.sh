#!/usr/bin/env bash
# Run this repo's CI (.github/workflows/ci.yml job "client", and with --browser the qa-browser.yml job) on Buildhost, the
# owner's desktop build host, through pcrun on MS02. GitHub Actions is not used. See docs/qa/ci-dapc.md.
#
#   qa/ci-dapc.sh <git-ref-or-branch> [--browser]
#
# The ref is fetched from GitHub (private repo, read-only token file on MODELHOST), laid out in the same noevia-shaped
# workspace the workflow builds, and the steps run on Buildhost. Prints a PASS/FAIL/SKIP table; the full log goes to
# scratch-v2-qa/ci-buildhost/<ref>-<timestamp>.log. Exit: 0 all passed, 1 a step failed, 2 usage/setup error,
# 75 Buildhost refused (PC off, paused or low on memory): wait, or use n5run; this script never falls back to GitHub.
set -uo pipefail

usage() { sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
ref=""; browser=0
for a in "$@"; do
  case "$a" in
    --browser) browser=1 ;;
    -h|--help) usage ;;
    -*) echo "ci-dapc: unknown option $a" >&2; usage ;;
    *) [ -z "$ref" ] && ref=$a || { echo "ci-dapc: only one ref" >&2; usage; } ;;
  esac
done
[ -n "$ref" ] || usage
[[ "$ref" =~ ^[A-Za-z0-9][A-Za-z0-9._/+-]*$ ]] || { echo "ci-dapc: '$ref' is not a branch, tag or SHA" >&2; exit 2; }

here=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
ts=$(date -u +%Y%m%dT%H%M%SZ)
logdir="$here/scratch-v2-qa/ci-dapc"; mkdir -p "$logdir"
log="$logdir/${ref//\//_}-$ts.log"

# ---- stage 1 + 2 + 3: runs on MODELHOST (layout there, steps on Buildhost through pcrun) ---------------------------------------
read -r -d '' REMOTE <<'REMOTE_EOF'
set -uo pipefail
H=$HOME/noevia-work; D=$H/wt/noevia-web-ci; C=$H/ci-cache/noevia-web-ci; TOKF=$HOME/.config/noevia/github-read-token
PCRUN=$HOME/bin/pcrun
mark() { echo "@@STEP $1 $2 $3"; }
now() { date +%s; }
# One run at a time: every run lays out and installs into the same $D and $C, so a second run deleted node_modules
# under the first (2026-12-02, test:client failed with "Cannot find module 'react'"). The lock is held until this
# script exits; a second run waits for it (up to an hour) instead of clobbering the first.
mkdir -p "$H/locks"; exec 9>"$H/locks/noevia-web-ci.lock"
if ! flock -n 9; then
  echo "ci-dapc: another run is using $D; waiting for it to finish"
  flock -w 3600 9 || { echo "ci-dapc: still busy after an hour"; mark "lock (MS02)" FAIL 3600; exit 1; }
fi

# --- Stage 1: fetch the four repos from GitHub and lay out the noevia-shaped workspace (same as ci.yml's step) -------
t0=$(now)
[ -r "$TOKF" ] || { echo "ci-dapc: no read token file $TOKF on MS02"; mark "layout (MS02)" FAIL 0; exit 1; }
# The token reaches git through the environment (http extraheader), never an argument or the log.
b64=$(printf 'x-access-token:%s' "$(tr -d '\r\n' <"$TOKF")" | base64 | tr -d '\n')
export GIT_TERMINAL_PROMPT=0 GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.https://github.com/.extraheader
export GIT_CONFIG_VALUE_0="AUTHORIZATION: basic $b64"
unset b64
mkdir -p "$C" "$D"
fetch() { # repo ref -> checks the commit out clean in the cache clone
  local d="$C/$1"
  [ -d "$d/.git" ] || { mkdir -p "$d"; git -C "$d" init -q; git -C "$d" remote add origin "https://github.com/sbstndalton/$1.git"; }
  git -C "$d" fetch -q --depth 1 origin "$2" 2>&1 | sed 's/^/  fetch '"$1"': /' ; [ "${PIPESTATUS[0]}" = 0 ] || return 1
  git -C "$d" checkout -q -f --detach FETCH_HEAD && git -C "$d" clean -qfdx
}
for spec in "noevia main" "noevia-core main" "noevia-services main" "noevia-web $REF"; do
  set -- $spec
  fetch "$1" "$2" || { echo "ci-dapc: could not fetch $1 $2 from GitHub"; mark "layout (MS02)" FAIL $(( $(now) - t0 )); exit 1; }
done
SELF=noevia-web
cd "$D" && rm -rf ws qa self && mkdir ws self || exit 1
# tests/workflow reads self/.github/workflows/ci.yml (the checkout under test, next to ws/); only .github is needed there
[ -d "$C/noevia-web/.github" ] && cp -Rp "$C/noevia-web/.github" self/
rsync -a --exclude=.git "$C/noevia/" ws/
place() { rm -rf "ws/$3"; mkdir -p "$(dirname "ws/$3")"; cp -Rp "$1/$2" "ws/$3"; }
overlay() {
  local repo="$1" d e t
  d="$C/$repo"
  for e in $(git -C "$d" ls-tree --name-only HEAD); do
    case "$repo:$e" in
      *:.github|*:README.md) ;;
      noevia-services:*) place "$d" "$e" "services/$e" ;;
      noevia-core:code-sandbox) place "$d" "$e" services/code-sandbox ;;
      *:tests) for t in $(git -C "$d" ls-tree --name-only HEAD:tests); do place "$d" "tests/$t" "apps/web/tests/$t"; done ;;
      *) place "$d" "$e" "apps/web/$e" ;;
    esac
  done
}
set -e
for r in noevia-services noevia-core noevia-web; do [ "$r" = "$SELF" ] || overlay "$r"; done
overlay "$SELF"
if [ "$BROWSER" = 1 ]; then # the qa-browser.yml layout: app/ = the ref, core/ = noevia-core's server + oracles
  mkdir -p qa/core/tests/server; rsync -a --exclude=.git "$C/noevia-web/" qa/app/
  rsync -a "$C/noevia-core/server/" qa/core/server/
  [ -d "$C/noevia-core/tests/server/oracles" ] && rsync -a "$C/noevia-core/tests/server/oracles/" qa/core/tests/server/oracles/
fi
set +e
echo "noevia $(git -C "$C/noevia" rev-parse HEAD), noevia-core $(git -C "$C/noevia-core" rev-parse HEAD), noevia-services $(git -C "$C/noevia-services" rev-parse HEAD), $SELF $(git -C "$C/noevia-web" rev-parse HEAD)"
echo "@@SHA $(git -C "$C/noevia-web" rev-parse --short=9 HEAD)"
mark "fetch + layout (MS02)" PASS $(( $(now) - t0 ))

# --- the Buildhost scripts -------------------------------------------------------------------------------------------------
read -r -d '' PRELUDE <<'P_EOF'
export CI=true NO_COLOR=1
step() { # name command... : runs the command in a subshell, prints one @@STEP line
  local n=$1 s e rc; shift; s=$(date +%s); echo "::: $n"
  ( eval "$@" ); rc=$?; e=$(date +%s)
  echo "@@STEP $n $([ $rc = 0 ] && echo PASS || echo FAIL) $((e-s))"; return $rc
}
skip() { echo "@@STEP $1 SKIP 0"; }
P_EOF
read -r -d '' CLIENT <<'C_EOF'
node -v; npm -v
nodemajor=$(node -p 'process.versions.node.split(".")[0]')
step "node 22 present" '[ "$(node -p "process.versions.node.split(\".\")[0]")" = 22 ]' || { skip "(everything else)"; exit 1; }
if step "npm ci (web)" 'npm ci --no-fund --no-audit'; then ok=1; else ok=0; fi
if step "npm ci (server)" 'cd server && npm ci --no-fund --no-audit'; then :; else ok=0; fi
run() { if [ $ok = 1 ]; then step "$@"; else skip "$1"; return 1; fi; }
fail=0
run "workflow tests" 'node --test tests/workflow/*.test.cjs' || fail=1
run "typecheck" 'npm run typecheck' || fail=1
run "check:boundaries" 'npm run check:boundaries' || fail=1
run "test:client" 'npm run test:client' || fail=1
run "stamp test (STAMP_VERSION)" 'STAMP_VERSION=ci1234567 node --test tests/client/stamp-icons.test.cjs' || fail=1
run "build" 'npm run build' || fail=1
[ $ok = 1 ] && [ $fail = 0 ]
C_EOF
read -r -d '' BROWSERS <<'B_EOF'
Q=$(cd .. && pwd)   # pcrun runs in qa/app
tools=$Q/app/scripts/qa-ci
step "node 22 present" '[ "$(node -p "process.versions.node.split(\".\")[0]")" = 22 ]' || { skip "(everything else)"; exit 1; }
step "browser: npm ci (qa-ci driver)" "cd $tools && npm ci --no-fund --no-audit" || { skip "(rest of browser QA)"; exit 1; }
export PLAYWRIGHT_BROWSERS_PATH=/cache/ms-playwright
step "browser: playwright install chromium" "cd $tools && node node_modules/playwright/cli.js install --only-shell chromium" || { skip "(rest of browser QA)"; exit 1; }
chrome=$(find "$PLAYWRIGHT_BROWSERS_PATH" -type f -name chrome-headless-shell 2>/dev/null | head -n 1)
# No sudo for install-deps: if the only gap is libasound (WSL Ubuntu ships no ALSA), unpack Ubuntu's own package into the cache dir.
libs=/cache/ms-playwright/libs
if ldd "$chrome" 2>/dev/null | grep -q 'libasound.so.2 => not found'; then
  step "browser: libasound (user-space, no sudo)" "mkdir -p $libs && cd $libs && { ls x/usr/lib/x86_64-linux-gnu/libasound.so.2 >/dev/null 2>&1 || { apt-get download libasound2t64 && dpkg-deb -x libasound2t64_*.deb x; }; }" || { skip "(rest of browser QA)"; exit 1; }
fi
export LD_LIBRARY_PATH=$libs/x/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
step "browser: headless shell starts" "test -x '$chrome' && missing=\$(ldd '$chrome' | grep 'not found'); [ -z \"\$missing\" ] || { echo \"missing system libraries (no sudo to install them):\"; echo \"\$missing\"; exit 1; }" || { skip "(rest of browser QA)"; exit 1; }
step "browser: npm ci (app)" 'npm ci --no-fund --no-audit' || { skip "(rest of browser QA)"; exit 1; }
step "browser: build client once" "STAMP_VERSION=qa-ci npm run build -- --outDir $Q/qa-dist" || { skip "(rest of browser QA)"; exit 1; }
export QA_DIST=$Q/qa-dist QA_CHROME_PATH=$chrome QA_APP_ROOT=$Q/app QA_CORE_SERVER=$Q/core/server
export PLAYWRIGHT_MODULE=$tools/node_modules/playwright QA_SHOTS_ROOT=$Q/qa-shots-ci QA_DEADLINE_S=720
# Buildhost has 16 CPUs and the scripts are bound by their own scheme x viewport matrices, not by the CPU: all 29 run at once
# (was 4, which made the run the sum of the scripts divided by 4 instead of the longest script). Measured 2026-12-06: 195 s -> 111 s.
export QA_JOBS=${QA_JOBS:-12}
# ~190 qa scripts hard-code launch({channel:'chrome'}) = /opt/google/chrome/chrome, which GitHub's runner image has and Buildhost
# does not (no sudo to install Chrome). This preload (not a change to any qa script) points those launches at the pinned
# headless shell, the browser the workflow's own QA_CHROME_PATH scripts already use.
cat > $Q/chrome-shim.cjs <<'SHIM_EOF'
const pw = require(process.env.PLAYWRIGHT_MODULE); const orig = pw.chromium.launch.bind(pw.chromium);
pw.chromium.launch = (o) => { if (o && o.channel === 'chrome' && process.env.QA_CHROME_PATH) { const { channel, ...r } = o; return orig({ ...r, executablePath: process.env.QA_CHROME_PATH }); } return orig(o); };
SHIM_EOF
export NODE_OPTIONS="--require $Q/chrome-shim.cjs"
step "browser: qa scripts (run.cjs)" "node $tools/run.cjs 2>&1 | tee $Q/qa-run.out; test \${PIPESTATUS[0]} = 0"; rc=$?
echo "qa scripts: $(grep -c '^pass ' $Q/qa-run.out) passed, $(grep -c '^FAIL ' $Q/qa-run.out) failed, $(grep -c '^skipped ' $Q/qa-run.out) skipped (skip.txt)"
grep '^FAIL ' $Q/qa-run.out | sed 's/^/@@QAFAIL /'
exit $rc
B_EOF

# --- Stage 2: the client job on Buildhost ---------------------------------------------------------------------------------
overall=0
runpc() { # dir timeout script
  ( cd "$1" && "$PCRUN" --timeout "$2" -- "$PRELUDE"$'\n'"$3" ); local rc=$?
  if [ $rc = 75 ]; then echo "@@REFUSED"; fi
  return $rc
}
# The client job and the browser job use separate trees (ws/apps/web, qa/app) and share nothing, so they run at the same
# time: the gate takes the longer of the two instead of their sum. Each writes its own file; the logs are joined after.
if [ "$BROWSER" = 1 ]; then
  runpc "$D/ws/apps/web" 1500 "$CLIENT" >"$D/client.out" 2>&1 & cpid=$!
  runpc "$D/qa/app" 1500 "$BROWSERS" >"$D/browser.out" 2>&1; brc=$?
  wait $cpid; crc=$?
  cat "$D/client.out" "$D/browser.out"
  if [ $crc = 75 ] || [ $brc = 75 ]; then exit 75; fi
  [ $crc = 0 ] && [ $brc = 0 ] || overall=1
else
  runpc "$D/ws/apps/web" 1500 "$CLIENT"; rc=$?
  [ $rc = 75 ] && exit 75
  [ $rc = 0 ] || overall=1
fi
echo "@@DONE $overall"
exit $overall
REMOTE_EOF

hdr=$(printf 'REF=%q\nBROWSER=%q\n' "$ref" "$browser")
payload="$hdr"$'\n'"$REMOTE"
echo "ci-dapc: ref=$ref browser=$browser log=$log"
t_start=$(date +%s)
show='^(@@STEP |ci-dapc|pcrun|noevia )' # the console shows progress only; the log has everything
if [ -x "$HOME/bin/pcrun" ] && [ -d "$HOME/noevia-work/wt" ]; then
  bash -s <<<"$payload" 2>&1 | tee "$log" | grep --line-buffered -E "$show"; rc=${PIPESTATUS[0]}
else
  ssh -o BatchMode=yes -o ConnectTimeout=15 ms02 'bash -s' <<<"$payload" 2>&1 | tee "$log" | grep --line-buffered -E "$show"; rc=${PIPESTATUS[0]}
fi
total=$(( $(date +%s) - t_start ))

# ---- the table --------------------------------------------------------------------------------------------------------
sha=$(sed -n 's/^@@SHA //p' "$log" | head -n 1)
echo; echo "=== ci-dapc: $ref${sha:+ @ $sha}  (DaPC via pcrun; web-image job skipped: needs Docker) ==="
printf '%-40s %-6s %6s\n' STEP RESULT SECS
awk '/^@@STEP /{ s=$NF; r=$(NF-1); n=$0; sub(/^@@STEP /,"",n); sub(/ (PASS|FAIL|SKIP) [0-9]+$/,"",n); printf "%-40s %-6s %6s\n", n, r, s }' "$log" 
sed -n 's/^@@QAFAIL //p' "$log" | sed 's/^/  qa failure: /'
if grep -q '^@@REFUSED' "$log" || [ "$rc" = 75 ]; then
  echo "ci-dapc: DaPC REFUSED the run (pcrun exit 75): the PC is off, paused (/srv/noevia-build/PAUSE), low on memory or its egress filter is missing. Wait and rerun; no GitHub fallback." >&2
  exit 75
fi
if [ "$rc" = 255 ]; then echo "ci-dapc: ssh to MS02 failed" >&2; exit 2; fi
fails=$(grep -c '^@@STEP .* FAIL [0-9]*$' "$log")
if grep -q '^@@DONE 0' "$log" && [ "$fails" = 0 ]; then echo "RESULT: PASS  (${total}s total)"; exit 0; fi
echo "RESULT: FAIL  (${total}s total, $fails failed step(s); full log: $log)"; exit 1
