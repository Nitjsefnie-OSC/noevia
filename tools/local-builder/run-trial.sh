#!/usr/bin/env bash
# Run the local-builder replay trial through the Noevia /v1 gateway.
# Host-agnostic: pass all URLs and paths via flags. Never prints the token.
set -euo pipefail

GATEWAY=""
TOKEN_FILE=""
TRIAL_DIR=""
WORKTREE_ROOT=""
ROLE="smart"
SEEDS="11 29"
PAUSE_DIR=""
TEST_RUNNER=""
PI_CMD="pi"
PI_NODE_MODULES=""
SANDBOX="bwrap"
SANDBOX_EXPLICIT="0"
UNSANDBOXED_I_KNOW="0"
SHIM_PORT="18991"
MIN_IDLE_SECONDS="900"
SKIP_WINDOW_CHECK="0"
QUEUE_UPSTREAM=""
QUEUE_PATH="/api/inference/queue"
SLOTS_URL=""
OWNER_IDLE_SECONDS="900"
OWNER_ACTIVITY_CMD=""
NO_OWNER_CHECK="0"
LAST_TRIAL_END_MS="0"
CONTEXT_WINDOW="65536"
MAX_EMPTY_STOPS="3"

while [ $# -gt 0 ]; do
  case "$1" in
    --gateway) GATEWAY="$2"; shift 2 ;;
    --token-file) TOKEN_FILE="$2"; shift 2 ;;
    --trial-dir) TRIAL_DIR="$2"; shift 2 ;;
    --worktree-root) WORKTREE_ROOT="$2"; shift 2 ;;
    --role) ROLE="$2"; shift 2 ;;
    --seeds) SEEDS="$2"; shift 2 ;;
    --pause-dir) PAUSE_DIR="$2"; shift 2 ;;
    --test-runner) TEST_RUNNER="$2"; shift 2 ;;
    --pi-cmd) PI_CMD="$2"; shift 2 ;;
    --pi-node-modules) PI_NODE_MODULES="$2"; shift 2 ;;
    --sandbox) SANDBOX="$2"; SANDBOX_EXPLICIT="1"; shift 2 ;;
    --unsandboxed-i-know) UNSANDBOXED_I_KNOW="1"; shift ;;
    --shim-port) SHIM_PORT="$2"; shift 2 ;;
    --min-idle-seconds) MIN_IDLE_SECONDS="$2"; shift 2 ;;
    --skip-window-check) SKIP_WINDOW_CHECK="1"; shift ;;
    --queue-upstream) QUEUE_UPSTREAM="$2"; shift 2 ;;
    --queue-path) QUEUE_PATH="$2"; shift 2 ;;
    --slots-url) SLOTS_URL="$2"; shift 2 ;;
    --owner-idle-seconds) OWNER_IDLE_SECONDS="$2"; shift 2 ;;
    --owner-activity-cmd) OWNER_ACTIVITY_CMD="$2"; shift 2 ;;
    --no-owner-check) NO_OWNER_CHECK="1"; shift ;;
    --context-window) CONTEXT_WINDOW="$2"; shift 2 ;;
    --max-empty-stops) MAX_EMPTY_STOPS="$2"; shift 2 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

[ -n "$GATEWAY" ] && [ -n "$TOKEN_FILE" ] && [ -n "$TRIAL_DIR" ] && [ -n "$WORKTREE_ROOT" ] || {
  echo "usage: run-trial.sh --gateway URL --token-file FILE --trial-dir DIR --worktree-root DIR [--role smart] [--seeds '11 29'] [--sandbox bwrap | --unsandboxed-i-know]" >&2
  exit 2
}

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd -P)"

# 1. Quiet window check: never 02:20-04:30 America/New_York (handles EST and EDT).
if [ "$SKIP_WINDOW_CHECK" != "1" ]; then
  hm="$(TZ=America/New_York date +%H%M)"
  if [ "$((10#$hm))" -ge 220 ] && [ "$((10#$hm))" -le 430 ]; then
    echo "refused: inside 02:20-04:30 America/New_York quiet window ($hm)" >&2
    exit 75
  fi
