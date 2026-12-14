#!/usr/bin/env bash
# Run shard I of N of test-assemble-release.sh-style scripts: one long chain of scenarios that share a synthetic
# repository and cannot be cut apart, but whose cost is the `assemble-release.sh` call before each `check`.
#
#   stride-shard-test-script.sh <script> <I> <N> <block> [<warmup>]
#
# Every shard replays the whole script (so the repository state, every commit and every variable are identical in all
# shards) but only evaluates the checks of its own blocks of <block> consecutive checks (block b belongs to shard
# b mod N), and (after the first <warmup> checks, whose calls make the products the early checks read) skips each `assemble-release.sh` call whose next check belongs to another shard. Each `check` is
# therefore evaluated in exactly one shard. The script prints "stride-shard: evaluated E of T checks"; the sum of E over
# the N shards must be T for every shard (the same T), which CI compares.
set -euo pipefail
script=$1; i=$2; n=$3; block=$4; warm=${5:-0}
[ -f "$script" ] || { echo "no such script: $script" >&2; exit 2; }
tmp="$(dirname "$script")/.stride-$i-of-$n.$$.$(basename "$script")"
trap 'rm -f "$tmp"' EXIT
python3 -I - "$script" "$i" "$n" "$block" "$warm" > "$tmp" <<'PY'
import re, sys
script, i, n, block, warm = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5])
lines = open(script).read().split('\n')
idx = next(k for k, t in enumerate(lines) if re.match(r'^check\(\) \{', t))
inject = f'''
__sh_i={i}; __sh_n={n}; __sh_b={block}; __sh_w={warm}; __sh_c=0; __sh_e=0
__sh_mine() {{ [ $(( ( ($1 - 1) / __sh_b ) % __sh_n + 1 )) -eq "$__sh_i" ]; }}
check() {{ __sh_c=$((__sh_c+1)); __sh_mine "$__sh_c" || return 0; __sh_e=$((__sh_e+1)); if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; fi; }}
bash() {{ case "${{1:-}}" in *assemble-release.sh) [ "$__sh_c" -ge "$__sh_w" ] && {{ __sh_mine $((__sh_c+1)) || return 0; }} ;; esac; command bash "$@"; }}
'''
lines = [t.replace("trap 'rm -rf \"$work\"' EXIT", "trap 'echo \"stride-shard: evaluated $__sh_e of $__sh_c checks (shard " + str(i) + "/" + str(n) + ")\"; rm -rf \"$work\"' EXIT") for t in lines]
idx = next(k for k, t in enumerate(lines) if re.match(r'^check\(\) \{', t))
lines[idx + 1:idx + 1] = inject.strip('\n').split('\n')
print('\n'.join(lines))
PY
bash "$tmp"
