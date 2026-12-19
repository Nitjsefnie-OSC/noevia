#!/usr/bin/env bash
# Sharded run of the web image's qualification suite (build/web.Dockerfile, "build" stage).
#
# The Dockerfile used to run `node --test ... tests/client/*.test.cjs tests/server/*.test.cjs` serially inside the
# image build (about 21 minutes of a 28 minute CI job). CI now builds the image with WEB_QUALIFY_TESTS=0 and runs the
# same files here, N shards side by side, each in the same pinned node image, so no test file is dropped or added:
# `check` proves the shards are an exact partition of the Dockerfile's two globs.
#
#   web-qualification.sh layout <repo-root> <dest>   lay web/ + core/server + core/tests out as the Dockerfile's /app
#   web-qualification.sh files  <dest>               every test file, in the Dockerfile's glob order
#   web-qualification.sh shard  <dest> <i> <n>       the files of shard i of n (1-based), balanced by weights
#   web-qualification.sh check  <dest> <n>           shards 1..n are an exact partition of `files`
#   web-qualification.sh run    <dest> <i> <n>       run shard i of n here (node on PATH; first checks the pinned dav-parse.wasm
#                                                    with tests/server/dav-parse-preflight.cjs); shard 1 also runs the isolated
#                                                    code-actions performance qualification, like the Dockerfile
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
weights="$here/web-qualification-weights.txt"
perf=tests/server/code-actions-performance.qualification.cjs

usage() { sed -n '2,16p' "${BASH_SOURCE[0]}" >&2; exit 2; }

cmd="${1:-}"; [ -n "$cmd" ] || usage
shift

layout() {
  local root=$1 dest=$2
  mkdir -p "$dest"
  # web/ (without node_modules), then core/server as ./server and core/tests as ./tests, as the Dockerfile COPYs do.
  (cd "$root/web" && tar -cf - --exclude=./node_modules .) | tar -xf - -C "$dest"
  mkdir -p "$dest/server" "$dest/tests"
  (cd "$root/core/server" && tar -cf - --exclude=./ui-data --exclude=./node_modules .) | tar -xf - -C "$dest/server"
  (cd "$root/core/tests" && tar -cf - .) | tar -xf - -C "$dest/tests"
  mkdir -p "$dest/tests/reference"
}

files() {
  local dest=$1
  (cd "$dest" && for f in tests/client/*.test.cjs tests/server/*.test.cjs; do [ -e "$f" ] && echo "$f"; done)
}

# Greedy longest-processing-time assignment over the files; weights file: "<seconds> <file>", default 5 s.
# Deterministic: ties are broken by file name, shards by index.
shard() {
  local dest=$1 i=$2 n=$3
  files "$dest" | awk -v n="$n" -v i="$i" -v wf="$weights" '
    BEGIN { while ((getline line < wf) > 0) { if (line ~ /^#/ || line == "") continue; split(line, p, " "); w[p[2]] = p[1] + 0 } }
    { f[NR] = $0; wt[NR] = ($0 in w) ? w[$0] : 5 }
    END {
      for (a = 1; a <= NR; a++) idx[a] = a
      # selection sort, heaviest first, ties by name (NR is small: ~490)
      for (a = 1; a <= NR; a++) { m = a; for (b = a + 1; b <= NR; b++) if (wt[idx[b]] > wt[idx[m]] || (wt[idx[b]] == wt[idx[m]] && f[idx[b]] < f[idx[m]])) m = b; t = idx[a]; idx[a] = idx[m]; idx[m] = t }
      for (s = 1; s <= n; s++) load[s] = 0
      for (a = 1; a <= NR; a++) { s = 1; for (k = 2; k <= n; k++) if (load[k] < load[s]) s = k; load[s] += wt[idx[a]]; own[idx[a]] = s }
      for (a = 1; a <= NR; a++) if (own[a] == i) print f[a]
    }'
}

check() {
  local dest=$1 n=$2 tmp
  tmp=$(mktemp -d)
  files "$dest" | sort > "$tmp/all"
  for ((i = 1; i <= n; i++)); do shard "$dest" "$i" "$n" > "$tmp/s$i"; done
  cat "$tmp"/s* | sort > "$tmp/union"
  diff "$tmp/all" "$tmp/union" || { echo "shards are not an exact partition of the test files" >&2; rm -rf "$tmp"; exit 1; }
  [ "$(sort -u "$tmp/union" | wc -l)" = "$(wc -l < "$tmp/union")" ] || { echo "a test file is in two shards" >&2; rm -rf "$tmp"; exit 1; }
  for ((i = 1; i <= n; i++)); do [ -s "$tmp/s$i" ] || { echo "shard $i is empty" >&2; rm -rf "$tmp"; exit 1; }; done
  echo "ok: $(wc -l < "$tmp/all") test files in $n shards, none dropped, none repeated"
  rm -rf "$tmp"
}

run() {
  local dest=$1 i=$2 n=$3 list rc=0
  list=$(shard "$dest" "$i" "$n")
  cd "$dest"
  echo "web-qualification: shard $i/$n, $(wc -l <<<"$list") files"
  # Same environment and flags as the Dockerfile's test step.
  export DAV_PARSE_WASM_REQUIRED=1
  # One line that names the cause if the pinned dav-parse.wasm is missing, instead of dozens of scattered failures.
  node tests/server/dav-parse-preflight.cjs || return 1
  # shellcheck disable=SC2086
  node --test --test-concurrency=1 --test-timeout=120000 $list || rc=$?
  if [ "$rc" = 0 ] && [ "$i" = 1 ]; then
    node --test --test-concurrency=1 "$perf" || rc=$?
  fi
  return "$rc"
}

case "$cmd" in
  layout) [ $# = 2 ] || usage; layout "$@" ;;
  files) [ $# = 1 ] || usage; files "$@" ;;
  shard) [ $# = 3 ] || usage; shard "$@" ;;
  check) [ $# = 2 ] || usage; check "$@" ;;
  run) [ $# = 3 ] || usage; run "$@" ;;
  *) usage ;;
esac
