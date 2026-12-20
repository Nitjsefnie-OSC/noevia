#!/usr/bin/env bash
# Tests build/web-supervisor.sh (the web image entrypoint) with stub `node` and noevia-server
# processes. Needs bash >= 4.3 (wait -n), like the image; skips on macOS's bash 3.2. CI runs it on
# Linux.
#
# sbstndalton/noevia#1071: sign-in and the account, the front read routes and the project routes and
# store are the Rust front's permanently, so the supervisor starts nothing unless NOEVIA_FRONT=rust
# and a noevia-server whose --features lists rust-auth and every front route feature.
# NOEVIA_RUST_AUTH and NOEVIA_RUST_PROJECTS are retired: whatever their value, they only warn and
# reach neither process.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"
sup="$here/../../build/web-supervisor.sh"
if [ "${BASH_VERSINFO[0]}" -lt 4 ] || { [ "${BASH_VERSINFO[0]}" -eq 4 ] && [ "${BASH_VERSINFO[1]}" -lt 3 ]; }; then
  echo "skip - bash ${BASH_VERSION} has no wait -n (the image's bash does)"; exit 0
fi
work="$(mktemp -d "${TMPDIR:-/tmp}/web-supervisor-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT
fails=0; passes=0
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; fi; }

# The features build/web-supervisor.sh requires (FRONT_ROUTE_FEATURES), and a front that has them.
ROUTE_FEATURES="rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store"
BASE_FEATURES="code-net-guard rust-auth $ROUTE_FEATURES store-token-fd"
RETIRED="NOEVIA_RUST_AUTH NOEVIA_RUST_USAGE NOEVIA_RUST_SAMPLING_SETTINGS NOEVIA_RUST_REASONING_SETTINGS NOEVIA_RUST_ROUTING_MODE NOEVIA_RUST_ROUTING_DEFAULT NOEVIA_RUST_STATS NOEVIA_RUST_EXPORT NOEVIA_RUST_CHATGPT_STATUS NOEVIA_RUST_STORAGE_READS NOEVIA_RUST_STORAGE_BROWSE NOEVIA_RUST_PROJECT_WRITES NOEVIA_RUST_PROJECTS NOEVIA_RUST_PROJECT_CHATS NOEVIA_RUST_FREE_CHATS NOEVIA_RUST_PROJECT_STORE"

real_node="$(command -v node)"
mkdir -p "$work/bin"
# Each stub records its environment, then lives until killed or until its "die" file appears.
stub() {
  cat > "$1" <<STUB
#!/usr/bin/env bash
name=$2
if [ "\${1:-}" = -e ]; then exec "$real_node" "\$@"; fi
if [ "\${1:-}" = --features ]; then printf '%s\\n' \${STUB_FEATURES-$BASE_FEATURES}; exit 0; fi
[ "\$name" = node ] && [ -n "\${STUB_NODE_DELAY:-}" ] && sleep "\$STUB_NODE_DELAY"
if [ "\$name" = node ] && [ "\${STUB_NODE_REAL:-}" = 1 ]; then echo "node REAL PID=\$\$ ARGS=\$*" >> "$work/log"; exec "$real_node" "\${@:1:\$#-1}" -e 'setInterval(() => {}, 1000)'; fi
echo "\$name UI_HOST=\${UI_HOST:-} UI_PORT=\${UI_PORT:-} UPSTREAM=\${NOEVIA_LEGACY_UPSTREAM:-} ARGS=\$* CCONF=\${NOEVIA_RUST_PROJECT_CHATS_CONFIRMED:-} FCONF=\${NOEVIA_RUST_FREE_CHATS_CONFIRMED:-} PCONF=\${NOEVIA_RUST_PROJECTS_CONFIRMED:-} CONF=\${NOEVIA_RUST_AUTH_CONFIRMED:-}" >> "$work/log"
retired=""
for v in $RETIRED; do c="\${v}_CONFIRMED"; [ -n "\${!c:-}" ] && retired="\$retired \$c"; done
echo "\$name RETIRED=\$retired" >> "$work/log"
echo "\$name PROJECTS=\${NOEVIA_RUST_PROJECTS-unset}" >> "$work/log"
echo "\$name WCONF=\${NOEVIA_RUST_PROJECT_WRITES_CONFIRMED:-} WRITES=\${NOEVIA_RUST_PROJECT_WRITES-unset}" >> "$work/log"
stok=""
if [ -n "\${NOEVIA_PROJECT_STORE_TOKEN_FD:-}" ]; then
  IFS= read -r -u "\$NOEVIA_PROJECT_STORE_TOKEN_FD" stok || true
  exec {NOEVIA_PROJECT_STORE_TOKEN_FD}<&- 2>/dev/null || true
fi
echo "\$name SSTORE=\${NOEVIA_RUST_PROJECT_STORE_CONFIRMED:-} SPORT=\${NOEVIA_PROJECT_STORE_PORT:-} STOKLEN=\${#stok}" >> "$work/log"
echo "\$name STOKENV=\${NOEVIA_PROJECT_STORE_TOKEN-unset} STOKFD=\${NOEVIA_PROJECT_STORE_TOKEN_FD-unset} STOKVAL=\$stok" >> "$work/log"
echo "\$name OLSECRET=\${NOEVIA_OWNER_LOOP_SECRET-unset} OLFILE=\${NOEVIA_OWNER_LOOP_SECRET_FILE-unset} OLFD=\${NOEVIA_OWNER_LOOP_SECRET_FD-unset} OLSIGN=\${NOEVIA_OWNER_LOOP_SIGNING_KEY-unset} OLSIGNFILE=\${NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE-unset} OLSIGNFD=\${NOEVIA_OWNER_LOOP_SIGNING_KEY_FD-unset} OLVER=\${NOEVIA_OWNER_LOOP_VERIFY_KEY-unset} OLVERFILE=\${NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE-unset} OLVERFD=\${NOEVIA_OWNER_LOOP_VERIFY_KEY_FD-unset}" >> "$work/log"
echo "\$name AUTH=\${NOEVIA_RUST_AUTH-unset}" >> "$work/log"
echo "\$name LCLAIM=\${NOEVIA_LEGACY_CLAIM_BIN:-}" >> "$work/log"
echo "\$name PID=\$\$" >> "$work/log"
echo "\$name ULIMIT_C=\$(ulimit -c)" >> "$work/log"
echo "\$name START=\${NOEVIA_START_ID-unset}" >> "$work/log"
echo "\$name TFENCE=\${NOEVIA_RUST_TURN_FENCE-unset}" >> "$work/log"
echo "\$name KCONF=\${NOEVIA_FRONT_CLIENT_IP:-}" >> "$work/log"
trap 'echo "\$name TERM" >> "$work/log"; if [ "\$name" = front ] && [ "\${STUB_FRONT_STUCK:-}" = 1 ]; then while :; do sleep 0.05; done; fi; if [ "\$name" = front ] && [ "\${STUB_FRONT_DRAIN:-}" = 1 ]; then sleep 0.15; echo "front JOINED" >> "$work/log"; fi; if [ "\$name" = node ] && [ "\${STUB_NODE_DRAIN:-}" = 1 ]; then sleep 3; echo "node HOOKS-DONE" >> "$work/log"; fi; exit 0' TERM
# The supervisor TERMs the survivor as soon as one child exits. A front told to die at once would
# race Node's startup logging (Node killed mid-write, its later lines lost: #1822), so a dying
# front waits (bounded) until Node's last startup line is in the log.
if [ "\$name" = front ] && [ -f "$work/die-front" ]; then
  for _ in \$(seq 1 200); do grep -q "^node KCONF=" "$work/log" 2>/dev/null && break; sleep 0.05; done
fi
for _ in \$(seq 1 300); do
  [ -f "$work/die-\$name" ] && { echo "\$name died" >> "$work/log"; exit 3; }
  sleep 0.05
done
STUB
  chmod +x "$1"
}
stub "$work/bin/node" node
stub "$work/noevia-server" front
export PATH="$work/bin:$PATH"
# The live deployment; a test overrides any of it by naming the key again (env: last one wins).
run() { (cd "$work" && env NOEVIA_FRONT=rust NOEVIA_SERVER_BIN="$work/noevia-server" "$@" bash "$sup"); }
reset() { : > "$work/log"; rm -f "$work"/die-* "$work/rc"; }
wait_log() { for _ in $(seq 1 100); do grep -q "$1" "$work/log" 2>/dev/null && return 0; sleep 0.05; done; return 1; }
without() { local out="" f; for f in $BASE_FEATURES; do [ "$f" = "$1" ] || out="$out $f"; done; echo "$out"; }

# --- Fail closed before either process starts -----------------------------------------------
reset
touch "$work/die-front"
(cd "$work" && env -u NOEVIA_FRONT NOEVIA_SERVER_BIN="$work/noevia-server" bash "$sup") >/dev/null 2>"$work/err"; rc=$?
check "an unset NOEVIA_FRONT starts as rust (#2094), not refused as node" '[ $rc -eq 3 ] && ! grep -q "NOEVIA_FRONT" "$work/err" && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset; touch "$work/die-front"
run NOEVIA_FRONT= >/dev/null 2>"$work/err"; rc=$?
check "an empty NOEVIA_FRONT also starts as rust" '[ $rc -eq 3 ] && ! grep -q "NOEVIA_FRONT" "$work/err" && grep -q "^front " "$work/log"'
reset
run NOEVIA_FRONT=node >/dev/null 2>"$work/err"; rc=$?
check "NOEVIA_FRONT=node is refused, nothing started" '[ $rc -eq 2 ] && grep -q "#1071" "$work/err" && [ ! -s "$work/log" ]'
reset
run NOEVIA_FRONT=bogus >/dev/null 2>"$work/err"; rc=$?
check "an unknown NOEVIA_FRONT is refused" '[ $rc -eq 2 ] && grep -q "must be rust" "$work/err" && [ ! -s "$work/log" ]'
# A Node front cannot be selected by turning either retired switch off.
for value in "" 0 1; do
  reset
  run NOEVIA_FRONT=node NOEVIA_RUST_AUTH="$value" NOEVIA_RUST_PROJECTS="$value" >/dev/null 2>"$work/err"; rc=$?
  check "NOEVIA_FRONT=node with NOEVIA_RUST_AUTH/NOEVIA_RUST_PROJECTS='$value' is refused, nothing started" '[ $rc -eq 2 ] && grep -q "NOEVIA_FRONT=node is no longer supported" "$work/err" && [ ! -s "$work/log" ]'
done
reset
run NOEVIA_SERVER_BIN="$work/missing" >/dev/null 2>"$work/err"; rc=$?
check "no noevia-server binary is refused, nothing started" '[ $rc -eq 2 ] && grep -q "no noevia-server" "$work/err" && [ ! -s "$work/log" ]'
reset
run STUB_FEATURES="$(without code-net-guard)" COWORK_CODE_NET_ADDR=egress >/dev/null 2>"$work/err"; rc=$?
check "COWORK_CODE_NET_ADDR with a front without the guard is refused" '[ $rc -eq 2 ] && grep -q "no code-net-guard" "$work/err" && [ ! -s "$work/log" ]'
reset
run STUB_FEATURES="$(without rust-auth)" >/dev/null 2>"$work/err"; rc=$?
check "a front without rust-auth is refused, nothing started" '[ $rc -eq 2 ] && grep -q "no rust-auth" "$work/err" && [ ! -s "$work/log" ]'
reset
run STUB_FEATURES= >/dev/null 2>"$work/err"; rc=$?
check "a front whose --features prints nothing is refused" '[ $rc -eq 2 ] && [ ! -s "$work/log" ]'
# #1071: every front route feature is required; a missing one fails closed and is named.
for feature in $ROUTE_FEATURES; do
  reset
  run STUB_FEATURES="$(without "$feature")" >/dev/null 2>"$work/err"; rc=$?
  check "a front without $feature is refused, nothing started" '[ $rc -eq 2 ] && grep -q "lacks the front route feature(s): $feature;" "$work/err" && [ ! -s "$work/log" ]'