fi

# 2. Pause-file check.
if [ -n "$PAUSE_DIR" ]; then
  for pf in PAUSED PROD-LLAMA-OFFLINE; do
    if [ -e "$PAUSE_DIR/$pf" ]; then
      echo "refused: pause file present ($PAUSE_DIR/$pf)" >&2
      exit 75
    fi
  done
fi

# 3. Sandbox check: default to bwrap and refuse if missing unless --unsandboxed-i-know is set.
if [ "$UNSANDBOXED_I_KNOW" = "1" ] && { [ "$SANDBOX_EXPLICIT" = "0" ] || [ -z "$SANDBOX" ] || [ "$SANDBOX" = "none" ]; }; then
  SANDBOX="none"
  echo "warning: running unsandboxed (--unsandboxed-i-know)" >&2
  if [ -d "$TRIAL_DIR" ]; then
    printf '%s warning: running unsandboxed (--unsandboxed-i-know)\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" >> "$TRIAL_DIR/shim.log"
  fi
elif [ "$SANDBOX" = "bwrap" ]; then
  if ! command -v bwrap >/dev/null 2>&1; then
    echo "refused: bwrap sandbox is required by default, but bwrap was not found in PATH (pass --unsandboxed-i-know to override)" >&2
    exit 75
  fi
else
  echo "refused: unsupported sandbox '$SANDBOX' without --unsandboxed-i-know" >&2
  exit 75
fi

# 3b. Owner-activity check configuration: fail closed unless --slots-url or --owner-activity-cmd or --no-owner-check is passed.
if [ -z "$SLOTS_URL" ] && [ -z "$OWNER_ACTIVITY_CMD" ]; then
  if [ "$NO_OWNER_CHECK" = "1" ]; then
    echo "warning: owner slot/activity check disabled (--no-owner-check)" >&2
    if [ -d "$TRIAL_DIR" ]; then
      printf '%s warning: owner slot/activity check disabled (--no-owner-check)\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" >> "$TRIAL_DIR/shim.log"
    fi
  else
    echo "refused: owner check required (pass --slots-url and/or --owner-activity-cmd, or --no-owner-check to override)" >&2
    exit 75
  fi
fi

# 4. Start loopback shim with HTTPS/HTTP upstream, 0600 bearer token file, and /api/inference/queue adapter.
SHIM_LOG="$TRIAL_DIR/shim.log"
SHIM_PID=""
cleanup() {
  if [ -n "$SHIM_PID" ] && kill -0 "$SHIM_PID" 2>/dev/null; then
    kill "$SHIM_PID" 2>/dev/null || true
    wait "$SHIM_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT INT TERM

node "$SCRIPT_DIR/shim.cjs" \
  --upstream "$GATEWAY" \
  --port "$SHIM_PORT" \
  --token-file "$TOKEN_FILE" \
  --queue-path "$QUEUE_PATH" \
  ${QUEUE_UPSTREAM:+--queue-upstream "$QUEUE_UPSTREAM"} \
  >> "$SHIM_LOG" 2>&1 &
SHIM_PID=$!

# Wait for shim to listen
for _ in $(seq 1 30); do
  if curl -sf "http://127.0.0.1:$SHIM_PORT/v1/models" >/dev/null 2>&1; then
    break
  fi
  sleep 0.2
done

# 5. Pre-flight: role must be listed and inference queue must be completely idle.
MODELS_JSON="$(curl -sf "http://127.0.0.1:$SHIM_PORT/v1/models")" || {
  echo "refused: gateway /v1/models unreachable or unauthorized" >&2
  exit 75
}
node -e '
  const d = JSON.parse(process.argv[1]);
  const role = process.argv[2];
  const ok = Array.isArray(d.data) && d.data.some(m => m && m.id === role);
  if (!ok) { console.error("refused: role not listed in /v1/models:", role); process.exit(75); }
' "$MODELS_JSON" "$ROLE"

