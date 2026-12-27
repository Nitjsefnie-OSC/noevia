#!/usr/bin/env bash
# sccache-slot.sh: run a build/test command with a shared, size-limited sccache compile cache and
# a freshly wiped per-slot Cargo target directory (NEVER a shared Cargo target directory).
#
# Why: Cargo passes --out-dir and -L dependency=<CARGO_TARGET_DIR>/... to rustc. Unique per-worktree
# target dirs cause 0% cross-worktree sccache hits for Rust. Holding an exclusive flock on a fixed
# slot path (<target-root>/slot-<1..N>) and wiping it BEFORE start and on EXIT gives sccache stable
# target paths (high foreign-crate hit rate across worktrees) while guaranteeing zero stale artifacts
# and zero mtime-based rebuild hazards.
#
# Usage:
#   sccache-slot.sh [--cache-dir DIR] [--max-size SIZE] [--target-root DIR] [--lock-dir DIR]
#                   [--slots N] [--disable] -- <command...>
#
# Environment:
#   SCCACHE_DIR          shared cache directory (default: /cache/sccache)
#   SCCACHE_CACHE_SIZE   cache size cap, e.g. 32G, 40G, 512M (default: 32G)
#   SCCACHE_SLOT_ROOT    parent for wiped slot-* target dirs (default: /cache/targets)
#   SCCACHE_SLOT_LOCKS   lock directory (default: /cache/locks)
#   SCCACHE_SLOTS        max concurrent slot target dirs (default: 3)
#   NOEVIA_SCCACHE_SLOT  set to 0 to disable sccache and use a unique wiped target dir (way back)
set -uo pipefail

CACHE_DIR="${SCCACHE_DIR:-/cache/sccache}"
MAX_SIZE="${SCCACHE_CACHE_SIZE:-32G}"
TARGET_ROOT="${SCCACHE_SLOT_ROOT:-/cache/targets}"
LOCK_DIR="${SCCACHE_SLOT_LOCKS:-/cache/locks}"
SLOTS="${SCCACHE_SLOTS:-3}"
DISABLE=0
[ "${NOEVIA_SCCACHE_SLOT:-1}" = "0" ] && DISABLE=1

die() { echo "sccache-slot: $*" >&2; exit 2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --cache-dir) [ $# -ge 2 ] || die "--cache-dir needs a path"; CACHE_DIR=$2; shift 2 ;;
    --max-size) [ $# -ge 2 ] || die "--max-size needs a size (e.g. 32G)"; MAX_SIZE=$2; shift 2 ;;
    --target-root) [ $# -ge 2 ] || die "--target-root needs a path"; TARGET_ROOT=$2; shift 2 ;;
    --lock-dir) [ $# -ge 2 ] || die "--lock-dir needs a path"; LOCK_DIR=$2; shift 2 ;;
    --slots) [ $# -ge 2 ] || die "--slots needs an integer"; SLOTS=$2; shift 2 ;;
    --disable) DISABLE=1; shift ;;
    --) shift; break ;;
    -h|--help) sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown option '$1' (put the command after --)" ;;
  esac
