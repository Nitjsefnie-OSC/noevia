#!/usr/bin/env bash
# Runs the tests that need the pinned claude (sidecar/test/claude-pinned.test.mjs) against exactly the release pins.env
# names: once a turn is over, nothing of the chat stays in the account's home. Only the real binary can show that.
# Required for every bump of claude or of the Agent SDK. No sign-in is used: a mock answers.
#
#   check-claude-pin.sh [binary]   (default: download CLAUDE_URL; a given file must still match CLAUDE_SHA256)
#   Needs node, and the sidecar's node_modules (npm ci in deploy/cli-runner/sidecar).
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
pins=$here/pins.env
die() { echo "check-claude-pin: $*" >&2; exit 1; }
# KEY=VALUE lines only; never sourced by this script.
val() { sed -n "s/^$1=\([A-Za-z0-9_./:+-]*\)\$/\1/p" "$pins" | tail -n 1; }
version=$(val CLAUDE_VERSION); url=$(val CLAUDE_URL); sha=$(val CLAUDE_SHA256)
[ -n "$version" ] || { echo "check-claude-pin: no claude is pinned"; exit 0; }
case "$url" in "https://downloads.claude.ai/claude-code-releases/$version/"*) ;; *) die "CLAUDE_URL is not release $version";; esac
[ -n "$sha" ] || die "no CLAUDE_SHA256"
[ -d "$here/sidecar/node_modules" ] || die "run npm ci in deploy/cli-runner/sidecar first"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
claude=$tmp/claude
if [ -n "${1:-}" ]; then cp -- "$1" "$claude"; else
  curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 -o "$claude" "$url"
fi
echo "$sha  $claude" | sha256sum -c - >/dev/null || die "the binary does not match CLAUDE_SHA256"
chmod 0755 "$claude"
cd "$here/sidecar"
NOEVIA_TEST_CLAUDE=$claude node --test --test-reporter=tap test/claude-pinned.test.mjs 2>&1 | tee "$tmp/test.log" || die "a test failed"
# Every one of them ran and passed: a test that no longer runs is not a pass.
grep -q '^# pass 5$' "$tmp/test.log" && grep -q '^# skipped 0$' "$tmp/test.log" || die "expected 5 passing tests"
echo "check-claude-pin: claude $version ok (5 tests)"