check_owner_slots() {
  if [ -n "$SLOTS_URL" ]; then
    local slots_json
    slots_json="$(curl -sf "$SLOTS_URL")" || {
      echo "refused: slots endpoint unreachable ($SLOTS_URL)" >&2
      exit 75
    }
    node -e '
      const raw = JSON.parse(process.argv[1]);
      const slots = Array.isArray(raw) ? raw : (Array.isArray(raw?.slots) ? raw.slots : null);
      if (!slots) {
        console.error("refused: invalid /slots payload");
        process.exit(75);
      }
      // llama.cpp /slots t_last is a monotonic counter, not wall-clock; check only is_processing here.
      for (const s of slots) {
        if (!s || typeof s.is_processing !== "boolean" || s.is_processing !== false) {
          console.error(`refused: llama slot ${s?.id ?? "?"} is_processing=${s?.is_processing}`);
          process.exit(75);
        }
      }
    ' "$slots_json"
  fi
  if [ -n "$OWNER_ACTIVITY_CMD" ]; then
    local act_out
    act_out="$(bash -c "$OWNER_ACTIVITY_CMD")" || {
      echo "refused: owner-activity-cmd failed" >&2
      exit 75
    }
    node -e '
      const raw = String(process.argv[1] || "");
      const idleSec = Number(process.argv[2]);
      const lastTrialEndMs = Number(process.argv[3]) || 0;
      const now = Date.now();
      let nonEmpty = 0;
      let parsed = 0;
      for (const line of raw.split(/\r?\n/)) {
        const s = line.trim();
        if (!s) continue;
        nonEmpty++;
        let tsMs = null;
        const isoMatch = /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2}))/.exec(s);
        if (isoMatch) {
          const p = Date.parse(isoMatch[1]);
          if (Number.isFinite(p)) tsMs = p;
        } else {
          const n = Number(s);
          if (Number.isFinite(n) && n > 0) tsMs = n > 1e12 ? n : n * 1000;
        }
        if (tsMs !== null) {
          parsed++;
          if (tsMs > lastTrialEndMs + 2000) {
            const ageSec = (now - tsMs) / 1000;
            if (Number.isFinite(ageSec) && ageSec < idleSec) {
              console.error(`refused: recent owner activity ${Math.round(ageSec)}s ago (< ${idleSec}s threshold)`);
              process.exit(75);
            }
          }
        }
      }
      if (nonEmpty > 0 && parsed === 0) {
        console.error("refused: owner activity output unparseable (fail-closed)");
        process.exit(75);
      }
    ' "$act_out" "$OWNER_IDLE_SECONDS" "$LAST_TRIAL_END_MS"
  fi
}
check_queue_idle() {
  local act_json
  act_json="$(curl -sf "http://127.0.0.1:$SHIM_PORT/activity")" || {
    echo "refused: gateway /api/inference/queue unreachable" >&2
    exit 75
  }
  node -e '
    const a = JSON.parse(process.argv[1]);
    const q = a && typeof a.queue === "object" && a.queue !== null ? a.queue : null;
    if (a.others_active !== false || !q) {
      console.error("refused: user lane active or queue data missing");
      process.exit(75);
    }
    for (const k of ["running", "waiting", "userWaiting"]) {
      if (typeof q[k] !== "number" || !Number.isFinite(q[k]) || q[k] !== 0) {
        console.error(`refused: queue not idle (${k}=${q[k]})`);
        process.exit(75);
      }
    }
    if (q.swapping !== false && q.swapping !== 0) {
      console.error(`refused: queue not idle (swapping=${q.swapping})`);
      process.exit(75);
    }
    if (q.ownerHold === true || q.owner_hold === true || (Number(q.ownerHoldRemainingS) || 0) > 0 || (Number(q.owner_hold_remaining_ms) || 0) > 0) {
      console.error("refused: owner-session hold active");
      process.exit(75);
    }
  ' "$act_json"
  check_owner_slots
}
check_queue_idle