done
reset
run STUB_FEATURES="code-net-guard rust-auth rust-usage" >/dev/null 2>"$work/err"; rc=$?
check "every missing feature is listed at once" '[ $rc -eq 2 ] && grep -q "rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-stats .* rust-projects rust-project-chats rust-project-writes project-store;" "$work/err" && [ ! -s "$work/log" ]'
# A manually mixed installed core/front pair fails before either process starts. The
# core result comes from its exported module at runtime, not an inherited environment value.
reset
run STUB_FEATURES="$BASE_FEATURES rust-web-address-read" >/dev/null 2>"$work/err"; rc=$?
check "web-address: new front over old core is refused before launch" '[ $rc -eq 2 ] && grep -q "web-address GET ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
mkdir -p "$work/server"
printf "%s\n" "module.exports = { WEB_ADDRESS_READ_OWNER: 'noevia-web-address-read-rust/1' };" > "$work/server/rust-web-address.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "web-address: ported core over old front is refused before launch" '[ $rc -eq 2 ] && grep -q "web-address GET ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-web-address-read" >/dev/null 2>"$work/err"; rc=$?
check "web-address: matching exported core and compiled front start together" '[ $rc -eq 3 ] && grep -q "^node " "$work/log" && grep -q "^front " "$work/log"'
printf "%s\n" "module.exports = { WEB_ADDRESS_READ_OWNER: 'noevia-web-address-read-rust/1', WEB_ADDRESS_WRITE_OWNER: 'noevia-web-address-write-rust/1' };" > "$work/server/rust-web-address.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-web-address-read" >/dev/null 2>"$work/err"; rc=$?
check "web-address POST: ported core over read-only front is refused before launch" '[ $rc -eq 2 ] && grep -q "web-address POST ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-web-address-read rust-web-address-write" >/dev/null 2>"$work/err"; rc=$?
check "web-address POST: matching writer pair starts together" '[ $rc -eq 3 ] && grep -q "^node " "$work/log" && grep -q "^front " "$work/log"'
printf "%s\n" "module.exports = { WEB_ADDRESS_READ_OWNER: 'noevia-web-address-read-rust/1' };" > "$work/server/rust-web-address.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-web-address-read rust-web-address-write" >/dev/null 2>"$work/err"; rc=$?
check "web-address POST: writer front over read-only core is refused before launch" '[ $rc -eq 2 ] && grep -q "web-address POST ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf "%s\n" "module.exports = { WEB_ADDRESS_READ_OWNER: 'wrong' };" > "$work/server/rust-web-address.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-web-address-read" WEB_ADDRESS_READ_OWNER=noevia-web-address-read-rust/1 >/dev/null 2>"$work/err"; rc=$?
check "web-address: inherited owner value cannot spoof a wrong core" '[ $rc -eq 2 ] && grep -q "web-address GET ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm -f "$work/server/rust-web-address.cjs"
# sbstndalton/noevia#2303: the calibration job (state file, boot recovery, hold) moves as one owner, one
# generation (2: Core decides every calibration load first).
reset
run STUB_FEATURES="$BASE_FEATURES rust-calibration-worker-v2" >/dev/null 2>"$work/err"; rc=$?
check "calibration worker: native front over a Core that still runs the job is refused before launch" '[ $rc -eq 2 ] && grep -q "calibration worker ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf "%s\n" "module.exports = { CALIBRATION_WORKER_OWNER: 'noevia-calibration-worker-rust/2' };" > "$work/server/rust-calibration-routes.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "calibration worker: Core that stopped running the job over an old front is refused before launch" '[ $rc -eq 2 ] && grep -q "calibration worker ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset
run STUB_FEATURES="$BASE_FEATURES rust-calibration-worker" >/dev/null 2>"$work/err"; rc=$?
check "calibration worker: a generation-1 front over a generation-2 Core is refused before launch" '[ $rc -eq 2 ] && grep -q "calibration worker ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf "%s\n" "module.exports = { CALIBRATION_WORKER_OWNER: 'noevia-calibration-worker-rust/1' };" > "$work/server/rust-calibration-routes.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-calibration-worker-v2" >/dev/null 2>"$work/err"; rc=$?
check "calibration worker: a generation-2 front over a generation-1 Core is refused before launch" '[ $rc -eq 2 ] && grep -q "calibration worker ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf "%s\n" "module.exports = { CALIBRATION_WORKER_OWNER: 'noevia-calibration-worker-rust/2' };" > "$work/server/rust-calibration-routes.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-calibration-worker-v2" >/dev/null 2>"$work/err"; rc=$?
check "calibration worker: matching exported Core and compiled front start together" '[ $rc -eq 3 ] && grep -q "^node " "$work/log" && grep -q "^front " "$work/log"'
printf "%s\n" "module.exports = { CALIBRATION_WORKER_OWNER: 'wrong' };" > "$work/server/rust-calibration-routes.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-calibration-worker-v2" CALIBRATION_WORKER_OWNER=noevia-calibration-worker-rust/2 >/dev/null 2>"$work/err"; rc=$?
check "calibration worker: inherited owner value cannot spoof a wrong Core" '[ $rc -eq 2 ] && grep -q "calibration worker ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm -f "$work/server/rust-calibration-routes.cjs"

# The budget watchdog moves as one owner.
reset
run STUB_FEATURES="$BASE_FEATURES rust-budget-watch-v3" >/dev/null 2>"$work/err"; rc=$?
check "budget watch: native front over a Core that still runs the job is refused before launch" '[ $rc -eq 2 ] && grep -q "budget watch ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf "%s\n" "module.exports = { BUDGET_WATCH_OWNER: 'noevia-budget-watch-rust/3' };" > "$work/server/rust-budget-watch.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "budget watch: Core that stopped running the job over an old front is refused before launch" '[ $rc -eq 2 ] && grep -q "budget watch ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-budget-watch-v3" >/dev/null 2>"$work/err"; rc=$?
check "budget watch: matching exported Core and compiled front start together" '[ $rc -eq 3 ] && grep -q "^node " "$work/log" && grep -q "^front " "$work/log"'
reset
run STUB_FEATURES="$BASE_FEATURES rust-budget-watch-v2" >/dev/null 2>"$work/err"; rc=$?
check "budget watch: v2 front over v3 Core is refused" '[ $rc -eq 2 ]'
printf "%s\n" "module.exports = { BUDGET_WATCH_OWNER: 'noevia-budget-watch-rust/2' };" > "$work/server/rust-budget-watch.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-budget-watch-v3" >/dev/null 2>"$work/err"; rc=$?
check "budget watch: v3 front over v2 Core is refused" '[ $rc -eq 2 ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-budget-watch-v2" >/dev/null 2>"$work/err"; rc=$?
check "budget watch: matched native v2 remains a rollback pair" '[ $rc -eq 3 ]'
printf "%s\n" "module.exports = { BUDGET_WATCH_OWNER: 'noevia-budget-watch-rust/3' };" > "$work/server/rust-budget-watch.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-budget-watch" >/dev/null 2>"$work/err"; rc=$?
check "budget watch: unfenced v1 front over v3 Core is refused" '[ $rc -eq 2 ] && [ ! -s "$work/log" ]'
printf "%s\n" "module.exports = { BUDGET_WATCH_OWNER: 'noevia-budget-watch-rust/1' };" > "$work/server/rust-budget-watch.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-budget-watch-v3" >/dev/null 2>"$work/err"; rc=$?
check "budget watch: v3 front over unfenced v1 Core is refused" '[ $rc -eq 2 ] && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-budget-watch" >/dev/null 2>"$work/err"; rc=$?
check "budget watch: matched native v1 pair remains a rollback pair" '[ $rc -eq 3 ]'
printf "%s\n" "module.exports = { BUDGET_WATCH_OWNER: 'wrong' };" > "$work/server/rust-budget-watch.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-budget-watch-v3" BUDGET_WATCH_OWNER=noevia-budget-watch-rust/3 >/dev/null 2>"$work/err"; rc=$?
check "budget watch: inherited owner value cannot spoof a wrong Core" '[ $rc -eq 2 ] && grep -q "budget watch ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm -f "$work/server/rust-budget-watch.cjs"

# Leftover native pending, recorded and damaged fences do not gate legacy rollback.
mkdir -p "$work/data/budget-watch-synthetic"
printf '%s\n' '{"model":"pending","recorded":false}' > "$work/data/budget-watch-synthetic/pending.json"
printf '%s\n' '{"model":"recorded","recorded":true}' > "$work/data/budget-watch-synthetic/recorded.json"
printf '%s\n' 'damaged' > "$work/data/budget-watch-synthetic/unknown.json.damaged-1"
reset; touch "$work/die-front"
run UI_DATA_DIR="$work/data" >/dev/null 2>"$work/err"; rc=$?
check "budget watch: legacy rollback starts with leftover fence files present" '[ $rc -eq 3 ] && grep -q "^node " "$work/log" && grep -q "^front " "$work/log" && [ -f "$work/data/budget-watch-synthetic/pending.json" ] && [ -f "$work/data/budget-watch-synthetic/recorded.json" ]'

reset
run UI_PORT=65000 >/dev/null 2>&1; rc=$?
check "a UI_PORT with no room for +1000 is refused" '[ $rc -eq 2 ] && [ ! -s "$work/log" ]'

# Compiled/exported ownership, both directions and at restart; env cannot forge an export.
reset
run STUB_FEATURES="$BASE_FEATURES rust-diary-backup-worker" >/dev/null 2>"$work/err"; rc=$?
check "diary backup: new front over old Core refused before launch" '[ $rc -eq 2 ] && grep -q "diary backup worker ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf "%s\n" "module.exports = { DIARY_BACKUP_WORKER_OWNER: 'noevia-diary-backup-worker-rust/1' };" > "$work/server/rust-diary.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "diary backup: new Core over old front refused" '[ $rc -eq 2 ] && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-diary-backup-worker" >/dev/null 2>"$work/err"; rc=$?
check "diary backup: paired worker starts" '[ $rc -eq 3 ] && grep -q "^node " "$work/log" && grep -q "^front " "$work/log"'
printf "%s\n" "module.exports = { DIARY_BACKUP_WORKER_OWNER: 'wrong' };" > "$work/server/rust-diary.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-diary-backup-worker" DIARY_BACKUP_WORKER_OWNER=noevia-diary-backup-worker-rust/1 >/dev/null 2>"$work/err"; rc=$?
check "diary backup: env owner cannot spoof installed Core on restart" '[ $rc -eq 2 ] && [ ! -s "$work/log" ]'
rm -f "$work/server/rust-diary.cjs"

# Source-journal pairing probes the actual installed Node export and Rust binary --features.
mkdir -p "$work/server"
cat > "$work/server/project-store-client.cjs" <<'JS'
const SOURCE_JOBS_CLIENT_MARKER = 'noevia-source-jobs-client/1';
module.exports = { SOURCE_JOBS_CLIENT_MARKER };
JS
reset
run >/dev/null 2>"$work/err"; rc=$?
check "new core with old Rust source store is refused before either starts" '[ $rc -eq 2 ] && grep -q "requires noevia-source-jobs-store/1" "$work/err" && [ ! -s "$work/log" ]'
reset
printf '%s\n' "function sourceJobsFor(user) { return { user }; }" "module.exports = { sourceJobsFor };" > "$work/server/project-store-client.cjs"
run >/dev/null 2>"$work/err"; rc=$?
check "ported core with stripped marker is refused beside old Rust" '[ $rc -eq 2 ] && grep -q "does not export its canonical capability" "$work/err" && [ ! -s "$work/log" ]'
reset
printf '%s\n' "/* SOURCE_JOBS_CLIENT_MARKER */" "module.exports = {};" > "$work/server/project-store-client.cjs"
run STUB_FEATURES="$BASE_FEATURES noevia-source-jobs-store/1" >/dev/null 2>"$work/err"; rc=$?
check "comment-only core marker cannot satisfy runtime capability" '[ $rc -eq 2 ] && grep -q "does not export its canonical capability" "$work/err" && [ ! -s "$work/log" ]'
reset
rm -f "$work/server/project-store-client.cjs"
run STUB_FEATURES="$BASE_FEATURES noevia-source-jobs-store/1" >/dev/null 2>"$work/err"; rc=$?
check "new Rust source store with old core is refused before either starts" '[ $rc -eq 2 ] && grep -q "requires a paired core" "$work/err" && [ ! -s "$work/log" ]'
cat > "$work/server/project-store-client.cjs" <<'JS'
const SOURCE_JOBS_CLIENT_MARKER = 'noevia-source-jobs-client/1';
module.exports = { SOURCE_JOBS_CLIENT_MARKER };
JS
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES noevia-source-jobs-store/1" >/dev/null 2>"$work/err"; rc=$?
check "matching source client and store start both processes" '[ $rc -eq 3 ] && grep -q "^node UI_HOST=" "$work/log" && grep -q "^front UI_HOST=" "$work/log"'
rm -f "$work/server/project-store-client.cjs"
# #2218: a rust-research Core and front pair up.
printf '%s\n' "  if (require('./rust-research.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES noevia-research-jobs-store/1 rust-research" >/dev/null 2>"$work/err"; rc=$?
check "rust-research pair with the store compiled and no Core client starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset
run STUB_FEATURES="$BASE_FEATURES noevia-research-jobs-store/1" >/dev/null 2>"$work/err"; rc=$?
check "rust-research Core with an old front that only has the store is refused" '[ $rc -eq 2 ] && grep -q "deep research route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm -f "$work/server/index.cjs"
# --- The live configuration ------------------------------------------------------------------
reset; touch "$work/die-front"
retired_env=(); for v in $RETIRED; do retired_env+=("$v=1" "${v}_CONFIRMED=1"); done
run "${retired_env[@]}" UI_PORT=8021 >/dev/null 2>"$work/err"; rc=$?
check "a full front starts both; Node gets no auth, project or free-chat confirmation" 'grep -q "^node .* CCONF= FCONF= PCONF= CONF=$" "$work/log" && grep -q "^front .* CCONF= FCONF= PCONF= CONF=$" "$work/log"'
check "no retired confirmation reaches either process, inherited or not" 'grep -q "^node RETIRED=$" "$work/log" && grep -q "^front RETIRED=$" "$work/log"'
check "a leftover retired switch earns a warning and changes nothing" 'grep -q "NOEVIA_RUST_STATS is retired" "$work/err" && grep -q "NOEVIA_RUST_EXPORT is retired" "$work/err" && grep -q "NOEVIA_RUST_AUTH is retired" "$work/err" && grep -q "NOEVIA_RUST_PROJECTS is retired" "$work/err"'
check "the retired sign-in and projects switches reach neither process" 'grep -q "^node AUTH=unset$" "$work/log" && grep -q "^front AUTH=unset$" "$work/log" && grep -q "^node PROJECTS=unset$" "$work/log" && grep -q "^front PROJECTS=unset$" "$work/log"'
check "...and the run itself went ahead" '[ $rc -eq 3 ]'

