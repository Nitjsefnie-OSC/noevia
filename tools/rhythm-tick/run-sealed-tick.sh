#!/bin/sh
# Wave 4 Mechanic 1: Structural sealed container runner for zero-LLM background tick.
#
# Diary isolation is STRUCTURAL:
# - Workspace comes ONLY from the operator-configured NOEVIA_TICK_WORKSPACE env var
#   (never a CLI flag), verified as a real non-symlink directory with zero symlink
#   ancestors, zero Diary ancestors or descendants, and never `/` or `/var/lib` or any
#   system parent.
# - ZERO :rw host mounts exist. Optional prior state (NOEVIA_TICK_STATE_FILE) is
#   mounted read-only. The container emits ONE bounded JSON bundle (<= 32 KiB) to
#   STDOUT, which the Rust server parses and validates as the single authority.
# - Strict scalar flag allowlist: NO `=`-form flags, NO path flags, NO passthrough.

set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd -P)"
IMAGE="${NOEVIA_TICK_IMAGE:-python:3-alpine}"

die_seal() {
  printf 'diary_seal_violation: %s\n' "$1" >&2
  exit 3
}

die_arg() {
  printf 'tick_arg_error: %s\n' "$1" >&2
  exit 2
}

check_no_bad_path_chars() {
  case "$1" in
    ""|*:*|*,*|*".."*) return 1 ;;
  esac
  # Reject embedded newline or carriage return
  nl_count="$(printf '%s' "$1" | wc -l | tr -d ' ')"
  [ "$nl_count" -eq 0 ] || return 1
  return 0
}