RESULTS="$TRIAL_DIR/results.tsv"
if [ ! -f "$RESULTS" ]; then
  printf 'task\tseed\texit_code\twall_s\tgrade_pass\n' > "$RESULTS"
fi

read -r -a SEED_LIST <<< "$SEEDS"
for seed in "${SEED_LIST[@]}"; do
  has_tasks=0
  for meta in "$TRIAL_DIR"/T*.meta.json; do [ -f "$meta" ] && has_tasks=1 && break; done
  [ "$has_tasks" = "1" ] || continue
  cleanup
  node "$SCRIPT_DIR/shim.cjs" \
    --upstream "$GATEWAY" \
    --port "$SHIM_PORT" \
    --token-file "$TOKEN_FILE" \
    --queue-path "$QUEUE_PATH" \
  ${QUEUE_UPSTREAM:+--queue-upstream "$QUEUE_UPSTREAM"} \
    --seed "$seed" \
    >> "$SHIM_LOG" 2>&1 &
  SHIM_PID=$!
  for _ in $(seq 1 30); do
    if curl -sf "http://127.0.0.1:$SHIM_PORT/v1/models" >/dev/null 2>&1; then
      break
    fi
    sleep 0.2
  done
  for meta in "$TRIAL_DIR"/T*.meta.json; do
    [ -f "$meta" ] || continue
    tid="$(node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).id)' "$meta")"
    base="$(node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).base)' "$meta")"
    test_cmd="$(node -e 'const m=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")); console.log((m.runner||"node --test")+" "+m.tests.join(" "))' "$meta")"
    work="$WORKTREE_ROOT/lbtrial-${tid}-s${seed}"
    state="$TRIAL_DIR/state-${tid}-s${seed}"
    if [ -f "$state/grade.json" ]; then
      continue
    fi
    check_queue_idle
    rm -rf "$work" "$state"
    cp -a "$base" "$work"
    mkdir -p "$state"
    cfg="$state/config.json"
    node -e '
      const fs = require("fs");
      const [cfgPath, role, baseUrl, stateDir, workDir, baseDir, testCmd, testRunner, piCmd, piNm, sandbox, ctxWin, maxEmpty] = process.argv.slice(1);
      const cfg = {
        role,
        roles: { [role]: role },
        gateway: true,
        baseUrl,
        stateDir,
        workDir,
        baseDir,
        testCmd,
        ...(testRunner ? { testRunner } : {}),
        piCommand: piCmd,
        ...(piNm ? { piNodeModules: piNm } : {}),
        sandbox,
        contextWindow: Number(ctxWin),
        maxEmptyStops: Number(maxEmpty),
      };
      fs.writeFileSync(cfgPath, JSON.stringify(cfg, null, 2) + "\n", { mode: 0o600 });
    ' "$cfg" "$ROLE" "http://127.0.0.1:$SHIM_PORT/v1" "$state" "$work" "$base" "$test_cmd" "$TEST_RUNNER" "$PI_CMD" "$PI_NODE_MODULES" "$SANDBOX" "$CONTEXT_WINDOW" "$MAX_EMPTY_STOPS"

    t0="$(date +%s)"
    set +e
    node "$SCRIPT_DIR/loop.cjs" \
      --config "$cfg" \
      --task "$TRIAL_DIR/${tid}.task.json" \
      --driver "$SCRIPT_DIR/lib/driver.cjs" \
      --min-idle-seconds "$MIN_IDLE_SECONDS" \
      > "$state/loop.log" 2>&1
    rc=$?
    set -e
    t1="$(date +%s)"
    LAST_TRIAL_END_MS="$((t1 * 1000))"
    wall=$((t1 - t0))

    grade_pass="0"
    if [ -f "$TRIAL_DIR/check.py" ]; then
      if python3 "$TRIAL_DIR/check.py" grade "$tid" "$seed" > "$state/grade.json" 2>&1; then
        grade_pass="1"
      fi
    fi
    printf '%s\t%s\t%s\t%s\t%s\n' "$tid" "$seed" "$rc" "$wall" "$grade_pass" >> "$RESULTS"
  done
done