# #1071: NOEVIA_RUST_AUTH is retired. Whatever is left in the environment (the old live 1, a 0 or
# empty) warns, starts both and reaches neither process; the front still owns sign-in.
for v in 1 0 ""; do
  reset; touch "$work/die-front"
  run NOEVIA_RUST_AUTH="$v" NOEVIA_RUST_AUTH_CONFIRMED=1 >/dev/null 2>"$work/err"; rc=$?
  check "a leftover NOEVIA_RUST_AUTH='$v' warns, is passed to neither process, and the run goes ahead" '[ $rc -eq 3 ] && grep -q "NOEVIA_RUST_AUTH is retired" "$work/err" && grep -q "^node AUTH=unset$" "$work/log" && grep -q "^front AUTH=unset$" "$work/log" && grep -q "^node .* CONF=$" "$work/log"'
done
# #1071: NOEVIA_RUST_PROJECTS is retired. Whatever is left in the environment (the old live 1, a 0
# or empty) warns, starts both and reaches neither process; its old confirmations never reach Node,
# and the project store is still set up.
for v in 1 0 ""; do
  reset; touch "$work/die-front"
  run NOEVIA_RUST_PROJECTS="$v" NOEVIA_RUST_PROJECTS_CONFIRMED=1 NOEVIA_RUST_PROJECT_CHATS_CONFIRMED=1 NOEVIA_RUST_FREE_CHATS_CONFIRMED=1 NOEVIA_RUST_PROJECT_STORE_CONFIRMED=1 >/dev/null 2>"$work/err"; rc=$?
  check "a leftover NOEVIA_RUST_PROJECTS='$v' warns, is passed to neither process, and the run goes ahead" '[ $rc -eq 3 ] && grep -q "NOEVIA_RUST_PROJECTS is retired" "$work/err" && grep -q "^node PROJECTS=unset$" "$work/log" && grep -q "^front PROJECTS=unset$" "$work/log" && grep -q "^node .* CCONF= FCONF= PCONF= CONF=$" "$work/log" && grep -q "^node SSTORE= SPORT=" "$work/log"'
done
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "without NOEVIA_RUST_AUTH or NOEVIA_RUST_PROJECTS both start, with no warning about either" '[ $rc -eq 3 ] && grep -q "^node AUTH=unset$" "$work/log" && ! grep -q "NOEVIA_RUST_AUTH" "$work/err" && ! grep -q "NOEVIA_RUST_PROJECTS" "$work/err"'

# Context ownership is permanent: the capability is required in ROUTE_FEATURES,
# and neither old selector nor a spoofed confirmation reaches either process.
for v in "" 0 1 true; do
  reset; touch "$work/die-front"
  run NOEVIA_RUST_PROJECT_WRITES="$v" NOEVIA_RUST_PROJECT_WRITES_CONFIRMED=1 >/dev/null 2>"$work/err"; rc=$?
  check "retired context selector '$v' warns and cannot restore Node ownership" '[ $rc -eq 3 ] && grep -q "NOEVIA_RUST_PROJECT_WRITES is retired" "$work/err" && grep -q "^node WCONF= WRITES=unset$" "$work/log" && grep -q "^front WCONF= WRITES=unset$" "$work/log"'
done
reset
run STUB_FEATURES="$(without rust-project-writes)" NOEVIA_RUST_PROJECT_WRITES=0 NOEVIA_RUST_PROJECT_WRITES_CONFIRMED=1 >/dev/null 2>"$work/err"; rc=$?
check "spoofed context confirmation cannot bypass the mandatory compiled capability" '[ $rc -eq 2 ] && grep -q "lacks the front route feature(s): rust-project-writes;" "$work/err" && [ ! -s "$work/log" ]'

# The project store (#1264), permanent: always set up, a per-start secret and UI_PORT+2000 for both
# processes; never from the environment; refused without project-store (a front route feature,
# above). The retired NOEVIA_RUST_PROJECT_STORE and its confirmation are not passed on.
for v in "" 0 1; do
  reset; touch "$work/die-front"
  run UI_PORT=8021 NOEVIA_RUST_PROJECT_STORE="$v" NOEVIA_PROJECT_STORE_TOKEN=inherited-secret-0123456789abcdef0123456789 NOEVIA_PROJECT_STORE_PORT=1 NOEVIA_RUST_PROJECT_STORE_CONFIRMED=1 >/dev/null 2>&1
  check "store (retired switch '$v'): both get UI_PORT+2000 and a fresh 64-character secret, never the inherited one or a confirmation" 'grep -q "^node SSTORE= SPORT=10021 STOKLEN=64$" "$work/log" && grep -q "^front SSTORE= SPORT=10021 STOKLEN=64$" "$work/log"'
done
# #2690: a UI_PORT written with a leading zero is a decimal number (bash arithmetic would read it as octal):
# 0100 is port 100 (store port 2100, not 2064) and 08021 is port 8021 (not "value too great for base").
for p in 0100:2100:1100 08021:10021:9021; do
  want_store="${p#*:}"; want_store="${want_store%%:*}"; want_legacy="${p##*:}"; p="${p%%:*}"
  reset; touch "$work/die-front"
  run UI_PORT="$p" >/dev/null 2>"$work/err"
  check "UI_PORT=$p is read as decimal: store port $want_store, legacy port $want_legacy" 'grep -q "^node SSTORE= SPORT=$want_store STOKLEN=64$" "$work/log" && grep -q "^node UI_HOST=127.0.0.1 UI_PORT=$want_legacy " "$work/log"'
done
# #3512: UI_PORT is 1 to 5 digits. A longer number (20 digits overflow the shell's integers) is refused before any
# test or arithmetic reads it: exit 2, the usual message, no shell error, nothing started. 00100 (5 digits) is still port 100.
for p in 18446744073709559637 99999999999999999999 000000000000000008021 123456; do
  reset; touch "$work/die-front"
  run UI_PORT="$p" >/dev/null 2>"$work/err"; rc=$?
  check "UI_PORT=$p (more than 5 digits) is refused before the range test, nothing started" '[ $rc -eq 2 ] && grep -q "UI_PORT '"'"'$p'"'"' leaves no room for the legacy port" "$work/err" && ! grep -qiE "integer|expected|base|syntax" "$work/err" && [ ! -s "$work/log" ]'
done
reset; touch "$work/die-front"
run UI_PORT=00100 >/dev/null 2>"$work/err"
check "UI_PORT=00100 (5 digits) is still port 100: store port 2100" 'grep -q "^node SSTORE= SPORT=2100 STOKLEN=64$" "$work/log"'
# The start id (#1071): one fresh 32-hex id per start, the same for both processes, never inherited.
start_of() { sed -n "s/^$1 START=//p" "$work/log"; }
reset; touch "$work/die-front"
run NOEVIA_START_ID=0123456789abcdef0123456789abcdef >/dev/null 2>&1
first="$(start_of node)"
check "start id: both processes get the same fresh 32-hex id, not the inherited one" '[[ "$first" =~ ^[0-9a-f]{32}$ ]] && [ "$(start_of front)" = "$first" ] && [ "$first" != 0123456789abcdef0123456789abcdef ]'
reset; touch "$work/die-front"
run >/dev/null 2>&1
check "start id: the next start gets a different one" '[[ "$(start_of node)" =~ ^[0-9a-f]{32}$ ]] && [ "$(start_of node)" != "$first" ] && [ "$(start_of front)" = "$(start_of node)" ]'
reset
run UI_PORT=64000 >/dev/null 2>"$work/err"; rc=$?
check "a UI_PORT with no room for UI_PORT+2000 is refused, nothing started" '[ $rc -eq 2 ] && grep -q "no room for the project store port" "$work/err" && [ ! -s "$work/log" ]'

# The client address (noevia-core server/auth.cjs, #1578): Node is told to believe X-Noevia-Client-Ip
# only when the front reports client-address-header (it strips client copies of the header).
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES client-address-header" >/dev/null 2>&1
check "a front with client-address-header confirms the client address to Node only" 'grep -q "^node KCONF=1$" "$work/log" && grep -q "^front KCONF=$" "$work/log"'
reset; touch "$work/die-front"
run NOEVIA_FRONT_CLIENT_IP=1 >/dev/null 2>"$work/err"
check "a front without it leaves Node unconfirmed (an inherited value is dropped) and still starts" 'grep -q "^node KCONF=$" "$work/log" && grep -q "no client-address-header" "$work/err"'

# #2027: only the verified front can be supplied as the filesystem claim helper.
reset; touch "$work/die-front"
run NOEVIA_LEGACY_CLAIM_BIN=/untrusted/inherited STUB_FEATURES="$BASE_FEATURES legacy-root-claim" >/dev/null 2>&1
check "claim-capable front supplies its own absolute helper path to Node only" 'grep -Fxq "node LCLAIM=$work/noevia-server" "$work/log" && grep -qx "front LCLAIM=" "$work/log"'
reset; touch "$work/die-front"
run NOEVIA_LEGACY_CLAIM_BIN=/untrusted/inherited >/dev/null 2>&1
check "older front cannot pass an inherited claim helper path" 'grep -qx "node LCLAIM=" "$work/log" && grep -qx "front LCLAIM=" "$work/log"'

# #1822 regression: a front that dies at once must not cut a slow-starting Node's startup log short
# (the supervisor TERMs the survivor the moment one child exits).
reset; touch "$work/die-front"
run STUB_NODE_DELAY=0.4 >/dev/null 2>&1
check "a front dying at once does not truncate a slow Node's startup log" 'grep -q "^node WCONF= WRITES=unset$" "$work/log" && grep -q "^node KCONF=" "$work/log"'

