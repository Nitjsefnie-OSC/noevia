#!/usr/bin/env bash
# Wave 4 Mechanic 1: Structural sealed container runner for zero-LLM background tick.
#
# Diary isolation is STRUCTURAL: this wrapper mounts ONLY the script dir (:ro), the
# non-Diary workspace dir (:ro), and the tick state output dir (:rw). No Diary path
# exists anywhere inside the container mount namespace.
#
# Usage:
#   run-sealed-tick.sh --workspace <dir> --out <dir> [extra tick_step.py flags...]

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
IMAGE="${NOEVIA_TICK_IMAGE:-python:3-alpine}"

WORKSPACE=""
OUT_DIR=""
EXTRA_ARGS=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    --workspace)
      [[ $# -ge 2 ]] || { echo "error: --workspace requires a path" >&2; exit 2; }
      WORKSPACE="$2"
      shift 2
      ;;
    --out)
      [[ $# -ge 2 ]] || { echo "error: --out requires a path" >&2; exit 2; }
      OUT_DIR="$2"
      shift 2
      ;;
    *)
      EXTRA_ARGS+=("$1")
      shift
      ;;
  esac
done

if [[ -z "$WORKSPACE" || -z "$OUT_DIR" ]]; then
  echo "error: both --workspace and --out are required" >&2
  exit 2
fi

# Structural pre-mount checks: refuse symlinks and any Diary path before mounting.
if [[ -L "$WORKSPACE" || ! -d "$WORKSPACE" ]]; then
  echo "diary_seal_violation: workspace must be a real non-symlink directory" >&2
  exit 3
fi
if [[ -L "$OUT_DIR" || ! -d "$OUT_DIR" ]]; then
  echo "diary_seal_violation: out dir must be a real non-symlink directory" >&2
  exit 3
fi

WS_REAL="$(realpath -e "$WORKSPACE")"
OUT_REAL="$(realpath -e "$OUT_DIR")"

for p in "$WS_REAL" "$OUT_REAL"; do
  lower="$(printf "%s" "$p" | tr "[:upper:]" "[:lower:]")"
  case "$lower" in
    *noevia-diary*|*noevia_diary*|*/diary|*/diary/*|*diaryro*|*cowork-diary-extras*)
      echo "diary_seal_violation: forbidden Diary path in mount target" >&2
      exit 3
      ;;
  esac
done

exec docker run --rm \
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
  -v "${SCRIPT_DIR}:/opt/rhythm-tick:ro" \
  -v "${WS_REAL}:/workspace:ro" \
  -v "${OUT_REAL}:/out:rw" \
  -w /opt/rhythm-tick \
  "${IMAGE}" \
  python3 -I /opt/rhythm-tick/tick_step.py \
    --workspace /workspace \
    --out /out \
    "${EXTRA_ARGS[@]}"
