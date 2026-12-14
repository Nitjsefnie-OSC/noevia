#!/usr/bin/env bash
# Run shard I of N of a long, sequential shell test script, on one CI runner.
#
#   shard-test-script.sh <script> <I> <N> <boundary-regex>
#
# The slow deploy test scripts are one long file of independent scenarios: each starts from a fresh fixture
# (`setup <name>`, `env_ <name>`) and nothing after it reads what an earlier scenario left. <boundary-regex> names the
# line that opens such a scenario (matched at column 0). The script is cut there: the lines before the first boundary
# (the preamble) and the trailing summary always run; the scenarios are dealt to the N shards by size. In a scenario
# that is not this shard's, only the top-level shell function definitions are kept, so a helper defined mid-file still
# exists for the scenarios that are. Every `check` of the script runs in exactly one shard.
#
# `--list <script> <N> <regex>` prints "<shard> <first line> <last line>" for every scenario (for review).
set -euo pipefail
mode=run
if [ "${1:-}" = --list ]; then mode=list; shift; fi
script=$1; if [ "$mode" = list ]; then n=$2; re=$3; i=0; else i=$2; n=$3; re=$4; fi
[ -f "$script" ] || { echo "no such script: $script" >&2; exit 2; }

# Segment table: "<start> <end> <shard>" per scenario, balanced by line count (greedy, deterministic).
plan() {
  awk -v re="$re" -v n="$n" '
    { lines[NR] = $0 }
    END {
      total = NR; k = 0
      for (l = 1; l <= total; l++) if (lines[l] ~ re) { k++; start[k] = l }
      if (k == 0) { print "no scenario boundary matches" > "/dev/stderr"; exit 2 }
      # The trailing summary: from the last line that starts the final report (a line beginning with echo and a count).
      tail = total + 1
      for (l = total; l > start[k]; l--) if (lines[l] ~ /^echo "[^"]*(passed|failed)/) { tail = l; break }
      for (a = 1; a <= k; a++) { e[a] = (a < k ? start[a+1] - 1 : tail - 1); sz[a] = e[a] - start[a] + 1; ord[a] = a }
      for (a = 1; a <= k; a++) { m = a; for (b = a + 1; b <= k; b++) if (sz[ord[b]] > sz[ord[m]]) m = b; t = ord[a]; ord[a] = ord[m]; ord[m] = t }
      for (s = 1; s <= n; s++) load[s] = 0
      for (a = 1; a <= k; a++) { s = 1; for (c = 2; c <= n; c++) if (load[c] < load[s]) s = c; load[s] += sz[ord[a]]; own[ord[a]] = s }
      for (a = 1; a <= k; a++) print start[a], e[a], own[a]
    }' "$script"
}

if [ "$mode" = list ]; then plan; exit 0; fi

tmp="$(dirname "$script")/.shard-$i-of-$n.$$.$(basename "$script")"
trap 'rm -f "$tmp"' EXIT
plan > "$tmp.plan"; trap 'rm -f "$tmp" "$tmp.plan"' EXIT
awk -v i="$i" -v plan="$tmp.plan" '
  BEGIN { k = 0; while ((getline line < plan) > 0) { split(line, p, " "); k++; s[k] = p[1] + 0; e[k] = p[2] + 0; o[k] = p[3] + 0 } seg = 0; infn = 0 }
  { lines[NR] = $0 }
  END {
    first = s[1]
    for (l = 1; l < first; l++) print lines[l]
    for (a = 1; a <= k; a++) {
      if (o[a] == i) { for (l = s[a]; l <= e[a]; l++) print lines[l]; continue }
      infn = 0
      for (l = s[a]; l <= e[a]; l++) {
        t = lines[l]
        if (infn) { print t; if (t ~ /^\}/) infn = 0; continue }
        if (t ~ /^[A-Za-z_][A-Za-z0-9_]*\(\) *\{/) {
          print t
          if (t !~ /\}[ ;]*$/) infn = 1
        }
      }
    }
    for (l = e[k] + 1; l <= NR; l++) print lines[l]
  }' "$script" > "$tmp"
chmod +x "$tmp"
bash "$tmp"