# Feature ownership must agree in both directions before either process launches.
mkdir -p "$work/server"
printf '%s\n' "const setup = factory.createReadOnlyFeatures({});" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "native feature Core with old front refuses before launch" '[ $rc -eq 2 ] && grep -q "feature ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-feature-owner" >/dev/null 2>"$work/err"; rc=$?
check "matching native feature pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-feature-owner" >/dev/null 2>"$work/err"; rc=$?
check "native feature front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "feature ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
# Diary route ownership (sbstndalton/noevia#2185) must agree in both directions before launch.
printf '%s\n' "  if (require('./rust-diary.cjs').refuseOwned(req, res, {})) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "Diary-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "Diary route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-diary" >/dev/null 2>"$work/err"; rc=$?
check "matching native Diary pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-diary" >/dev/null 2>"$work/err"; rc=$?
check "rust-diary front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "Diary route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
# Model read route ownership (sbstndalton/noevia#2187) must agree in both directions before launch.
printf '%s\n' "  if (require('./rust-models.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "model-read-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "model read route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-model-reads" >/dev/null 2>"$work/err"; rc=$?
check "matching native model read pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-model-reads" >/dev/null 2>"$work/err"; rc=$?
check "rust-model-reads front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "model read route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "old model read pair (old Core, old front) still starts for rollback" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
# Project source read route ownership (sbstndalton/noevia#2191) must agree in both directions before launch.
printf '%s\n' "  if (require('./rust-project-reads.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "project-read-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "project source read ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-project-reads" >/dev/null 2>"$work/err"; rc=$?
check "matching native project source read pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-reads" >/dev/null 2>"$work/err"; rc=$?
check "rust-project-reads front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "project source read ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "old project source read pair (old Core, old front) still starts for rollback" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
# Project create/delete route ownership (sbstndalton/noevia#2191 round 2) must agree in both directions.
printf '%s\n' "  if (require('./rust-project-lifecycle.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "project-lifecycle-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "project create/delete ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-project-lifecycle" >/dev/null 2>"$work/err"; rc=$?
check "matching native project create/delete pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-lifecycle" >/dev/null 2>"$work/err"; rc=$?
check "rust-project-lifecycle front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "project create/delete ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "old project create/delete pair (old Core, old front) still starts for rollback" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
# Project storage write ownership (sbstndalton/noevia#2191 round 3) must agree in both directions.
printf '%s\n' "  kinds: require('./rust-project-storage.cjs').CORE_KINDS," > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "project-storage Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "project storage write ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-project-storage" >/dev/null 2>"$work/err"; rc=$?
check "matching native project storage pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-storage" >/dev/null 2>"$work/err"; rc=$?
check "rust-project-storage front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "project storage write ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "old project storage pair (old Core, old front) still starts for rollback" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
# Since noevia-core b6e2238 index.cjs loads the split through its outbox view.
storage_outbox_link="const indexOutbox = require('./rust-index-outbox.cjs').createIndexOutbox({});"
storage_outbox_body="const { CORE_KINDS } = require('./rust-project-storage.cjs');"
printf '%s\n' "$storage_outbox_link" > "$work/server/index.cjs"; printf '%s\n' "$storage_outbox_body" > "$work/server/rust-index-outbox.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-project-storage" >/dev/null 2>"$work/err"; rc=$?
check "a storage split loaded through the outbox view pairs with the native front" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset
run >/dev/null 2>"$work/err"; rc=$?
check "a storage split loaded through the outbox view refuses an old front" '[ $rc -eq 2 ] && grep -q "project storage write ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf '%s\n' "// $storage_outbox_body" > "$work/server/rust-index-outbox.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-storage" >/dev/null 2>"$work/err"; rc=$?
check "an outbox view naming the split only in a comment is no split (native front refused)" '[ $rc -eq 2 ] && grep -q "project storage write ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf '%s\n' "// $storage_outbox_link" > "$work/server/index.cjs"; printf '%s\n' "$storage_outbox_body" > "$work/server/rust-index-outbox.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-storage" >/dev/null 2>"$work/err"; rc=$?
check "an outbox view index.cjs does not load is no split (native front refused)" '[ $rc -eq 2 ] && grep -q "project storage write ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "an outbox view index.cjs does not load leaves an old pair that still starts" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
printf '%s\n' "  // kinds: require('./rust-project-storage.cjs').CORE_KINDS," > "$work/server/index.cjs"; rm -f "$work/server/rust-index-outbox.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-storage" >/dev/null 2>"$work/err"; rc=$?
check "a direct storage require only in a comment is no split (native front refused)" '[ $rc -eq 2 ] && grep -q "project storage write ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
# #2436: the boot-time check reads the code as the release assembler does: a require inside a string or a block comment that
# starts mid-line is no require, so such a Core does not pair with a native front.
for storage_fake in 'const keep = /* require('"'"'./rust-project-storage.cjs'"'"') */ 1;' 'const note = "require('"'"'./rust-project-storage.cjs'"'"')";' 'const note = `require('"'"'./rust-project-storage.cjs'"'"')`;' "const x = 1; // require('./rust-project-storage.cjs')"; do
  printf '%s\n' "$storage_fake" > "$work/server/index.cjs"
  reset
  run STUB_FEATURES="$BASE_FEATURES rust-project-storage" >/dev/null 2>"$work/err"; rc=$?
  check "a storage require that is only text (${storage_fake:0:34}...) is no split (native front refused)" '[ $rc -eq 2 ] && grep -q "project storage write ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
  reset; touch "$work/die-front"
  run >/dev/null 2>"$work/err"; rc=$?
  check "a storage require that is only text (${storage_fake:0:34}...) leaves an old pair that still starts" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
done
printf '%s\n' "const real = /* before */ require('./rust-project-storage.cjs'); // after" > "$work/server/index.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-project-storage" >/dev/null 2>"$work/err"; rc=$?
check "a real storage require with comments around it pairs with the native front" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
printf '%s\n' "const broken = require('./rust-project-storage.cjs'" "const s = \`unterminated" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "an index.cjs the tokenizer cannot read refuses before launch (never an old pair by accident)" '[ $rc -eq 2 ] && grep -q "project storage write ownership" "$work/err" && [ ! -s "$work/log" ]'
# The strict require reader is one function in two places: release assembly and this entrypoint.
check "core_requires in build/web-supervisor.sh is the release assembler's" '[ -n "$(sed -n "/^core_requires() {/,/^}/p" "$sup")" ] && [ "$(sed -n "/^core_requires() {/,/^}/p" "$sup")" = "$(sed -n "/^core_requires() {/,/^}/p" "$here/assemble-release.sh")" ]'
rm -f "$work/server/index.cjs"
# Project file delete ownership (sbstndalton/noevia#2191 round 3) must agree in both directions.
printf '%s\n' "  if (require('./rust-project-files.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "project-file-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "project file delete ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-project-files" >/dev/null 2>"$work/err"; rc=$?
check "matching native project file delete pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-files" >/dev/null 2>"$work/err"; rc=$?
check "rust-project-files front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "project file delete ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
# Document page reader ownership (sbstndalton/noevia#2191 round 4) must agree in both directions.
printf '%s\n' "  if (require('./rust-project-document-pages.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "document-pages-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "project document page reader ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-project-document-pages" >/dev/null 2>"$work/err"; rc=$?
check "matching native document page reader pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-document-pages" >/dev/null 2>"$work/err"; rc=$?
check "rust-project-document-pages front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "project document page reader ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
# Conversation import ownership (sbstndalton/noevia#2191 round 4) must agree in both directions.
printf '%s\n' "  if (require('./rust-conversation-import.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "conversation-import-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "conversation import ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-conversation-import" >/dev/null 2>"$work/err"; rc=$?
check "matching native conversation import pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-conversation-import" >/dev/null 2>"$work/err"; rc=$?
check "rust-conversation-import front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "conversation import ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
# Project document upload ownership (sbstndalton/noevia#2191 round 5) must agree in both directions.
printf '%s\n' "  if (require('./rust-project-documents.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "document-upload-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "project document upload ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-document-extraction rust-project-documents" >/dev/null 2>"$work/err"; rc=$?
check "matching native document upload pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-document-extraction rust-project-documents" >/dev/null 2>"$work/err"; rc=$?
check "rust-project-documents front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "project document upload ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
# Source job ownership (sbstndalton/noevia#2191 round 6) must agree in both directions.
printf '%s\n' "  if (require('./rust-source-jobs.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "source-job-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "source job ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-source-jobs" >/dev/null 2>"$work/err"; rc=$?
check "matching native source job pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-source-jobs" >/dev/null 2>"$work/err"; rc=$?
check "rust-source-jobs front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "source job ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
# Project source operations ownership (sbstndalton/noevia#2191 round 8) must agree in both directions.
printf '%s\n' "  if (require('./rust-project-source-work.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "source-work-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "project source operations ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-project-source-work" >/dev/null 2>"$work/err"; rc=$?
check "matching native source operations pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
# A matching pair whose Core still ships any piece of the worker path is refused: the pair is read, not just
# its two switches (so the case above is a control with something to be refused for).
for worker_file in source-work.cjs folder-import.cjs pdf-reduce.cjs; do
  reset; : > "$work/server/$worker_file"
  run STUB_FEATURES="$BASE_FEATURES rust-project-source-work" >/dev/null 2>"$work/err"; rc=$?
  check "a native source operations pair whose Core keeps server/$worker_file refuses before launch" '[ $rc -eq 2 ] && grep -q "project source operations ownership mismatch" "$work/err" && grep -q "'"$worker_file"'" "$work/err" && [ ! -s "$work/log" ]'
  rm -f "$work/server/$worker_file"
done
mkdir -p "$work/server/routes"
printf '%s\n' "if (req.headers['x-noevia-source-work']) {}" > "$work/server/routes/projects.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-source-work" >/dev/null 2>"$work/err"; rc=$?
check "a native source operations pair whose Core still answers the worker header refuses before launch" '[ $rc -eq 2 ] && grep -q "still answers the worker call" "$work/err" && [ ! -s "$work/log" ]'
rm -f "$work/server/routes/projects.cjs"
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-project-source-work" >/dev/null 2>"$work/err"; rc=$?
check "rust-project-source-work front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "project source operations ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
# The host-wide large-document lock (sbstndalton/noevia#2191 round 7, #697) must agree in both directions.
printf '%s\n' "const fileLock = require('./large-document-file-lock.cjs');" > "$work/server/large-document-lock.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "host-lock Core with an in-process-lock front refuses before launch" '[ $rc -eq 2 ] && grep -q "large-document lock mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-large-document-host-lock" >/dev/null 2>"$work/err"; rc=$?
check "matching host large-document lock pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/large-document-lock.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-large-document-host-lock" >/dev/null 2>"$work/err"; rc=$?
check "host-lock front with an in-process-lock Core refuses before launch" '[ $rc -eq 2 ] && grep -q "large-document lock mismatch" "$work/err" && [ ! -s "$work/log" ]'
# F1 reads the actual export; duplicate and unknown runtime tokens must refuse.
printf '%s\n' "module.exports = { RUST_AUTO_ROLES_WRITE_OWNED: 'rust-auto-roles-write' };" > "$work/server/rust-auto-roles-write.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "auto-roles write: new Core refuses old front" '[ $rc -eq 2 ] && grep -q "auto-roles write" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-auto-roles-write" >/dev/null 2>"$work/err"; rc=$?
check "auto-roles write: paired export starts both processes" '[ $rc -eq 3 ] && grep -q "^node " "$work/log" && grep -q "^front " "$work/log"'
rm -f "$work/server/rust-auto-roles-write.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-auto-roles-write" >/dev/null 2>"$work/err"; rc=$?
check "auto-roles write: new front refuses old Core" '[ $rc -eq 2 ] && grep -q "auto-roles write" "$work/err" && [ ! -s "$work/log" ]'
for malformed in absent unknown duplicate comment template invalid; do
  for front in old new; do
    case "$malformed" in
      absent) printf "%s\n" "module.exports = {};" ;;
      unknown) printf "%s\n" "module.exports = { RUST_AUTO_ROLES_WRITE_OWNED: 'rust-auto-roles-write-v2' };" ;;
      duplicate) printf "%s\n" "module.exports = { RUST_AUTO_ROLES_WRITE_OWNED: 'rust-auto-roles-write' }; const other = 'rust-auto-roles-write';" ;;
      comment) printf "%s\n" "/* module.exports = { RUST_AUTO_ROLES_WRITE_OWNED: 'rust-auto-roles-write' }; */" ;;
      template) printf '%s\n' 'const text = `not an export; "rust-auto-roles-write"`;' ;;
      invalid) printf '%s\n' 'module.exports = {' ;;
    esac > "$work/server/rust-auto-roles-write.cjs"
    features="$BASE_FEATURES"; [ "$front" = old ] || features="$features rust-auto-roles-write"
    reset
    run STUB_FEATURES="$features" >/dev/null 2>"$work/err"; rc=$?
    check "auto-roles write: $malformed Core marker refuses with $front front" '[ $rc -eq 2 ] && grep -q "auto-roles write" "$work/err" && [ ! -s "$work/log" ]'
  done
done
for core in old new; do
  rm -f "$work/server/rust-auto-roles-write.cjs"
  [ "$core" = old ] || printf "%s\n" "module.exports = { RUST_AUTO_ROLES_WRITE_OWNED: 'rust-auto-roles-write' };" > "$work/server/rust-auto-roles-write.cjs"
  for markers in 'rust-auto-roles-write-v2' 'rust-auto-roles-write rust-auto-roles-write' 'rust-auto-roles-write rust-auto-roles-write-v2'; do
    reset
    run STUB_FEATURES="$BASE_FEATURES $markers" >/dev/null 2>"$work/err"; rc=$?
    check "auto-roles write: malformed front tokens refuse with $core Core ($markers)" '[ $rc -eq 2 ] && grep -q "auto-roles write" "$work/err" && [ ! -s "$work/log" ]'
  done
