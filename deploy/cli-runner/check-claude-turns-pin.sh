#!/usr/bin/env bash
# Runs the tests that need the pinned claude (sidecar/test/claude-turn-pinned.test.mjs) against exactly the release
# pins.env names. They hold what Claude turns rely on and only the real binary can show: which model each alias is, no
# tool offered or run, nothing planted in the home read or started, no host outside the runner's list. Required for every
# claude or Agent SDK bump (CI job "Codex pin" in .github/workflows/ci.yml runs it). No sign-in and no real request.
# The program only ever runs in a cage: a container without a network, as nobody, without capabilities or new
# privileges, on a read-only system, with a home that is gone afterwards.
#
#   check-claude-turns-pin.sh [binary]   (default: download CLAUDE_URL; a given file must still match CLAUDE_SHA256)
#   Needs docker, node, openssl and the sidecar's node_modules (npm ci in deploy/cli-runner/sidecar).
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
mkdir "$tmp/certs"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=api.anthropic.com -addext subjectAltName=DNS:api.anthropic.com \
  -keyout "$tmp/certs/key.pem" -out "$tmp/certs/cert.pem" 2>/dev/null
chmod 0755 "$tmp/certs"; chmod 0644 "$tmp/certs/"*   # a made-up key: the cage's user must read it
# The sidecar's own Node image, by its digest.
image=$(sed -n 's/^FROM \(node:[^ ]*@sha256:[0-9a-f]*\) AS sidecar$/\1/p' "$here/Dockerfile")
[ -n "$image" ] || die "no Node image in the Dockerfile"
repo=$(cd -- "$here/../.." && pwd)
cage() {
  docker run --rm --init --network none --user 65534:65534 --cap-drop ALL --security-opt no-new-privileges --read-only \
    --memory 6g --pids-limit 1024 --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777,size=1g \
    -v "$claude:/pinned/claude:ro" -v "$tmp/certs:/pinned/certs:ro" -v "$here/sidecar:/repo/deploy/cli-runner/sidecar:ro" \
    -v "$repo/rs/crates/cli-runner-proto/src/models.rs:/repo/rs/crates/cli-runner-proto/src/models.rs:ro" \
    -v "$repo/rs/bins/cli-runner/src/egress.rs:/repo/rs/bins/cli-runner/src/egress.rs:ro" \
    -e NOEVIA_TEST_CLAUDE=/pinned/claude -e NOEVIA_TEST_CERTS=/pinned/certs -w /repo/deploy/cli-runner/sidecar "$image" "$@"
}
# The address space the runner gives sign-in and status commands (rs/bins/cli-runner/src/config.rs, 1.5 GiB).
capped() { cage env -i PATH=/usr/bin:/bin HOME=/tmp CLAUDE_CONFIG_DIR=/tmp DISABLE_AUTOUPDATER=1 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
  prlimit --as=$((1536 * 1024 * 1024)) --nofile=1024 /pinned/claude "$@"; }
[ "$(capped --version)" = "$version (Claude Code)" ] || die "claude --version is not $version in 1.5 GiB of address space"
said=$(capped auth status --json || true)   # signed out: exit 1
grep -q '"loggedIn": *false' <<<"$said" || die "claude auth status does not answer in 1.5 GiB of address space"
want=$(grep -c '^test(' "$here/sidecar/test/claude-turn-pinned.test.mjs")
cage node --test --test-reporter=tap test/claude-turn-pinned.test.mjs 2>&1 | tee "$tmp/test.log" || die "a test failed"
# Every one of them ran and passed: a test that no longer runs is not a pass.
grep -qx "# pass $want" "$tmp/test.log" && grep -qx '# skipped 0' "$tmp/test.log" || die "expected $want passing tests"
echo "check-claude-turns-pin: claude $version ok ($want tests)"
