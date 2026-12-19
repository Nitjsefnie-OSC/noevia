#!/usr/bin/env bash
# check-cargo-lock.sh: fail if a diff touches any Cargo.toml or Cargo.lock
# and rs/Cargo.lock is out of sync for `--locked` builds.
#
# Usage:
#   check-cargo-lock.sh [--diff <range>] [--manifest <path>] [--repo <dir>]
#
# Defaults:
#   --diff      origin/main..HEAD
#   --manifest  rs/Cargo.toml
#   --repo      .
set -uo pipefail

diff_range="origin/main..HEAD"
manifest="rs/Cargo.toml"
repo="."
cargo_bin="${CARGO:-cargo}"

usage() {
  echo "usage: check-cargo-lock.sh [--diff <range>] [--manifest <path>] [--repo <dir>]" >&2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --diff)
      [ $# -ge 2 ] || { usage; exit 2; }
      diff_range="$2"; shift 2 ;;
    --manifest)
      [ $# -ge 2 ] || { usage; exit 2; }
      manifest="$2"; shift 2 ;;
    --repo)
      [ $# -ge 2 ] || { usage; exit 2; }
      repo="$2"; shift 2 ;;
    -h|--help)
      sed -n '2,12p' "$0"; exit 0 ;;
    *)
      echo "check-cargo-lock: unknown argument: $1" >&2
      usage; exit 2 ;;
  esac
done

if [ ! -d "$repo" ]; then
  echo "check-cargo-lock: repo directory not found: $repo" >&2
  exit 2
fi

changed=$(git -C "$repo" diff --name-only "$diff_range" 2>&1) || {
  echo "check-cargo-lock: failed to compute git diff for range '$diff_range':" >&2
  echo "$changed" >&2
  exit 2
}

cargo_files=$(printf '%s\n' "$changed" | grep -E '(^|/)Cargo\.(toml|lock)$' || true)
if [ -z "$cargo_files" ]; then
  echo "check-cargo-lock: skip (no Cargo.toml or Cargo.lock changes in $diff_range)"
  exit 0
fi

manifest_path="$repo/$manifest"
if [ ! -f "$manifest_path" ]; then
  echo "check-cargo-lock: FAIL Cargo files changed in $diff_range but manifest is missing: $manifest_path" >&2
  printf '  %s\n' $cargo_files >&2
  exit 1
fi

out=$("$cargo_bin" metadata --locked --manifest-path "$manifest_path" --format-version 1 2>&1 >/dev/null)
rc=$?
if [ $rc -ne 0 ]; then
  {
    echo "check-cargo-lock: FAIL $manifest is out of sync with its Cargo.lock (cargo metadata --locked failed, exit $rc)."
    echo "Touched Cargo files in $diff_range:"
    printf '  %s\n' $cargo_files
    echo "Fix: run 'cargo metadata --manifest-path $manifest --format-version 1 >/dev/null' (or update the lockfile) and commit the updated Cargo.lock."
    echo "--- cargo stderr ---"
    printf '%s\n' "$out" | head -n 30
  } >&2
  exit 1
fi

echo "check-cargo-lock: ok ($manifest matches Cargo.lock)"
exit 0