done
rm -f "$work/server/rust-auto-roles-write.cjs"
printf '%s\n' "module.exports = { get RUST_AUTO_ROLES_WRITE_OWNED() { for (;;) {} } };" > "$work/server/rust-auto-roles-write.cjs"
reset
started=$(date +%s)
run STUB_FEATURES="$BASE_FEATURES rust-auto-roles-write" >/dev/null 2>"$work/err"; rc=$?
elapsed=$(( $(date +%s) - started ))
check "auto-roles Core whose export never returns refuses within the bound" '[ $rc -eq 2 ] && grep -q "auto-roles write" "$work/err" && [ ! -s "$work/log" ] && [ $elapsed -lt 30 ]'
rm -f "$work/server/rust-auto-roles-write.cjs"
# The public pages and the plugin directory (sbstndalton/noevia#2190): two pairs, each checked in
# both directions and independently of the other (one group may roll back alone).
for pair in "rust-preset-read.cjs rust-preset-read preset GET" "rust-calibration-routes.cjs rust-calibration-routes calibration start/read" "rust-idle-unload-read.cjs rust-idle-unload-read idle unload read" "rust-model-manager-scan.cjs rust-model-manager-scan model folder scan read" "rust-autotune-resume.cjs rust-autotune-resume auto-tune resume" "rust-autotune-cancel.cjs rust-autotune-cancel auto-tune cancellation" "rust-autotune-read.cjs rust-autotune-read auto-tune status GET" "rust-tool-approvals.cjs rust-tool-approvals tool approval decision" "rust-public-pages.cjs rust-public-pages public page" "rust-task-reads.cjs rust-task-reads task read" "rust-autotune-settings.cjs rust-autotune-settings auto-tune settings" "rust-calibration-cancel.cjs rust-calibration-cancel calibration cancellation" "rust-autotune-clear.cjs rust-autotune-clear autotune dismissal" "rust-model-state-reads.cjs rust-model-state-reads model state read" "rust-plugin-directory.cjs rust-plugin-directory plugin directory" "rust-decision-settings.cjs rust-decision-settings decision settings" "rust-storage-integrations.cjs rust-storage-integrations storage integration" "rust-vault-mirror-preferences.cjs rust-vault-mirror-preferences vault mirror preference" "rust-storage-connection.cjs rust-storage-connection storage connection" "rust-provider-test.cjs rust-provider-test provider test" "rust-chatgpt-oauth.cjs rust-chatgpt-oauth ChatGPT sign-in" "rust-provider-models.cjs rust-provider-models provider model list" "rust-providers.cjs rust-providers provider registry" "rust-providers-reseal.cjs rust-providers-reseal provider key reseal" "rust-google-drive.cjs rust-google-drive Google Drive" "rust-offsite-backup.cjs rust-offsite-backup off-site backup" "rust-mcp-credentials.cjs rust-mcp-credentials MCP credential" "rust-health.cjs rust-health health check" "rust-auto-roles.cjs rust-auto-roles auto-roles read" "rust-workspace.cjs rust-workspace workspace list" "rust-diary-routes.cjs rust-diary-routes Diary connector and recovery" "rust-diary-local-exchange.cjs rust-diary-local-exchange Diary local exchange" "rust-mcp-directory.cjs rust-mcp-directory MCP directory" "rust-toolbox-picker.cjs rust-toolbox-picker toolbox picker" "rust-toolboxes-permitted.cjs rust-toolboxes-permitted permitted tools" "rust-connectors.cjs rust-connectors connectors" "rust-project-config.cjs rust-project-config project configuration" "rust-admin-users.cjs rust-admin-users account deletion" "rust-research.cjs rust-research deep research" "rust-chat-search.cjs rust-chat-search chat search" "rust-chat-export.cjs rust-chat-export chat download" "rust-autotune-untuned.cjs rust-autotune-untuned untuned discovery" "rust-model-evidence-recheck.cjs rust-model-evidence-recheck model evidence recheck" "rust-model-assignments.cjs rust-model-assignments model assignments read" "rust-model-downloads-read.cjs rust-model-downloads-read model download GET"; do
  read -r p_marker p_cap p_label <<<"$pair"
  printf '%s\n' "  if (require('./$p_marker').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
  reset
  run >/dev/null 2>"$work/err"; rc=$?
  check "$p_label: refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "$p_label route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
  reset; touch "$work/die-front"
  run STUB_FEATURES="$BASE_FEATURES $p_cap" >/dev/null 2>"$work/err"; rc=$?
  check "$p_label: matching native pair starts both processes (the other group old/old)" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
  rm "$work/server/index.cjs"
  reset
  run STUB_FEATURES="$BASE_FEATURES $p_cap" >/dev/null 2>"$work/err"; rc=$?
  check "$p_label: native front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "$p_label route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
done
# Inference machines pair on Core's exported client marker, not an index.cjs require (noevia-core 16e260f).
machines_label="inference machines route ownership mismatch"
printf '%s\n' "const MACHINES_CLIENT_MARKER = 'noevia-inference-machines-client/1';" "module.exports = { MACHINES_CLIENT_MARKER };" > "$work/server/rust-inference-machines.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "inference machines: marked Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "$machines_label" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-inference-machines" >/dev/null 2>"$work/err"; rc=$?
check "inference machines: marked Core with the native front starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
printf '%s\n' "const MACHINES_CLIENT_MARKER = 'noevia-inference-machines-client/2';" "module.exports = { MACHINES_CLIENT_MARKER };" > "$work/server/rust-inference-machines.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-inference-machines" >/dev/null 2>"$work/err"; rc=$?
check "inference machines: an unknown marker is no native Core (native front refused)" '[ $rc -eq 2 ] && grep -q "$machines_label" "$work/err" && [ ! -s "$work/log" ]'
printf '%s\n' "// const MACHINES_CLIENT_MARKER = 'noevia-inference-machines-client/1';" "module.exports = {};" > "$work/server/rust-inference-machines.cjs"
printf '%s\n' "  if (require('./rust-inference-machines.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-inference-machines" >/dev/null 2>"$work/err"; rc=$?
check "inference machines: an index.cjs require without the exported marker is no native Core" '[ $rc -eq 2 ] && grep -q "$machines_label" "$work/err" && [ ! -s "$work/log" ]'
rm -f "$work/server/rust-inference-machines.cjs" "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-inference-machines" >/dev/null 2>"$work/err"; rc=$?
check "inference machines: native front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "$machines_label" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "inference machines: old pair still starts for rollback" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
# Chat port S4: the framing suggestion pair, in both directions (its own loop, beside the list above).
for pair in "rust-chat-framing-suggest.cjs rust-chat-framing-suggest framing suggestion"; do
  read -r p_marker p_cap p_label <<<"$pair"
  printf '%s\n' "  if (require('./$p_marker').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
  reset
  run >/dev/null 2>"$work/err"; rc=$?
  check "$p_label: refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "$p_label route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
  reset; touch "$work/die-front"
  run STUB_FEATURES="$BASE_FEATURES $p_cap" >/dev/null 2>"$work/err"; rc=$?
  check "$p_label: matching native pair starts both processes (the other group old/old)" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
  rm "$work/server/index.cjs"
  reset
  run STUB_FEATURES="$BASE_FEATURES $p_cap" >/dev/null 2>"$work/err"; rc=$?
  check "$p_label: native front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "$p_label route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
done
printf '%s\n' "  if (require('./rust-public-pages.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-plugin-directory.cjs').refuseOwned(req, res, {})) return;" > "$work/server/index.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-public-pages rust-plugin-directory" >/dev/null 2>"$work/err"; rc=$?
check "both #2190 pairs native start both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
# Round 2 (#2190): the decision settings pair beside the round 1 pairs, and alone.
printf '%s\n' "  if (require('./rust-public-pages.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-plugin-directory.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-decision-settings.cjs').refuseOwned(req, res, {})) return;" > "$work/server/index.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-public-pages rust-plugin-directory rust-decision-settings" >/dev/null 2>"$work/err"; rc=$?
check "all three #2190 pairs native start both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset
run STUB_FEATURES="$BASE_FEATURES rust-public-pages rust-plugin-directory" >/dev/null 2>"$work/err"; rc=$?
check "decision settings Core without the front capability refuses even with the other pairs native" '[ $rc -eq 2 ] && grep -q "decision settings route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm "$work/server/index.cjs"
# Round 3 (#2190): the storage integration pair beside the earlier pairs, and alone.
printf '%s\n' "  if (require('./rust-public-pages.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-plugin-directory.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-decision-settings.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-storage-integrations.cjs').refuseOwned(req, res, {})) return;" > "$work/server/index.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-public-pages rust-plugin-directory rust-decision-settings rust-storage-integrations" >/dev/null 2>"$work/err"; rc=$?
check "all four #2190 pairs native start both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset
run STUB_FEATURES="$BASE_FEATURES rust-public-pages rust-plugin-directory rust-decision-settings" >/dev/null 2>"$work/err"; rc=$?
check "storage integration Core without the front capability refuses even with the other pairs native" '[ $rc -eq 2 ] && grep -q "storage integration route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm "$work/server/index.cjs"
# Round 3 (#2190): the vault-mirror preference pair beside the storage pair, and alone.
printf '%s\n' "  if (require('./rust-storage-integrations.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-vault-mirror-preferences.cjs').refuseOwned(req, res, {})) return;" > "$work/server/index.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-storage-integrations rust-vault-mirror-preferences" >/dev/null 2>"$work/err"; rc=$?
check "the storage and vault-mirror pairs native start both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset
run STUB_FEATURES="$BASE_FEATURES rust-storage-integrations" >/dev/null 2>"$work/err"; rc=$?
check "vault mirror Core without the front capability refuses beside a native storage pair" '[ $rc -eq 2 ] && grep -q "vault mirror preference route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm "$work/server/index.cjs"

# Round 4 (#2190): the storage connection pair beside the storage integration pair, and alone.
printf '%s\n' "  if (require('./rust-storage-integrations.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-storage-connection.cjs').refuseOwned(req, res, {})) return;" > "$work/server/index.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-storage-integrations rust-storage-connection" >/dev/null 2>"$work/err"; rc=$?
check "the storage integration and connection pairs native start both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset
run STUB_FEATURES="$BASE_FEATURES rust-storage-integrations" >/dev/null 2>"$work/err"; rc=$?
check "storage connection Core without the front capability refuses beside a native integration pair" '[ $rc -eq 2 ] && grep -q "storage connection route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm "$work/server/index.cjs"

# Round 4 (#2190): the provider test pair beside the storage connection pair, and alone.
printf '%s\n' "  if (require('./rust-storage-connection.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-provider-test.cjs').refuseOwned(req, res, {})) return;" > "$work/server/index.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-storage-connection rust-provider-test" >/dev/null 2>"$work/err"; rc=$?
check "the storage connection and provider test pairs native start both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset
run STUB_FEATURES="$BASE_FEATURES rust-storage-connection" >/dev/null 2>"$work/err"; rc=$?
check "provider test Core without the front capability refuses beside a native connection pair" '[ $rc -eq 2 ] && grep -q "provider test route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm "$work/server/index.cjs"
# Model sizing route ownership (sbstndalton/noevia#2189) must agree in both directions before launch,
# separately from the #2187 model reads (each generation pairs on its own).
printf '%s\n' "  if (require('./rust-model-sizing.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "model-sizing-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "model sizing route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-model-sizing" >/dev/null 2>"$work/err"; rc=$?
check "matching native model sizing pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
printf '%s\n' "  if (require('./rust-models.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" "  if (require('./rust-model-sizing.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-model-reads" >/dev/null 2>"$work/err"; rc=$?
check "an M2-A Core with an M1-only front refuses before launch" '[ $rc -eq 2 ] && grep -q "model sizing route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-model-reads rust-model-sizing" >/dev/null 2>"$work/err"; rc=$?
check "the M1 and M2-A Core with a front that has both starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
printf '%s\n' "  if (require('./rust-models.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-model-reads rust-model-sizing" >/dev/null 2>"$work/err"; rc=$?
check "an M2-A front beside an M1-only Core refuses before launch" '[ $rc -eq 2 ] && grep -q "model sizing route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-model-sizing" >/dev/null 2>"$work/err"; rc=$?
check "rust-model-sizing front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "model sizing route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "old model sizing pair (old Core, old front) still starts for rollback" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'

