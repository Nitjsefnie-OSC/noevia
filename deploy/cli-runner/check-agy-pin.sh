#!/usr/bin/env bash
# Runs the tests that need the pinned agy (rs/bins/cli-runner/tests/agy_pinned.rs) against exactly the release
# pins.env names. They hold what Gemini turns rely on and only the real binary can show: the runner's hook refuses
# every tool, a broken hook stops the turn, and the sign-in state survives the sweep. Required for every agy pin bump
# (CI job "Codex pin" in .github/workflows/ci.yml runs it): a renamed tool or a changed hook format turns it red.
#
#   check-agy-pin.sh [tarball]   (default: download AGY_URL; a given file must still match AGY_SHA512)
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
repo=$(cd -- "$here/../.." && pwd)
pins=$here/pins.env
die() { echo "check-agy-pin: $*" >&2; exit 1; }
# KEY=VALUE lines only; never sourced by this script.
val() { sed -n "s/^$1=\([A-Za-z0-9_./:+-]*\)\$/\1/p" "$pins" | tail -n 1; }
version=$(val AGY_VERSION); url=$(val AGY_URL); sha=$(val AGY_SHA512)
[ -n "$version" ] || { echo "check-agy-pin: no agy is pinned"; exit 0; }
case "$url" in "https://storage.googleapis.com/antigravity-public/antigravity-cli/$version-"*) ;; *) die "AGY_URL is not the $version release";; esac
[ -n "$sha" ] || die "no AGY_SHA512"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
tarball=${1:-}
if [ -z "$tarball" ]; then
  tarball=$tmp/agy.tar.gz
  curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 -o "$tarball" "$url"
fi
echo "$sha  $tarball" | sha512sum -c - >/dev/null || die "the tarball does not match AGY_SHA512"
mkdir "$tmp/bin"
tar -xzf "$tarball" -C "$tmp/bin"
agy=$(find "$tmp/bin" -type f -name antigravity -perm -u+x | head -n 1)
[ -n "$agy" ] || die "no agy binary in the tarball"
cd "$repo/rs"
want=$(grep -c '^#\[ignore' bins/cli-runner/tests/agy_pinned.rs)
[ "$want" -ge 1 ] || die "no pinned-binary tests found"
NOEVIA_TEST_AGY=$agy cargo test --locked -p cli-runner --test agy_pinned -- --ignored --test-threads=1 2>&1 | tee "$tmp/test.log"
# Every one of them ran and passed: a test that no longer runs is not a pass.
grep -q "^test result: ok\. $want passed; 0 failed; 0 ignored" "$tmp/test.log" || die "expected $want passing tests"
echo "check-agy-pin: agy $version ok ($want tests)"