path_is_forbidden_diary() {
  lower="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')"
  case "$lower" in
    *noevia-diary*|*noevia_diary*|*/diary|*/diary/*|*/diaries|*/diaries/*|*diaryro*|*diary-ro*|*diary-reader*|*cowork-diary-extras*|*.db|*.sqlite|*.sqlite3|*.db-wal|*.db-shm)
      return 0
      ;;
  esac
  return 1
}

path_is_system_parent() {
  case "$1" in
    /|/var|/var/lib|/home|/etc|/srv|/opt|/usr|/root|/tmp|/proc|/sys|/dev)
      return 0
      ;;
  esac
  case "/var/lib/noevia-diary" in
    "$1"|"$1"/*) return 0 ;;
  esac
  return 1
}

# 1. Validate fixed operator-configured workspace env var (NO CLI path override).
WS_RAW="${NOEVIA_TICK_WORKSPACE:-}"
if [ -z "$WS_RAW" ]; then
  die_arg "NOEVIA_TICK_WORKSPACE env var is required"
fi
check_no_bad_path_chars "$WS_RAW" || die_seal "invalid characters in NOEVIA_TICK_WORKSPACE"

# Strip ALL trailing slashes BEFORE -L check so `/path/to/symlink/` cannot bypass -L.
WS_CLEAN="$WS_RAW"
while [ "$WS_CLEAN" != "/" ] && [ "${WS_CLEAN%/}" != "$WS_CLEAN" ]; do
  WS_CLEAN="${WS_CLEAN%/}"
done

if [ -L "$WS_CLEAN" ]; then
  die_seal "workspace must not be a symlink"
fi
if [ ! -d "$WS_CLEAN" ]; then
  die_seal "workspace must be an existing directory"
fi

WS_REAL="$(cd -P -- "$WS_CLEAN" 2>/dev/null && pwd -P)" || die_seal "workspace realpath failed"
# Require exact match so NO ancestor component can be a symlink or relative traversal.
if [ "$WS_CLEAN" != "$WS_REAL" ]; then
  die_seal "workspace path must be canonical with no symlink ancestors"
fi
if path_is_system_parent "$WS_REAL"; then
  die_seal "refusing system or parent directory as workspace"
fi
if path_is_forbidden_diary "$WS_REAL"; then
  die_seal "forbidden Diary path in workspace"
fi

# Verify ZERO symlink/non-regular/Diary descendants inside workspace BEFORE mounting!
BAD_DESC="$(find "$WS_REAL" -mindepth 1 \( \
    -type l \
    -o \( ! -type f ! -type d \) \
    -o -iname '*noevia-diary*' \
    -o -iname '*noevia_diary*' \
    -o -iname 'diary' \
    -o -iname 'diaries' \
    -o -iname '*diaryro*' \
    -o -iname '*diary-ro*' \
    -o -iname '*diary-reader*' \
    -o -iname '*cowork-diary-extras*' \
    -o -iname '*.db' \
    -o -iname '*.sqlite' \
    -o -iname '*.sqlite3' \
    -o -iname '*.db-wal' \
    -o -iname '*.db-shm' \
  \) -print -quit 2>/dev/null || printf 'find_error')"
if [ -n "$BAD_DESC" ]; then
  die_seal "forbidden descendant inside workspace"
fi

# 2. Optional read-only prior state file (NEVER :rw!).
STATE_RAW="${NOEVIA_TICK_STATE_FILE:-}"
STATE_REAL=""
if [ -n "$STATE_RAW" ]; then
  check_no_bad_path_chars "$STATE_RAW" || die_seal "invalid characters in NOEVIA_TICK_STATE_FILE"
  STATE_CLEAN="$STATE_RAW"
  while [ "$STATE_CLEAN" != "/" ] && [ "${STATE_CLEAN%/}" != "$STATE_CLEAN" ]; do
    STATE_CLEAN="${STATE_CLEAN%/}"
  done
  if [ -L "$STATE_CLEAN" ] || [ ! -f "$STATE_CLEAN" ]; then
    die_seal "state file must be a regular non-symlink file"
  fi
  STATE_DIR_REAL="$(cd -P -- "$(dirname -- "$STATE_CLEAN")" 2>/dev/null && pwd -P)" || die_seal "state file realpath failed"
  STATE_REAL="${STATE_DIR_REAL}/$(basename -- "$STATE_CLEAN")"
  if [ "$STATE_CLEAN" != "$STATE_REAL" ]; then
    die_seal "state file path must be canonical with no symlink ancestors"
  fi
  if path_is_forbidden_diary "$STATE_REAL"; then
    die_seal "forbidden Diary path in state file"
  fi
  STATE_BYTES="$(wc -c < "$STATE_REAL" | tr -d ' ')"
  if [ "$STATE_BYTES" -gt 32768 ]; then
    die_arg "state file exceeds 32768 bytes"
  fi
fi

# 3. Strict allowlisted CLI scalar flags: NO `=`-form flags, NO path flags, NO passthrough.
MODE="day"
RUN_ALL_EXIT="0"
FAILURE_SIG=""
WAITING_ROOM_COUNT="0"
GPU_IDLE="1"
NOW_MS=""
LOCAL_HOUR=""
RECORD_OUTCOME=""
FAMILY=""

while [ $# -gt 0 ]; do
  case "$1" in
    *=*)
      die_arg "equals-form flags are forbidden"
      ;;
    --mode)
      [ $# -ge 2 ] || die_arg "--mode requires a value"
      case "$2" in
        day|brief) MODE="$2" ;;
        *) die_arg "invalid --mode" ;;
      esac
      shift 2
      ;;
    --run-all-exit)
      [ $# -ge 2 ] || die_arg "--run-all-exit requires a value"
      case "$2" in
        ''|*[!0-9-]*) die_arg "invalid --run-all-exit" ;;
        -*)
          rest="${2#-}"
          case "$rest" in ''|*[!0-9]*) die_arg "invalid --run-all-exit" ;; esac
          ;;
      esac
      RUN_ALL_EXIT="$2"
      shift 2
      ;;
    --failure-sig)
      [ $# -ge 2 ] || die_arg "--failure-sig requires a value"
      if [ -n "$2" ]; then
        case "$2" in
          exit-[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F])
            FAILURE_SIG="$2"
            ;;
          *[!0-9a-fA-F]*)
            die_arg "invalid --failure-sig"
            ;;
          *)
            if [ "${#2}" -gt 64 ]; then
              die_arg "--failure-sig exceeds 64 chars"
            fi
            FAILURE_SIG="$2"
            ;;
        esac
      fi
      shift 2
      ;;
    --waiting-room-count)
      [ $# -ge 2 ] || die_arg "--waiting-room-count requires a value"
      case "$2" in ''|*[!0-9]*) die_arg "invalid --waiting-room-count" ;; esac
      WAITING_ROOM_COUNT="$2"
      shift 2
      ;;
    --gpu-idle)
      [ $# -ge 2 ] || die_arg "--gpu-idle requires a value"
      case "$2" in
        0|1) GPU_IDLE="$2" ;;
        *) die_arg "invalid --gpu-idle" ;;
      esac
      shift 2
      ;;
    --now-ms)
      [ $# -ge 2 ] || die_arg "--now-ms requires a value"
      case "$2" in ''|*[!0-9]*) die_arg "invalid --now-ms" ;; esac
      NOW_MS="$2"
      shift 2
      ;;
    --local-hour)
      [ $# -ge 2 ] || die_arg "--local-hour requires a value"
      case "$2" in ''|*[!0-9]*) die_arg "invalid --local-hour" ;; esac
      if [ "$2" -lt 0 ] || [ "$2" -gt 23 ]; then
        die_arg "--local-hour out of range 0..23"
      fi
      LOCAL_HOUR="$2"
      shift 2
      ;;
    --record-outcome)
      [ $# -ge 2 ] || die_arg "--record-outcome requires a value"
      case "$2" in
        ok|fail|rejected) RECORD_OUTCOME="$2" ;;
        *) die_arg "invalid --record-outcome" ;;
      esac
      shift 2
      ;;
    --family)
      [ $# -ge 2 ] || die_arg "--family requires a value"
      case "$2" in
        health_check|brief_nudge|passion_explore|thread_followup|wiki_garden)
          FAMILY="$2"
          ;;
        tool_task:*)
          slug="${2#tool_task:}"
          case "$slug" in
            ''|*[!a-zA-Z0-9_-]*) die_arg "invalid tool_task family" ;;
          esac
          if [ "${#slug}" -gt 40 ]; then
            die_arg "tool_task slug too long"
          fi
          slug_low="$(printf '%s' "$slug" | tr '[:upper:]' '[:lower:]')"
          case "$slug_low" in
            *diary*) die_seal "forbidden diary token in --family" ;;
          esac
          FAMILY="$2"
          ;;
        *)
          die_arg "invalid --family"
          ;;
      esac
      shift 2
      ;;
    *)
      die_arg "unknown or forbidden flag: $1"
      ;;
  esac
done

# 4. Run sealed container with ONLY read-only mounts; emit bounded <= 32 KiB JSON to STDOUT.
set -- docker run --rm \
  --network none \
  --read-only \
  --cap-drop ALL \
  --security-opt no-new-privileges \
  --user 1000:1000 \
  --memory 256m \
  --cpus 1 \
  --pids-limit 64 \
  --tmpfs /tmp:size=32m \
  -e PYTHONDONTWRITEBYTECODE=1 \
  --mount "type=bind,src=${SCRIPT_DIR},dst=/opt/rhythm-tick,readonly" \
  --mount "type=bind,src=${WS_REAL},dst=/workspace,readonly"

if [ -n "$STATE_REAL" ]; then
  set -- "$@" --mount "type=bind,src=${STATE_REAL},dst=/state/tick_state.json,readonly"
fi

set -- "$@" -w /opt/rhythm-tick "${IMAGE}" \
  python3 -I /opt/rhythm-tick/tick_step.py \
  --stdout-bundle \
  --workspace /workspace \
  --mode "${MODE}" \
  --run-all-exit "${RUN_ALL_EXIT}" \
  --waiting-room-count "${WAITING_ROOM_COUNT}" \
  --gpu-idle "${GPU_IDLE}"

if [ -n "$STATE_REAL" ]; then
  set -- "$@" --state-file /state/tick_state.json
fi
if [ -n "$FAILURE_SIG" ]; then
  set -- "$@" --failure-sig "${FAILURE_SIG}"
fi
if [ -n "$NOW_MS" ]; then
  set -- "$@" --now-ms "${NOW_MS}"
fi
if [ -n "$LOCAL_HOUR" ]; then
  set -- "$@" --local-hour "${LOCAL_HOUR}"
fi
if [ -n "$RECORD_OUTCOME" ]; then
  set -- "$@" --record-outcome "${RECORD_OUTCOME}"
fi
if [ -n "$FAMILY" ]; then
  set -- "$@" --family "${FAMILY}"
fi

TMP_OUT="$(mktemp /tmp/noevia-tick-stdout.XXXXXX)"
trap 'rm -f "$TMP_OUT"' EXIT INT TERM

rc=0
"$@" > "$TMP_OUT" || rc=$?
if [ "$rc" -ne 0 ]; then
  exit "$rc"
fi

OUT_BYTES="$(wc -c < "$TMP_OUT" | tr -d ' ')"
if [ "$OUT_BYTES" -gt 32768 ]; then
  die_arg "container stdout bundle exceeded 32768 bytes"
fi
cat "$TMP_OUT"