# Model maintenance route ownership (sbstndalton/noevia#2210) must agree in both directions before launch,
# separately from the model reads (#2187) and the sizing reads (#2189).
printf '%s\n' "  if (require('./rust-model-maintenance.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "model-maintenance-refusing Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "model maintenance route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-model-maintenance" >/dev/null 2>"$work/err"; rc=$?
check "matching native model maintenance pair starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
printf '%s\n' "  if (require('./rust-models.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" "  if (require('./rust-model-sizing.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-model-reads rust-model-sizing rust-model-maintenance" >/dev/null 2>"$work/err"; rc=$?
check "a maintenance front beside a Core with only the reads and sizing refuses before launch" '[ $rc -eq 2 ] && grep -q "model maintenance route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf '%s\n' "  if (require('./rust-models.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" "  if (require('./rust-model-sizing.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" "  if (require('./rust-model-maintenance.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;" > "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-model-reads rust-model-sizing" >/dev/null 2>"$work/err"; rc=$?
check "a maintenance Core beside a front with only the reads and sizing refuses before launch" '[ $rc -eq 2 ] && grep -q "model maintenance route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-model-reads rust-model-sizing rust-model-maintenance" >/dev/null 2>"$work/err"; rc=$?
check "reads, sizing and maintenance on both sides start both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-model-maintenance" >/dev/null 2>"$work/err"; rc=$?
check "rust-model-maintenance front with old Core refuses before launch" '[ $rc -eq 2 ] && grep -q "model maintenance route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "old model maintenance pair (old Core, old front) still starts for rollback" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'

# Embedding background: one-way guard; old Core never authorizes native work.
printf '%s\n' "module.exports = { RUST_EMBEDDING_OWNED: 'rust-embedding-background-v1' };" > "$work/server/rust-embedding-background.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "embedding Core with old front refuses before launch" '[ $rc -eq 2 ] && grep -q "requires rust-embedding-background-v1" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-embedding-background-v1" >/dev/null 2>"$work/err"; rc=$?
check "paired embedding Core/front starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/rust-embedding-background.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-embedding-background-v1" >/dev/null 2>"$work/err"; rc=$?
check "new embedding front with old Core starts for proof-gated legacy mode" '[ $rc -eq 3 ] && grep -q "^node " "$work/log"'
reset
mkdir -p "$work/server/ui-data"
(exec 8>"$work/server/ui-data/embedding-pair.lock"; flock -x 8; touch "$work/pair-held"; while [ -f "$work/pair-held" ]; do sleep 0.05; done) &
pair_holder=$!
for _ in $(seq 1 100); do [ -f "$work/pair-held" ] && break; sleep 0.05; done
run >/dev/null 2>"$work/err"; rc=$?
check "replacement pair refuses until previous pair is quiescent" '[ $rc -eq 2 ] && grep -q "not quiescent" "$work/err" && [ ! -s "$work/log" ]'
rm "$work/pair-held"; wait "$pair_holder"

# The chat journal tail and the mirror and brain schedules (rust-chat-mirror-v1): both sides together or neither.
printf '%s\n' "module.exports = { RUST_CHAT_MIRROR_OWNED: 'rust-chat-mirror-v1' };" > "$work/server/rust-chat-mirror.cjs"
printf '%s\n' "const chatMirror = require('./rust-chat-mirror.cjs');" > "$work/server/index.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "a chat mirror Core beside an old front refuses before launch (the journal would go unread)" '[ $rc -eq 2 ] && grep -q "chat mirror schedule ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-chat-mirror-v1" >/dev/null 2>"$work/err"; rc=$?
check "a paired chat mirror Core and front start both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset
run STUB_FEATURES="rust-chat-mirror-v1x $BASE_FEATURES" >/dev/null 2>"$work/err"; rc=$?
check "a lookalike capability name is not the capability" '[ $rc -eq 2 ] && grep -q "chat mirror schedule ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
printf '%s\n' "module.exports = { RUST_CHAT_MIRROR_OWNED: 'something-else' };" > "$work/server/rust-chat-mirror.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-chat-mirror-v1" >/dev/null 2>"$work/err"; rc=$?
check "an index.cjs that requires the module without its marker refuses before launch" '[ $rc -eq 2 ] && grep -q "invalid chat mirror ownership marker" "$work/err" && [ ! -s "$work/log" ]'
rm "$work/server/rust-chat-mirror.cjs" "$work/server/index.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-chat-mirror-v1" >/dev/null 2>"$work/err"; rc=$?
check "a chat mirror front beside an old Core refuses before launch (a second schedule would run)" '[ $rc -eq 2 ] && grep -q "chat mirror schedule ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"; rc=$?
check "the old chat mirror pair (old Core, old front) still starts for rollback" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'

# The preset reload baseline (noevia-rs model_maint/reload.rs): a bridge Core needs rust-preset-baseline;
# a rust-preset-baseline front beside an older Core is shared mode and starts.
printf '%s\n' "const PRESET_BASELINE_BRIDGE = 'noevia-preset-baseline-bridge/1';" > "$work/server/preset-reload.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "a preset-baseline bridge Core with an old front refuses before launch" '[ $rc -eq 2 ] && grep -q "has no rust-preset-baseline" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-preset-baseline" >/dev/null 2>"$work/err"; rc=$?
check "a preset-baseline bridge Core with a rust-preset-baseline front starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
rm "$work/server/preset-reload.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-preset-baseline" >/dev/null 2>"$work/err"; rc=$?
check "a rust-preset-baseline front beside an older Core (shared mode) starts both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'

# Round 5 (#2190): the ChatGPT sign-in pair beside the provider test pair, and alone.
printf '%s\n' "  if (require('./rust-provider-test.cjs').refuseOwned(req, res, {})) return;" "  if (require('./rust-chatgpt-oauth.cjs').refuseOwned(req, res, {})) return;" > "$work/server/index.cjs"
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-provider-test rust-chatgpt-oauth" >/dev/null 2>"$work/err"; rc=$?
check "the provider test and ChatGPT sign-in pairs native start both processes" '[ $rc -eq 3 ] && grep -q "^front " "$work/log" && grep -q "^node " "$work/log"'
reset
run STUB_FEATURES="$BASE_FEATURES rust-provider-test" >/dev/null 2>"$work/err"; rc=$?
check "ChatGPT sign-in Core without the front capability refuses beside a native provider test pair" '[ $rc -eq 2 ] && grep -q "ChatGPT sign-in route ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
rm "$work/server/index.cjs"

# --- Process lifecycle -----------------------------------------------------------------------
reset
(run UI_PORT=8021 UI_HOST=0.0.0.0 COWORK_DAV_PORT=0 >/dev/null 2>"$work/err"; echo $? > "$work/rc") &
wait_log "^front" && wait_log "^node"
check "Node on loopback UI_PORT+1000" 'grep -q "^node UI_HOST=127.0.0.1 UI_PORT=9021 " "$work/log"'
check "the front on UI_HOST:UI_PORT with Node as upstream" 'grep -q "^front UI_HOST=0.0.0.0 UI_PORT=8021 UPSTREAM=http://127.0.0.1:9021 " "$work/log"'
touch "$work/die-front"
for _ in $(seq 1 100); do [ -s "$work/rc" ] && break; sleep 0.05; done
check "the front dying stops Node" 'grep -q "^node TERM" "$work/log"'
check "...and the container exits non-zero" '[ "$(cat "$work/rc")" = 3 ]'

reset
(run UI_PORT=8021 >/dev/null 2>&1; echo $? > "$work/rc") &
wait_log "^front" && wait_log "^node"
touch "$work/die-node"
for _ in $(seq 1 100); do [ -s "$work/rc" ] && break; sleep 0.05; done
check "Node dying stops the front, non-zero exit" 'grep -q "^front TERM" "$work/log" && [ "$(cat "$work/rc")" = 3 ]'

reset
(cd "$work" && exec env NOEVIA_FRONT=rust NOEVIA_SERVER_BIN="$work/noevia-server" UI_PORT=8021 COWORK_DAV_PORT=8040 STUB_FRONT_DRAIN=1 bash "$sup" >/dev/null 2>"$work/err") &
pid=$!
wait_log "^front" && wait_log "^node"
check "with DAV on, Node keeps UI_HOST (default 0.0.0.0) and says so" 'grep -q "^node UI_HOST=0.0.0.0 UI_PORT=9021 " "$work/log" && grep -q "not loopback only" "$work/err"'
kill -TERM "$pid"; wait "$pid"; rc=$?
check "docker stop (SIGTERM) stops both and exits 0" '[ $rc -eq 0 ] && grep -q "^node TERM" "$work/log" && grep -q "^front TERM" "$work/log"'

check "rollback drains and joins the front before stopping Core" 'awk "/^front JOINED$/ { joined=1 } /^node TERM$/ { if (!joined) exit 1; node=1 } END { if (!node || !joined) exit 1 }" "$work/log"'

reset
(cd "$work" && exec env NOEVIA_FRONT=rust NOEVIA_SERVER_BIN="$work/noevia-server" UI_PORT=8021 STUB_FRONT_STUCK=1 STUB_NODE_DRAIN=1 bash "$sup" >/dev/null 2>"$work/err") &
pid=$!
wait_log "^front KCONF=" && wait_log "^node KCONF="
front_child="$(sed -n 's/^front PID=//p' "$work/log")"
stop_started=$SECONDS
kill -TERM "$pid"; wait "$pid"; rc=$?
stop_elapsed=$((SECONDS - stop_started))
check "stuck front is killed and joined before Core shutdown" '[ $rc -eq 0 ] && grep -q "front stop deadline reached" "$work/err" && ! kill -0 "$front_child" 2>/dev/null && awk "/^front TERM$/ { front=1 } /^node TERM$/ { if (!front) exit 1; node=1 } END { if (!node) exit 1 }" "$work/log"'
check "Core shutdown hooks finish inside the default Docker stop budget" '[ "$stop_elapsed" -lt 10 ] && grep -q "^node HOOKS-DONE$" "$work/log"'

# Dedicated sharing moves as an independently paired runtime owner.
printf '%s\n' "const RUST_DAV_LISTENER_OWNED='rust-dav-listener-v1'; module.exports={RUST_DAV_LISTENER_OWNED};" > "$work/server/rust-dav-listener.cjs"
reset
run >/dev/null 2>"$work/err"; rc=$?
check "native DAV Core refuses a front without the listener" '[ $rc -eq 2 ] && grep -q "DAV listener ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run STUB_FEATURES="$BASE_FEATURES rust-dav-listener-v1" COWORK_DAV_PORT=8031 UI_HOST=192.0.2.7 >/dev/null 2>"$work/err"; rc=$?
check "native DAV pair retains the front bind while keeping Node loopback-only" '[ $rc -eq 3 ] && grep -q "^node UI_HOST=127.0.0.1 UI_PORT=9021 " "$work/log" && grep -q "^front UI_HOST=192.0.2.7 UI_PORT=" "$work/log"'
rm "$work/server/rust-dav-listener.cjs"
reset
run STUB_FEATURES="$BASE_FEATURES rust-dav-listener-v1" >/dev/null 2>"$work/err"; rc=$?
check "native DAV front refuses an old Core listener" '[ $rc -eq 2 ] && grep -q "DAV listener ownership mismatch" "$work/err" && [ ! -s "$work/log" ]'

# port-15 step C: NOEVIA_RUST_TURN_FENCE is one .env key read by both processes, and the turn fence's Node-restart wipe
# needs ONE Node process at a time: the pair runs exactly one Node, Node's exit stops the front (a new pair, with a new
# Node, starts only after both exited and the pair lock is free), so an old and a new Node never overlap.
reset
(run UI_PORT=8021 NOEVIA_RUST_TURN_FENCE=1 >/dev/null 2>&1; echo $? > "$work/rc") &
wait_log "^front KCONF=" && wait_log "^node KCONF="
touch "$work/die-node"
for _ in $(seq 1 100); do [ -s "$work/rc" ] && break; sleep 0.05; done
check "turn fence: the switch reaches both processes" 'grep -q "^node TFENCE=1$" "$work/log" && grep -q "^front TFENCE=1$" "$work/log"'
check "turn fence: one Node per pair, and Node's exit stops the front (no overlapping Node)" '[ "$(grep -c "^node PID=" "$work/log")" = 1 ] && [ "$(grep -c "^front PID=" "$work/log")" = 1 ] && grep -q "^front TERM" "$work/log" && [ "$(cat "$work/rc")" = 3 ]'


# sbstndalton/noevia#4174: a front lacking store-token-fd in --features is refused before either process starts.
reset
run STUB_FEATURES="$(without store-token-fd)" >/dev/null 2>"$work/err"; rc=$?
check "front lacking store-token-fd refuses with update the paired image (#4174)" '[ $rc -eq 2 ] && grep -q "store-token-fd" "$work/err" && grep -q "update the paired image" "$work/err" && [ ! -s "$work/log" ]'

# sbstndalton/noevia#4174: store secret arrives via fd (never env) and Code spawn mode is refused without opt-in.
reset; touch "$work/die-front"
run UI_PORT=8021 NOEVIA_PROJECT_STORE_TOKEN=inherited-secret-0123456789abcdef0123456789 NOEVIA_PROJECT_STORE_TOKEN_FD=99 NOEVIA_PROJECT_STORE_TOKEN_FILE=/tmp/inherited >/dev/null 2>"$work/err"; rc=$?
check "store secret arrives via fd with NOEVIA_PROJECT_STORE_TOKEN unset in child env (#4174)" '[ $rc -eq 3 ] && grep -Eq "^node STOKENV=unset STOKFD=[0-9]+ STOKVAL=[0-9a-f]{64}$" "$work/log" && grep -Eq "^front STOKENV=unset STOKFD=[0-9]+ STOKVAL=[0-9a-f]{64}$" "$work/log" && [ "$(sed -n "s/^node STOKENV=unset STOKFD=[0-9]* STOKVAL=//p" "$work/log")" = "$(sed -n "s/^front STOKENV=unset STOKFD=[0-9]* STOKVAL=//p" "$work/log")" ]'

# Slice 3a nit: an inherited owner-loop secret (any spelling) never reaches Core or the front under the shell supervisor.
reset; touch "$work/die-front"
run UI_PORT=8021 NOEVIA_OWNER_LOOP_SECRET=inherited-0123456789abcdef0123456789abcdef NOEVIA_OWNER_LOOP_SECRET_FILE=/tmp/inherited NOEVIA_OWNER_LOOP_SECRET_FD=9 NOEVIA_OWNER_LOOP_SIGNING_KEY=inherited-sign-0123456789abcdef0123456789abcdef NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE=/tmp/inherited-sign NOEVIA_OWNER_LOOP_SIGNING_KEY_FD=7 NOEVIA_OWNER_LOOP_VERIFY_KEY=inherited-ver-0123456789abcdef0123456789abcdef NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE=/tmp/inherited-ver NOEVIA_OWNER_LOOP_VERIFY_KEY_FD=8 >/dev/null 2>"$work/err"; rc=$?
check "inherited NOEVIA_OWNER_LOOP_{SECRET,SIGNING_KEY,VERIFY_KEY}* are scrubbed before Core and the front start" '[ $rc -eq 3 ] && grep -q "^node OLSECRET=unset OLFILE=unset OLFD=unset OLSIGN=unset OLSIGNFILE=unset OLSIGNFD=unset OLVER=unset OLVERFILE=unset OLVERFD=unset$" "$work/log" && grep -q "^front OLSECRET=unset OLFILE=unset OLFD=unset OLSIGN=unset OLSIGNFILE=unset OLSIGNFD=unset OLVER=unset OLVERFILE=unset OLVERFD=unset$" "$work/log" && ! grep -q "inherited-" "$work/log"'

reset
run UI_PORT=8021 CODE_HARNESS_COMMAND=opencode >/dev/null 2>"$work/err"; rc=$?
check "CODE_HARNESS_COMMAND without CODE_HARNESS_ENDPOINT is refused (#4174)" '[ $rc -eq 2 ] && grep -q "CODE_HARNESS_ENDPOINT" "$work/err" && [ ! -s "$work/log" ]'

reset; touch "$work/die-front"
run UI_PORT=8021 CODE_HARNESS_COMMAND=opencode CODE_HARNESS_ENDPOINT=code-sandbox:8030 >/dev/null 2>"$work/err"; rc=$?
check "CODE_HARNESS_ENDPOINT (socket mode) starts cleanly even when CODE_HARNESS_COMMAND is set (#4174)" '[ $rc -eq 3 ] && ! grep -q "NOEVIA_ALLOW_UNSAFE_CODE_SPAWN" "$work/err" && grep -q "^front SSTORE=" "$work/log"'

reset; touch "$work/die-front"
run UI_PORT=8021 CODE_HARNESS_COMMAND=opencode NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1 >/dev/null 2>"$work/err"; rc=$?
check "NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1 allows spawn mode with a warning (#4174)" '[ $rc -eq 3 ] && grep -q "WARNING: NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1" "$work/err" && grep -q "^front SSTORE=" "$work/log"'

reset
run UI_PORT=8021 NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=yes >/dev/null 2>"$work/err"; rc=$?
check "invalid NOEVIA_ALLOW_UNSAFE_CODE_SPAWN is refused (#4174)" '[ $rc -eq 2 ] && grep -q "NOEVIA_ALLOW_UNSAFE_CODE_SPAWN must be" "$work/err" && [ ! -s "$work/log" ]'


# sbstndalton/noevia#4174 (r2): production-path test — real bash web-supervisor.sh driving real Node
# (running core/server/project-store-client.cjs takeTokenFromEnv) + a front stub that inspects
# /proc before reading its own fd 7:
#   - /proc/<sup_pid>/environ and /proc/<node_pid>/environ are genuinely readable (contain sentinel)
#     and hold ZERO bytes of the store secret;
#   - supervisor's own fd 7 is closed after spawning both children;
#   - front cannot see Node's pipe in /proc/<node_pid>/fd (and gets its own distinct pipe inode);
#   - real Node's spawned child cannot read the secret from env, /proc/$PPID/environ, or /proc/*/fd.
if [ -r /proc/self/environ ]; then
  p4174="$(mktemp -d "${TMPDIR:-/tmp}/web-sup-prod-4174.XXXXXX")"
  mkdir -p "$p4174/server/ui-data" "$p4174/bin"
  cat > "$p4174/server/index.cjs" <<'NODEJS'
'use strict';
const fs = require('node:fs');
const cp = require('node:child_process');
const path = require('node:path');
const psc = require(path.join(process.env.PROD_HERE, '../../core/server/project-store-client.cjs'));
const origFd = process.env.NOEVIA_PROJECT_STORE_TOKEN_FD;
const secret = psc.takeTokenFromEnv(process.env);
let fdClosed = false;
try { fs.fstatSync(Number(origFd)); } catch (e) { fdClosed = e && e.code === 'EBADF'; }
const childEnv = cp.execFileSync('/usr/bin/env', ['bash', '-c', [
  'tr "\\0" "\\n" < "/proc/$PPID/environ"',
  'if [ -e "/proc/self/fd/$1" ]; then echo "CHILD_FD=OPEN"; else echo "CHILD_FD=CLOSED"; fi',
].join('\n'), '_', String(origFd)], { encoding: 'utf8' });
fs.writeFileSync(path.join(process.env.PROD_DIR, 'node-report.json'), JSON.stringify({
  pid: process.pid,
  secret,
  fdClosed,
  envFdAfter: process.env.NOEVIA_PROJECT_STORE_TOKEN_FD ?? null,
  childEnv,
}));
process.on('SIGTERM', () => process.exit(0));
setInterval(() => {}, 1000);
NODEJS
  cat > "$p4174/front" <<'FRONT'
#!/usr/bin/env bash
set -u
if [ "${1:-}" = --features ]; then printf '%s\n' $PROD_FEATURES; exit 0; fi
# Wait for real Node to finish takeTokenFromEnv and write its report, BEFORE front reads its own fd 7.
for _ in $(seq 1 200); do [ -s "$PROD_DIR/node-report.json" ] && break; sleep 0.05; done
node_pid="$(sed -nE 's/.*"pid":([0-9]+).*/\1/p' "$PROD_DIR/node-report.json")"
sup_pid="$PPID"
{
  echo "SUP_FD7=$([ -e "/proc/$sup_pid/fd/7" ] && readlink "/proc/$sup_pid/fd/7" || echo CLOSED)"
  echo "FRONT_FD7_BEFORE=$(readlink "/proc/$$/fd/7" 2>/dev/null || echo MISSING)"
  echo "NODE_FD7=$([ -e "/proc/$node_pid/fd/7" ] && readlink "/proc/$node_pid/fd/7" || echo CLOSED)"
  echo "NODE_FDS=$(ls -l "/proc/$node_pid/fd" 2>/dev/null | tr '\n' ' ')"
  echo "=== SUP_ENVIRON ==="
  tr '\0' '\n' < "/proc/$sup_pid/environ"
  echo "=== NODE_ENVIRON ==="
  tr '\0' '\n' < "/proc/$node_pid/environ"
  echo "=== END_PROC ==="
} > "$PROD_DIR/front-report.txt"
# Now read front's own fd 7 and verify it still works after Node closed its own pipe.
IFS= read -r -u 7 ftok || true
exec 7<&-
printf '%s' "$ftok" > "$PROD_DIR/front-token.txt"
exit 3
FRONT
  chmod +x "$p4174/front"
  real_path="${PATH#"$work/bin:"}"
  (cd "$p4174" && env PATH="$real_path" PROD_HERE="$here" PROD_DIR="$p4174" PROD_FEATURES="$BASE_FEATURES" NOEVIA_FRONT=rust NOEVIA_SERVER_BIN="$p4174/front" UI_PORT=8021 NOEVIA_TEST_SENTINEL=prod-sentinel-4174 bash "$sup") >/dev/null 2>"$p4174/err"; rc=$?
  check "production path (#4174): bash supervisor + real Node + front isolate store secret, close supervisor fd 7, and separate pipes" '
    [ $rc -eq 3 ] &&
    [ -s "$p4174/node-report.json" ] &&
    [ -s "$p4174/front-report.txt" ] &&
    [ -s "$p4174/front-token.txt" ] &&
    PATH="$real_path" node -e "
      const fs = require(\"node:fs\");
      const nr = JSON.parse(fs.readFileSync(process.argv[1], \"utf8\"));
      const fr = fs.readFileSync(process.argv[2], \"utf8\");
      const ft = fs.readFileSync(process.argv[3], \"utf8\");
      if (!/^[0-9a-f]{64}$/.test(nr.secret)) process.exit(11);
      if (nr.secret !== ft) process.exit(12);
      if (!nr.fdClosed || nr.envFdAfter !== null) process.exit(13);
      if (!nr.childEnv.includes(\"NOEVIA_TEST_SENTINEL=prod-sentinel-4174\")) process.exit(14);
      if (nr.childEnv.includes(nr.secret) || nr.childEnv.includes(\"NOEVIA_PROJECT_STORE_TOKEN=\")) process.exit(15);
      if (!nr.childEnv.includes(\"CHILD_FD=CLOSED\")) process.exit(16);
      if (!fr.includes(\"SUP_FD7=CLOSED\")) process.exit(17);
      const m = fr.match(/^FRONT_FD7_BEFORE=(pipe:\\[[0-9]+\\])$/m);
      if (!m) process.exit(18);
      if (fr.includes(\"NODE_FD7=\" + m[1])) process.exit(19);
      const nodeFds = (fr.match(/^NODE_FDS=(.*)$/m) || [\"\", \"\"])[1];
      if (nodeFds.includes(m[1])) process.exit(24);
      const supEnv = fr.split(\"=== SUP_ENVIRON ===\")[1].split(\"=== NODE_ENVIRON ===\")[0];
      const nodeEnv = fr.split(\"=== NODE_ENVIRON ===\")[1].split(\"=== END_PROC ===\")[0];
      if (!supEnv.includes(\"NOEVIA_TEST_SENTINEL=prod-sentinel-4174\")) process.exit(20);
      if (!nodeEnv.includes(\"NOEVIA_TEST_SENTINEL=prod-sentinel-4174\")) process.exit(21);
      if (supEnv.includes(nr.secret) || nodeEnv.includes(nr.secret)) process.exit(22);
      if (supEnv.includes(\"NOEVIA_PROJECT_STORE_TOKEN=\") || nodeEnv.includes(\"NOEVIA_PROJECT_STORE_TOKEN=\")) process.exit(23);
    " "$p4174/node-report.json" "$p4174/front-report.txt" "$p4174/front-token.txt"
  '
  rm -rf "$p4174"
else
  if [ -n "${CI:-}" ]; then
    fails=$((fails+1))
    echo "FAIL - production path (#4174): /proc/self/environ must be readable under CI"
  else
    echo "skip - production path (#4174): no readable /proc/self/environ"
  fi
fi


# --- sbstndalton/noevia#4204 (F1/F2): Core's way in, core files, and how long the secret lives ------------
# F2: Core is started with --disable-sigusr1, and a way into its memory cannot come in through NODE_OPTIONS.
reset; touch "$work/die-front"
run >/dev/null 2>"$work/err"
check "Core is started with --disable-sigusr1 and its script last" 'grep -q "^node UI_HOST=.* ARGS=--disable-sigusr1 server/index.cjs " "$work/log"'
reset; touch "$work/die-front"
run NODE_OPTIONS="--max-old-space-size=4096" >/dev/null 2>"$work/err"; rc=$?
check "a harmless NODE_OPTIONS still starts" '[ $rc -eq 3 ] && grep -q "^node UI_HOST=" "$work/log"'
for opt in "--inspect" "--inspect=0.0.0.0:9229" "--inspect-brk" "--inspect-port=9230" "--debug-port=9230" "--debug_port=9230" "--heapsnapshot-signal=SIGUSR2" "--heapsnapshot-near-heap-limit=3" "--report-on-signal" "--report-uncaught-exception" "--report_on_fatalerror" "--diagnostic-dir=/data" "--max-old-space-size=4096 --inspect" "'--report-signal=SIGUSR2'" "--require=./p.cjs" "--require ./p.cjs" "-r ./p.cjs" "--import=./p.mjs" "--loader=./l.mjs" "--experimental-loader ./l.mjs" "--experimental_loader=./l.mjs" "--snapshot-blob=./s.blob" "--snapshot-blob ./s.blob" "--build-snapshot" "--build-snapshot-config=./c.json" "--openssl-config=./o.cnf" "--openssl-config ./o.cnf" "--openssl-shared-config=x"; do
  reset
  run NODE_OPTIONS="$opt" >/dev/null 2>"$work/err"; rc=$?
  check "NODE_OPTIONS='$opt' is refused, nothing started" '[ $rc -eq 2 ] && grep -q "web-supervisor: NODE_OPTIONS carries -[a-z-]*: the inspector, heap snapshots, diagnostic reports, preloaded code, startup snapshots and OpenSSL configs open a way into Core.s memory; refusing to start" "$work/err" && [ ! -s "$work/log" ]'
done
# An OpenSSL config can load a native library into Core: a set OPENSSL_CONF is refused, an empty one is not.
reset
run OPENSSL_CONF=/etc/ssl/evil.cnf >/dev/null 2>"$work/err"; rc=$?
check "a set OPENSSL_CONF is refused, nothing started, its value not printed" '[ $rc -eq 2 ] && grep -q "web-supervisor: OPENSSL_CONF is set: an OpenSSL config can load a native library into Core; refusing to start" "$work/err" && ! grep -q "evil.cnf" "$work/err" && [ ! -s "$work/log" ]'
reset; touch "$work/die-front"
run OPENSSL_CONF= >/dev/null 2>"$work/err"; rc=$?
check "an empty OPENSSL_CONF is not a config: the start goes on" '[ $rc -eq 3 ] && grep -q "^node UI_HOST=" "$work/log"'
# Node drops every " inside a flag and reads \x as x, so --ins"pect" is the inspector and "--report"-on-signal turns
# reports on: any " or \ in NODE_OPTIONS is refused whole (the same text as the native supervisor).
for opt in '--ins"pect"' '"--report"-on-signal' '--"heapsnapshot-signal"=SIGUSR2' '"--inspect"' '"--max-old-space-size=1 --inspect"' '--insp\ect'; do
  reset
  run NODE_OPTIONS="$opt" >/dev/null 2>"$work/err"; rc=$?
  check "NODE_OPTIONS='$opt' (a quote or a backslash) is refused, nothing started" '[ $rc -eq 2 ] && grep -q "web-supervisor: NODE_OPTIONS carries a double quote or a backslash, which Node reads inside a flag name; refusing to start" "$work/err" && [ ! -s "$work/log" ]'
done
# The flag list is the native supervisor's (rs/bins/web-supervisor plan.rs): the text and the names agree.
reset
run NODE_OPTIONS="--debug_port=1" >/dev/null 2>"$work/err"; rc=$?
check "the refusal names the flag as Node reads it (_ is -)" '[ $rc -eq 2 ] && grep -q "NODE_OPTIONS carries --debug-port:" "$work/err"'

# F2: SIGUSR1 opens no inspector in the Core the supervisor starts (a real node runs as Core; the control run
# shows the check can see an inspector at all). Needs node >= 22.14; skips without it (fails under CI).
port_open() { (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }
if ! "$real_node" --disable-sigusr1 -e '' 2>/dev/null; then
  if [ -n "${CI:-}" ]; then fails=$((fails+1)); echo "FAIL - SIGUSR1 (#4204): needs node >= 22.14 under CI"; else echo "skip - SIGUSR1 (#4204): node has no --disable-sigusr1"; fi
elif port_open 9229; then
  if [ -n "${CI:-}" ]; then fails=$((fails+1)); echo "FAIL - SIGUSR1 (#4204): something already listens on 127.0.0.1:9229 under CI"; else echo "skip - SIGUSR1 (#4204): something already listens on 127.0.0.1:9229"; fi
else
  "$real_node" -e 'setInterval(() => {}, 1000)' & ctl=$!
  sleep 0.7; kill -USR1 "$ctl"
  for _ in $(seq 1 60); do port_open 9229 && break; sleep 0.1; done
  check "control: SIGUSR1 opens the inspector on a Node started without the flag" 'port_open 9229'
  kill "$ctl" 2>/dev/null; wait "$ctl" 2>/dev/null
  for _ in $(seq 1 60); do port_open 9229 || break; sleep 0.1; done
  reset
  (run STUB_NODE_REAL=1 >/dev/null 2>&1; echo $? > "$work/rc") &
  wait_log "^node REAL PID="
  core_pid="$(sed -n 's/^node REAL PID=\([0-9]*\) .*/\1/p' "$work/log" | head -1)"
  check "Core ran under the supervisor as a real node with the flag" '[ -n "$core_pid" ] && grep -q "^node REAL PID=[0-9]* ARGS=--disable-sigusr1 server/index.cjs$" "$work/log"'
  sleep 1; kill -USR1 "$core_pid" 2>/dev/null
  opened=0; for _ in $(seq 1 20); do port_open 9229 && opened=1; sleep 0.1; done
  check "SIGUSR1 to the Core the supervisor starts opens no inspector" '[ "$opened" = 0 ]'
  check "Core is still alive after SIGUSR1 (ignored, not fatal), and the supervisor has not ended" 'kill -0 "$core_pid" 2>/dev/null && [ ! -f "$work/rc" ]'
  touch "$work/die-front"
  for _ in $(seq 1 100); do [ -f "$work/rc" ] && break; sleep 0.1; done
  kill "$core_pid" 2>/dev/null
  wait 2>/dev/null
fi

# F1: no core files. The limit is set before the secret is made and is inherited by both children.
reset; touch "$work/die-front"
(cd "$work" && ulimit -c unlimited 2>/dev/null; env NOEVIA_FRONT=rust NOEVIA_SERVER_BIN="$work/noevia-server" bash "$sup") >/dev/null 2>"$work/err"
check "Core and the front see RLIMIT_CORE 0 even when it started unlimited" 'grep -q "^node ULIMIT_C=0$" "$work/log" && grep -q "^front ULIMIT_C=0$" "$work/log"'

# F1: the secret lives in a variable only between its making and the two pipes being written, and is never
# exported. A trace of a real start shows the order: the secret is made, both pipes are opened from it, it is
# unset, and only then is either child started; nothing after the unset expands it.
reset; touch "$work/die-front"
(cd "$work" && env NOEVIA_FRONT=rust NOEVIA_SERVER_BIN="$work/noevia-server" bash -x "$sup") >/dev/null 2>"$work/xtrace"
secret_value="$(sed -n 's/^front STOKENV=.* STOKFD=.* STOKVAL=//p' "$work/log" | head -1)"
unset_line="$(grep -n '^+* unset store_token$' "$work/xtrace" | tail -1 | cut -d: -f1)"
node_line="$(grep -n 'node --disable-sigusr1 server/index.cjs' "$work/xtrace" | head -1 | cut -d: -f1)"
check "the secret reached the front (64 chars) so the trace below is about a real secret" '[ "${#secret_value}" -eq 64 ]'
check "store_token is unset before Core and the front are started" '[ -n "$unset_line" ] && [ -n "$node_line" ] && [ "$unset_line" -lt "$node_line" ]'
check "nothing after the unset expands the secret" '[ -n "$unset_line" ] && ! tail -n +"$((unset_line+1))" "$work/xtrace" | grep -qF -- "$secret_value"'
check "the secret is never exported" '! grep -Eq "^\+* (export|declare -x|typeset -x) .*store_token" "$work/xtrace" && ! grep -Eq "(export|declare -x|typeset -x)[^#]*store_token" "$sup"'


# sbstndalton/noevia#4205: NOEVIA_WEB_SUPERVISOR_RUST cutover switch (default OFF, strict, distinct from NOEVIA_RUST_SUPERVISOR).
cat > "$work/stub-rust-sup" <<'RUSTSUP'
#!/usr/bin/env bash
printf 'RUST_SUP_EXEC pid=%s args=%s rust_sw=%s\n' "$$" "$*" "${NOEVIA_WEB_SUPERVISOR_RUST-unset}"
exit 0
RUSTSUP
chmod +x "$work/stub-rust-sup"

# Default OFF (unset, "", 0) runs the shell supervisor, never execs the Rust binary.
for off_val in "" "0"; do
  reset; touch "$work/die-front"
  out="$(run NOEVIA_WEB_SUPERVISOR_RUST="$off_val" NOEVIA_WEB_SUPERVISOR_BIN="$work/stub-rust-sup" 2>"$work/err")"; rc=$?
  check "#4205: NOEVIA_WEB_SUPERVISOR_RUST='$off_val' stays on shell supervisor (default OFF)" '[ $rc -eq 3 ] && ! grep -q "RUST_SUP_EXEC" <<<"$out" && grep -q "^front " "$work/log"'
done

# Invalid values refuse (exit 2) without starting anything and without echoing the value.
for bad in 2 yes true on " 1" "1 " SECRETVALUE4205; do
  reset
  run NOEVIA_WEB_SUPERVISOR_RUST="$bad" NOEVIA_WEB_SUPERVISOR_BIN="$work/stub-rust-sup" >/dev/null 2>"$work/err"; rc=$?
  check "#4205: NOEVIA_WEB_SUPERVISOR_RUST='$bad' refuses (2), nothing started" '[ $rc -eq 2 ] && grep -q "NOEVIA_WEB_SUPERVISOR_RUST must be unset, empty, 0 or 1; refusing to start" "$work/err" && [ ! -s "$work/log" ]'
  if [ "$bad" = SECRETVALUE4205 ]; then
    check "#4205: invalid NOEVIA_WEB_SUPERVISOR_RUST value is never echoed" '! grep -q SECRETVALUE4205 "$work/err"'
  fi
done

# Combining NOEVIA_WEB_SUPERVISOR_RUST=1 with NOEVIA_RUST_SUPERVISOR=1 (or invalid NOEVIA_RUST_SUPERVISOR) refuses (2).
reset
run NOEVIA_WEB_SUPERVISOR_RUST=1 NOEVIA_RUST_SUPERVISOR=1 NOEVIA_RUST_SUPERVISOR_ACK=1 NOEVIA_WEB_SUPERVISOR_BIN="$work/stub-rust-sup" >/dev/null 2>"$work/err"; rc=$?
check "#4205: NOEVIA_WEB_SUPERVISOR_RUST=1 + NOEVIA_RUST_SUPERVISOR=1 refuses (2)" '[ $rc -eq 2 ] && grep -q "cannot be combined with NOEVIA_RUST_SUPERVISOR=1" "$work/err" && [ ! -s "$work/log" ]'
reset
run NOEVIA_WEB_SUPERVISOR_RUST=1 NOEVIA_RUST_SUPERVISOR=bogus NOEVIA_WEB_SUPERVISOR_BIN="$work/stub-rust-sup" >/dev/null 2>"$work/err"; rc=$?
check "#4205: NOEVIA_WEB_SUPERVISOR_RUST=1 + invalid NOEVIA_RUST_SUPERVISOR refuses (2)" '[ $rc -eq 2 ] && grep -q "NOEVIA_RUST_SUPERVISOR must be unset, empty, 0 or 1" "$work/err" && [ ! -s "$work/log" ]'

# #4250 L2: NOEVIA_WEB_SUPERVISOR_BIN without the test-only override marker refuses (2), never echoing the value.
reset
run NOEVIA_WEB_SUPERVISOR_RUST=1 NOEVIA_WEB_SUPERVISOR_BIN="$work/SECRETBIN4250" >/dev/null 2>"$work/err"; rc=$?
check "#4250 L2: NOEVIA_WEB_SUPERVISOR_BIN without test marker refuses (2)" '[ $rc -eq 2 ] && grep -q "NOEVIA_WEB_SUPERVISOR_BIN override is not allowed" "$work/err" && ! grep -q "SECRETBIN4250" "$work/err" && [ ! -s "$work/log" ]'
out="$(cd "$work" && env NOEVIA_WEB_SUPERVISOR_RUST=1 NOEVIA_WEB_SUPERVISOR_BIN="$work/SECRETBIN4250" bash "$sup" --health 2>"$work/err")"; rc=$?
check "#4250 L2: --health also refuses NOEVIA_WEB_SUPERVISOR_BIN without test marker (2)" '[ $rc -eq 2 ] && grep -q "NOEVIA_WEB_SUPERVISOR_BIN override is not allowed" "$work/err" && ! grep -q "SECRETBIN4250" "$work/err"'
out="$(cd "$work" && env NOEVIA_WEB_SUPERVISOR_RUST=SECRETVAL4250 bash "$sup" --health 2>"$work/err")"; rc=$?
check "#4250 L1: --health refuses malformed NOEVIA_WEB_SUPERVISOR_RUST (2) without echoing value" '[ $rc -eq 2 ] && grep -q "NOEVIA_WEB_SUPERVISOR_RUST must be unset, empty, 0 or 1" "$work/err" && ! grep -q "SECRETVAL4250" "$work/err"'

# Missing binary refuses (2) clearly (with explicit test-only marker).
reset
run NOEVIA_WEB_SUPERVISOR_RUST=1 NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE=1 NOEVIA_WEB_SUPERVISOR_BIN="$work/no-such-binary" >/dev/null 2>"$work/err"; rc=$?
check "#4205: NOEVIA_WEB_SUPERVISOR_RUST=1 with missing binary refuses (2)" '[ $rc -eq 2 ] && grep -q "has no noevia-web-supervisor" "$work/err" && [ ! -s "$work/log" ]'
out="$(cd "$work" && env NOEVIA_WEB_SUPERVISOR_RUST=1 NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE=1 NOEVIA_WEB_SUPERVISOR_BIN="$work/no-such-binary" bash "$sup" --health 2>"$work/err")"; rc=$?
check "#4205: NOEVIA_WEB_SUPERVISOR_RUST=1 --health with missing binary refuses (2)" '[ $rc -eq 2 ] && grep -q "has no noevia-web-supervisor" "$work/err"'

# NOEVIA_WEB_SUPERVISOR_RUST=1 execs the binary (replacing bash, forwarding --check and --health).
reset
out="$(cd "$work" && env NOEVIA_WEB_SUPERVISOR_RUST=1 NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE=1 NOEVIA_WEB_SUPERVISOR_BIN="$work/stub-rust-sup" bash "$sup" --check 2>"$work/err")"; rc=$?
check "#4205: NOEVIA_WEB_SUPERVISOR_RUST=1 execs noevia-web-supervisor and forwards --check" '[ $rc -eq 0 ] && grep -q "^RUST_SUP_EXEC pid=[0-9]* args=--check rust_sw=1$" <<<"$out"'
out="$(cd "$work" && env NOEVIA_WEB_SUPERVISOR_RUST=1 NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE=1 NOEVIA_WEB_SUPERVISOR_BIN="$work/stub-rust-sup" bash "$sup" --health 2>"$work/err")"; rc=$?
check "#4205: NOEVIA_WEB_SUPERVISOR_RUST=1 --health execs noevia-web-supervisor --health" '[ $rc -eq 0 ] && grep -q "^RUST_SUP_EXEC pid=[0-9]* args=--health rust_sw=1$" <<<"$out"'

echo "passed $passes, failed $fails"
[ "$fails" -eq 0 ]
