#!/usr/bin/env bash
# deploy/tools/shard-test-script.sh cuts a long test script into scenarios and deals them to N jobs. This proves, for
# each script CI shards, that the scenarios tile the script from the first boundary to the final report with no gap and
# no overlap, and that every one of the N shards gets at least one scenario, so no `check` is dropped or run twice.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
tool="$here/tools/shard-test-script.sh"
fails=0
verify() { # <script> <n> <regex>
  local script=$1 n=$2 re=$3 plan first last
  plan=$(bash "$tool" --list "$script" "$n" "$re")
  first=$(grep -n -E "$re" "$script" | head -1 | cut -d: -f1)
  last=$(awk 'END{print NR}' <<<"$plan")
  [ "$last" -ge "$n" ] || { echo "FAIL $script: $last scenarios for $n shards"; fails=$((fails+1)); return; }
  awk -v first="$first" -v n="$n" -v s="$script" '
    BEGIN { exp_start = first }
    { if ($1 != exp_start) { printf "FAIL %s: gap or overlap at line %d (expected %d)\n", s, $1, exp_start; bad = 1 }
      if ($2 < $1) { printf "FAIL %s: empty scenario at %d\n", s, $1; bad = 1 }
      exp_start = $2 + 1; seen[$3] = 1 }
    END { for (i = 1; i <= n; i++) if (!seen[i]) { printf "FAIL %s: shard %d has no scenario\n", s, i; bad = 1 }
          if (!bad) printf "ok - %s: scenarios tile lines %d..%d across %d shards\n", s, first, exp_start - 1, n
          exit bad }' <<<"$plan" || fails=$((fails+1))
}
verify "$here/release-kit/tests/test-web-kit.sh" 4 '^setup '
verify "$here/release-kit/tests/test-diary-kit.sh" 3 '^setup '
verify "$here/backups/tests/test-backup-crypt.sh" 3 '^env_ '
# The stride mode (test-assemble-release.sh): over a synthetic script of 25 checks and 3 shards in blocks of 4, every check
# is evaluated in exactly one shard.
d=$(mktemp -d); trap 'rm -rf "$d"' EXIT
cat > "$d/t.sh" <<'T'
passes=0; fails=0
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; fi; }
for k in $(seq 1 25); do bash /x/assemble-release.sh "$k" >/dev/null 2>&1; check "c$k" "true"; done
[ "$fails" -eq 0 ]
T
: > "$d/all"
for s in 1 2 3; do bash "$here/tools/stride-shard-test-script.sh" "$d/t.sh" $s 3 4 | grep '^ok - ' >> "$d/all" || fails=$((fails+1)); done
if [ "$(sort "$d/all" | uniq | wc -l)" = 25 ] && [ "$(wc -l < "$d/all")" = 25 ]; then echo "ok - stride mode: 25 checks, each evaluated once across 3 shards"; else echo "FAIL - stride mode: $(wc -l < "$d/all") evaluations"; fails=$((fails+1)); fi
[ "$fails" = 0 ]
