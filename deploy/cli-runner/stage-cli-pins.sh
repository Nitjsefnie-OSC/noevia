#!/usr/bin/env bash
# Stage the official CLIs pins.env names into <context>/cli-pins/, each checked against its pinned digest.
# Run at release assembly (never at run time, never in the container).
#
#   stage-cli-pins.sh <context-dir>     (the cli-runner build context, normally deploy/cli-runner)
#
# Only https URLs on the official hosts are fetched. An empty pin stages nothing for that CLI.
set -euo pipefail
ctx=${1:?usage: stage-cli-pins.sh <context-dir>}
here=$(cd -- "$(dirname -- "$0")" && pwd)
pins=$here/pins.env
# KEY=VALUE lines only; never sourced by this script.
val() { sed -n "s/^$1=\([A-Za-z0-9_./:+-]*\)\$/\1/p" "$pins" | tail -n 1; }
mkdir -p "$ctx/cli-pins"
fetch() { # fetch <url> <allowed-prefix> <out> <sha-cmd> <digest>
  local url=$1 prefix=$2 out=$3 cmd=$4 digest=$5 tmp
  case "$url" in "$prefix"*) ;; *) echo "stage-cli-pins: $url is not under $prefix" >&2; exit 1;; esac
  [ -n "$digest" ] || { echo "stage-cli-pins: no digest for $url" >&2; exit 1; }
  tmp=$(mktemp "$ctx/cli-pins/.part.XXXXXX")
  curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 -o "$tmp" "$url"
  echo "$digest  $tmp" | "$cmd" -c - >/dev/null || { rm -f "$tmp"; echo "stage-cli-pins: digest mismatch for $url" >&2; exit 1; }
  mv "$tmp" "$out"
}
v=$(val CLAUDE_VERSION); if [ -n "$v" ]; then
  fetch "$(val CLAUDE_URL)" "https://downloads.claude.ai/claude-code-releases/$v/" "$ctx/cli-pins/claude-$v" sha256sum "$(val CLAUDE_SHA256)"; fi
v=$(val AGY_VERSION); if [ -n "$v" ]; then
  fetch "$(val AGY_URL)" "https://storage.googleapis.com/antigravity-public/antigravity-cli/$v-" "$ctx/cli-pins/agy-$v.tar.gz" sha512sum "$(val AGY_SHA512)"; fi
v=$(val CODEX_VERSION); if [ -n "$v" ]; then
  fetch "$(val CODEX_URL)" "https://github.com/openai/codex/releases/download/rust-v$v/" "$ctx/cli-pins/codex-$v.tar.gz" sha256sum "$(val CODEX_SHA256)"; fi
v=$(val FREEBUFF_VERSION); if [ -n "$v" ]; then
  fp=$(val FREEBUFF_URL_PREFIX); case "$fp" in https://?*/*) ;; *) echo "stage-cli-pins: FREEBUFF_URL_PREFIX must be an https:// URL on the official host, with a path" >&2; exit 1;; esac
  fetch "$(val FREEBUFF_URL)" "$fp" "$ctx/cli-pins/freebuff-$v" sha256sum "$(val FREEBUFF_SHA256)"; fi
echo "stage-cli-pins: staged into $ctx/cli-pins"
