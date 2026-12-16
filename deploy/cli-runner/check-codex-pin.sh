#!/usr/bin/env bash
# Runs the tests that need the pinned codex (rs/bins/cli-runner/tests/codex_pinned.rs) against exactly the release
# pins.env names. They hold what Codex turns rely on and only the real binary can show: the tools stay off, the
# code-mode host is never started, the files a turn leaves are the ones the runner expects. Required for every codex
# pin bump (CI job "Codex pin" in .github/workflows/ci.yml): a renamed feature or a changed default turns it red.
#
#   check-codex-pin.sh [tarball]   (default: download CODEX_URL; a given file must still match CODEX_SHA256)
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
repo=$(cd -- "$here/../.." && pwd)
pins=$here/pins.env
die() { echo "check-codex-pin: $*" >&2; exit 1; }
# KEY=VALUE lines only; never sourced by this script.
val() { sed -n "s/^$1=\([A-Za-z0-9_./:+-]*\)\$/\1/p" "$pins" | tail -n 1; }
version=$(val CODEX_VERSION); url=$(val CODEX_URL); sha=$(val CODEX_SHA256)
[ -n "$version" ] || { echo "check-codex-pin: no codex is pinned"; exit 0; }
case "$url" in "https://github.com/openai/codex/releases/download/rust-v$version/"*) ;; *) die "CODEX_URL is not the rust-v$version release";; esac
[ -n "$sha" ] || die "no CODEX_SHA256"
# The tests run the bare binary: a system config in the image could switch back on what they show to be off.
! grep -q '/etc/codex' "$here/Dockerfile" || die "the image writes under /etc/codex, which these tests do not see"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
tarball=${1:-}
if [ -z "$tarball" ]; then
  tarball=$tmp/codex.tar.gz
  curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 -o "$tarball" "$url"
fi
echo "$sha  $tarball" | sha256sum -c - >/dev/null || die "the tarball does not match CODEX_SHA256"
mkdir "$tmp/bin"
tar -xzf "$tarball" -C "$tmp/bin"
codex=$tmp/bin/codex-x86_64-unknown-linux-musl
[ -x "$codex" ] || die "no codex binary in the tarball"
"$codex" --version | grep -qxF "codex-cli $version" || die "the binary is not codex $version"
cd "$repo/rs"
want=$(grep -c '^#\[ignore' bins/cli-runner/tests/codex_pinned.rs)
[ "$want" -ge 1 ] || die "no pinned-binary tests found"
NOEVIA_TEST_CODEX=$codex cargo test --locked -p cli-runner --test codex_pinned -- --ignored --test-threads=1 2>&1 | tee "$tmp/test.log"
# Every one of them ran and passed: a test that no longer runs is not a pass.
grep -q "^test result: ok\. $want passed; 0 failed; 0 ignored" "$tmp/test.log" || die "expected $want passing tests"
echo "check-codex-pin: codex $version ok ($want tests)"
