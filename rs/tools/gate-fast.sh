#!/usr/bin/env bash
# The full noevia-rs test gate, run in parallel: the same tests as `cargo test --locked --workspace --no-fail-fast`.
#
#   tools/gate-fast.sh              run every test (cargo-nextest) and every doc-test, fail if any fails
#   tools/gate-fast.sh names        print the sorted test names the fast gate runs (nextest list + doc-test list)
#   tools/gate-fast.sh cargo-names  print the test names plain `cargo test -- --list` knows (the "before" of a diff)
#
# Why: `cargo test` runs the test binaries one after another, so the wall time is the sum of every binary's
# slowest test while the machine sits mostly idle. cargo-nextest starts every test as its own process and runs as
# many at once as there are CPUs. It runs the same tests with the same assertions; only the order and the overlap
# change. Long tests start first (.config/nextest.toml priorities).
#
# cargo-nextest is a developer tool, installed on the build host only (never in a product build or image):
#   cargo install --locked --version 0.9.152 cargo-nextest --root /cache/tools/nextest   (Buildhost; PATH is set below)
# A test must not share anything a sibling process could touch: bind port 0 (or the free-port helper), use a
# tempdir for files, and need no process-wide state set up by another test (one test per process here).
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="${NEXTEST_BIN_DIR:-/cache/tools/nextest/bin}:$PATH"
want=0.9.152
have=$(cargo nextest --version 2>/dev/null | awk 'NR==1{print $2}' || true)
if [ "$have" != "$want" ]; then
  echo "gate-fast: cargo-nextest $want is required (found: ${have:-none}); see the header of $0" >&2
  exit 2
fi

mode=${1:-run}
case "$mode" in
  run)
    rc=0
    cargo nextest run --locked --workspace --no-fail-fast --status-level fail --final-status-level fail || rc=$?
    # nextest does not run doc-tests; run them as cargo test does.
    cargo test --locked --workspace --doc --no-fail-fast || rc=$?
    exit $rc
    ;;
  names)
    {
      cargo nextest list --locked --workspace --run-ignored all --message-format oneline 2>/dev/null | awk '{print $2}'
      cargo test --locked --workspace --doc -- --list --format terse 2>/dev/null | sed -n 's/: test$//p'
    } | LC_ALL=C sort
    ;;
  cargo-names)
    cargo test --locked --workspace --no-fail-fast -- --list --format terse 2>/dev/null | sed -n 's/: test$//p' | LC_ALL=C sort
    ;;
  *)
    echo "usage: $0 [run|names|cargo-names]" >&2
    exit 2
    ;;
esac