done
[ $# -gt 0 ] || die "no command given (put the command after --)"
[[ "$SLOTS" =~ ^[1-9][0-9]*$ ]] || die "--slots must be a positive integer (got '$SLOTS')"

parse_bytes() {
  local raw=$1
  if [[ "$raw" =~ ^([0-9]+)[Gg][Ii]?[Bb]?$ ]]; then
    echo $(( 10#${BASH_REMATCH[1]} * 1024 * 1024 * 1024 ))
  elif [[ "$raw" =~ ^([0-9]+)[Mm][Ii]?[Bb]?$ ]]; then
    echo $(( 10#${BASH_REMATCH[1]} * 1024 * 1024 ))
  elif [[ "$raw" =~ ^([0-9]+)[Kk][Ii]?[Bb]?$ ]]; then
    echo $(( 10#${BASH_REMATCH[1]} * 1024 ))
  elif [[ "$raw" =~ ^([0-9]+)[Bb]?$ ]]; then
    echo $(( 10#${BASH_REMATCH[1]} ))
  else
    return 1
  fi
}

MAX_BYTES=$(parse_bytes "$MAX_SIZE") || die "invalid --max-size '$MAX_SIZE' (use e.g. 32G, 512M)"
[ "$MAX_BYTES" -gt 0 ] || die "--max-size must be > 0"
MAX_MB=$(( MAX_BYTES / 1048576 ))

dir_bytes() {
  local d=$1
  [ -d "$d" ] || { echo 0; return; }
  python3 - "$d" <<'PY'
import os, sys
root = sys.argv[1]
total = 0
for base, _, files in os.walk(root):
    for f in files:
        p = os.path.join(base, f)
        try:
            total += os.lstat(p).st_size
        except OSError:
            pass
print(total)
PY
}

enforce_cache_cap() {
  local d=$1 cap=$2
  [ -d "$d" ] || return 0
  local cur
  cur=$(dir_bytes "$d")
  if [ "$cur" -le "$cap" ]; then
    return 0
  fi
  # Prune oldest regular files inside $d only (serialized via cache-prune lock) down to 85% of cap.
  local target_bytes=$(( cap * 85 / 100 ))
  local pruned
  pruned=$(python3 - "$d" "$target_bytes" <<'PY'
import os, stat, sys
root = os.path.realpath(sys.argv[1])
target = int(sys.argv[2])
entries = []
total = 0
for base, _, files in os.walk(root):
    for f in files:
        p = os.path.join(base, f)
        try:
            st = os.lstat(p)
            if not stat.S_ISREG(st.st_mode):
                continue
            total += st.st_size
            entries.append((st.st_mtime, st.st_size, p))
        except OSError:
            pass
entries.sort(key=lambda x: x[0])
removed = 0
for _, sz, p in entries:
    if total <= target:
        break
    rp = os.path.realpath(p)
    if not rp.startswith(root + os.sep):
        continue
    try:
        os.unlink(p)
        total -= sz
        removed += 1
    except OSError:
        pass
print(f"{removed} {total}")
PY
  )
  echo "sccache-slot: pruned cache $d (cap=${MAX_SIZE}): removed_files=${pruned%% *} remaining_bytes=${pruned#* }" >&2
}

SCCACHE_CMD="${SCCACHE_BIN:-sccache}"

read_rust_stats() {
  local out hits misses
  out=$("$SCCACHE_CMD" --show-stats 2>/dev/null || true)
  hits=$(awk '/^Cache hits \(Rust\)/ {print $NF; found=1} END{if(!found) print 0}' <<<"$out")
  misses=$(awk '/^Cache misses \(Rust\)/ {print $NF; found=1} END{if(!found) print 0}' <<<"$out")
  echo "${hits:-0} ${misses:-0}"
}

mkdir -p "$TARGET_ROOT" "$LOCK_DIR" || die "failed to create $TARGET_ROOT or $LOCK_DIR"

# Way back: disable sccache and use a unique, freshly wiped target dir cleaned on exit.
if [ "$DISABLE" = "1" ]; then
  uniq_tgt=$(mktemp -d "$TARGET_ROOT/noscc-XXXXXX") || die "failed to create temp target dir"
  cleanup_noscc() { rm -rf -- "$uniq_tgt"; }
  trap cleanup_noscc EXIT
  export CARGO_TARGET_DIR="$uniq_tgt"
  export CARGO_INCREMENTAL=0
  unset RUSTC_WRAPPER || true
  "$@"
  rc=$?
  cleanup_noscc
  trap - EXIT
  wiped=1; [ -e "$uniq_tgt" ] && wiped=0
  echo "SCCACHE_SLOT_SUMMARY slot=disabled cache_dir=$CACHE_DIR size_mb=0 limit_mb=$MAX_MB rust_hits_delta=0 rust_misses_delta=0 hit_rate=n/a target_wiped=$wiped rc=$rc"
  exit "$rc"
fi

mkdir -p "$CACHE_DIR" || die "failed to create cache dir $CACHE_DIR"
export SCCACHE_DIR="$CACHE_DIR"
export SCCACHE_CACHE_SIZE="$MAX_SIZE"
export CARGO_INCREMENTAL=0

# Enforce cap under a dedicated prune lock before starting sccache, and start the shared daemon
# BEFORE acquiring slot flock fd 8 so the daemon never inherits fd 8.
have_sccache=0
if command -v "$SCCACHE_CMD" >/dev/null 2>&1; then
  have_sccache=1
  if command -v flock >/dev/null 2>&1; then
    (
      exec 9>"$LOCK_DIR/sccache-cap.lock"
      flock -w 30 9 && enforce_cache_cap "$CACHE_DIR" "$MAX_BYTES"
    )
  else
    enforce_cache_cap "$CACHE_DIR" "$MAX_BYTES"
  fi
  "$SCCACHE_CMD" --start-server >/dev/null 2>&1 || true
  export RUSTC_WRAPPER="$SCCACHE_CMD"
else
  echo "sccache-slot: warning: $SCCACHE_CMD not found in PATH, running without compiler cache" >&2
  unset RUSTC_WRAPPER || true
fi

# Acquire an exclusive slot lock (1..SLOTS); fallback to a unique temp target dir if all slots busy.
slot_name="fallback"
tgt=""
lock_fd_open=0
if command -v flock >/dev/null 2>&1; then
  for k in $(seq 1 "$SLOTS"); do
    exec 8>"$LOCK_DIR/scc-slot-$k.lock"
    if flock -n 8; then
      slot_name="slot-$k"
      tgt="$TARGET_ROOT/slot-$k"
      lock_fd_open=1
      break
    fi
    exec 8>&-
  done
fi
if [ -z "$tgt" ]; then
  tgt=$(mktemp -d "$TARGET_ROOT/scc-fallback-XXXXXX") || die "failed to create fallback target dir"
fi

# NEVER reuse a Cargo target directory: wipe before start AND on exit, failing closed if wipe fails.
rm -rf -- "$tgt"
[ ! -e "$tgt" ] || die "failed to wipe target dir $tgt before start"
mkdir -p "$tgt" || die "failed to create clean target dir $tgt"

wiped=0
cleanup_slot() {
  rm -rf -- "$tgt"
  if [ ! -e "$tgt" ]; then wiped=1; else wiped=0; fi
  if [ "$lock_fd_open" = "1" ]; then
    exec 8>&- 2>/dev/null || true
    lock_fd_open=0
  fi
}
trap cleanup_slot EXIT

export CARGO_TARGET_DIR="$tgt"

before_hits=0; before_misses=0
if [ "$have_sccache" = "1" ]; then
  read -r before_hits before_misses <<<"$(read_rust_stats 8>&-)"
fi

# Close flock fd 8 in the child so neither a restarted sccache daemon nor any test subprocess can hold the slot lock.
"$@" 8>&-
rc=$?

# Enforce cap after build as well so cache stays within limit on disk.
if [ "$have_sccache" = "1" ]; then
  if command -v flock >/dev/null 2>&1; then
    (
      exec 9>"$LOCK_DIR/sccache-cap.lock"
      flock -w 30 9 && enforce_cache_cap "$CACHE_DIR" "$MAX_BYTES"
    ) 8>&-
  else
    enforce_cache_cap "$CACHE_DIR" "$MAX_BYTES" 8>&-
  fi
fi

after_hits=0; after_misses=0
if [ "$have_sccache" = "1" ]; then
  read -r after_hits after_misses <<<"$(read_rust_stats 8>&-)"
fi

dh=$(( after_hits - before_hits ))
dm=$(( after_misses - before_misses ))
[ "$dh" -lt 0 ] && dh=0
[ "$dm" -lt 0 ] && dm=0
tot=$(( dh + dm ))
if [ "$tot" -gt 0 ]; then
  hit_rate=$(awk -v h="$dh" -v t="$tot" 'BEGIN { printf "%.1f", (h * 100.0) / t }')
else
  hit_rate="0.0"
fi
size_mb=$(( $(dir_bytes "$CACHE_DIR") / 1048576 ))

cleanup_slot
trap - EXIT

echo "SCCACHE_SLOT_SUMMARY slot=$slot_name cache_dir=$CACHE_DIR size_mb=$size_mb limit_mb=$MAX_MB rust_hits_delta=$dh rust_misses_delta=$dm hit_rate=${hit_rate}% target_wiped=$wiped rc=$rc"
exit "$rc"
