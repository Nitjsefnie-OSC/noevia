#!/usr/bin/env bash
# Runs the tests that need the pinned claude (sidecar/test/claude-turn-pinned.test.mjs) against exactly the release
# pins.env names. They hold what Claude turns rely on and only the real binary can show: which model each alias is, no
# tool offered or run, nothing planted in the home read or started, no host outside the runner's list. Required for every
# claude or Agent SDK bump (CI job "Codex pin" in .github/workflows/ci.yml runs it). No sign-in and no real request.
#
#   check-claude-turns-pin.sh [binary]   (default: download CLAUDE_URL; a given file must still match CLAUDE_SHA256)
#   Needs node, openssl, prlimit and the sidecar's node_modules (npm ci in deploy/cli-runner/sidecar).
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
pins=$here/pins.env
die() { echo "check-claude-turns-pin: $*" >&2; exit 1; }
# KEY=VALUE lines only; never sourced by this script.
val() { sed -n "s/^$1=\([A-Za-z0-9_./:+-]*\)\$/\1/p" "$pins" | tail -n 1; }
version=$(val CLAUDE_VERSION); url=$(val CLAUDE_URL); sha=$(val CLAUDE_SHA256)
[ -n "$version" ] || { echo "check-claude-turns-pin: no claude is pinned"; exit 0; }
case "$url" in "https://downloads.claude.ai/claude-code-releases/$version/"*) ;; *) die "CLAUDE_URL is not release $version";; esac
[ -n "$sha" ] || die "no CLAUDE_SHA256"
sdk=$here/sidecar/node_modules/@anthropic-ai/claude-agent-sdk/package.json
[ -f "$sdk" ] || die "run npm ci in deploy/cli-runner/sidecar first"
# Each Agent SDK release names the Claude Code it was made for.
node -e 'process.exit(require(process.argv[1]).claudeCodeVersion === process.argv[2] ? 0 : 1)' "$sdk" "$version" \
  || die "the Agent SDK in the sidecar was not made for claude $version"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
claude=$tmp/claude
if [ -n "${1:-}" ]; then cp -- "$1" "$claude"; else
  curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 -o "$claude" "$url"
fi
echo "$sha  $claude" | sha256sum -c - >/dev/null || die "the binary does not match CLAUDE_SHA256"
chmod 0755 "$claude"
# The address space the runner gives sign-in and status commands (rs/bins/cli-runner/src/config.rs, 1.5 GiB).
mkdir "$tmp/home"
capped() { env -i PATH=/usr/bin:/bin HOME="$tmp/home" CLAUDE_CONFIG_DIR="$tmp/home" DISABLE_AUTOUPDATER=1 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
  prlimit --as=$((1536 * 1024 * 1024)) --nofile=1024 "$claude" "$@"; }
[ "$(capped --version)" = "$version (Claude Code)" ] || die "claude --version is not $version in 1.5 GiB of address space"
capped auth status --json | grep -q '"loggedIn": *false' || die "claude auth status does not answer in 1.5 GiB of address space"
cd "$here/sidecar"
want=$(grep -c '^test(' test/claude-turn-pinned.test.mjs)
NOEVIA_TEST_CLAUDE=$claude node --test --test-reporter=tap test/claude-turn-pinned.test.mjs 2>&1 | tee "$tmp/test.log" || die "a test failed"
# Every one of them ran and passed: a test that no longer runs is not a pass.
grep -qx "# pass $want" "$tmp/test.log" && grep -qx '# skipped 0' "$tmp/test.log" || die "expected $want passing tests"
echo "check-claude-turns-pin: claude $version ok ($want tests)"
