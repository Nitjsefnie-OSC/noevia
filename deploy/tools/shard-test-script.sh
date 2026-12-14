#!/usr/bin/env bash
# Run shard I of N of a long, sequential shell test script, on one CI runner.
#
#   shard-test-script.sh <script> <I> <N> <boundary-regex>      run it
#   shard-test-script.sh --emit <script> <I> <N> <boundary-regex>   print the shard's script instead
#   shard-test-script.sh --list <script> <N> <boundary-regex>   print "<first line> <last line> <shard>" per scenario
#
# The slow deploy test scripts are one long file of independent scenarios: each starts from a fresh fixture
# (`setup <name>`, `env_ <name>`) and nothing after it reads what an earlier scenario left. <boundary-regex> names the
# line that opens such a scenario (matched at column 0, and only where everything above it is a complete script, so a
# loop or function is never cut). The preamble (before the first boundary) and the final report always run; the
# scenarios are dealt to the N shards by size. Of a scenario that is not this shard's, only the top-level function
# definitions and plain variable assignments are kept, because helpers defined mid-file are used by later scenarios.
# Every `check` of the script runs in exactly one shard (deploy/tools/test-shard-test-script.sh proves the tiling).
set -euo pipefail
mode=run
case "${1:-}" in --list) mode=list; shift ;; --emit) mode=emit; shift ;; esac
script=$1
if [ "$mode" = list ]; then n=$2; re=$3; i=0; else i=$2; n=$3; re=$4; fi
[ -f "$script" ] || { echo "no such script: $script" >&2; exit 2; }

gen() {
  python3 -I - "$script" "$i" "$n" "$re" "$mode" <<'PY'
import re, subprocess, sys
script, i, n, regex, mode = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4], sys.argv[5]
lines = open(script).read().split('\n')
if lines and lines[-1] == '':
    lines.pop()
total = len(lines)

def complete(text):
    return subprocess.run(['bash', '-n'], input=text, text=True, capture_output=True).returncode == 0

rx = re.compile(regex)
cands = [l for l in range(1, total + 1) if rx.search(lines[l - 1]) and complete('\n'.join(lines[:l - 1]) + '\n')]
if not cands:
    sys.exit('no scenario boundary matches')
tail = total + 1
for l in range(total, cands[-1], -1):
    if re.match(r'^echo "[^"]*(passed|failed)', lines[l - 1]):
        tail = l
        break
segs = []
for a, s in enumerate(cands):
    e = (cands[a + 1] - 1) if a + 1 < len(cands) else tail - 1
    segs.append([s, e, 0])
# greedy by size, heaviest first, deterministic
order = sorted(range(len(segs)), key=lambda a: (-(segs[a][1] - segs[a][0] + 1), segs[a][0]))
load = [0] * (n + 1)
for a in order:
    s = min(range(1, n + 1), key=lambda c: (load[c], c))
    load[s] += segs[a][1] - segs[a][0] + 1
    segs[a][2] = s
if mode == 'list':
    for s, e, o in segs:
        print(s, e, o)
    sys.exit(0)

fn = re.compile(r'^[A-Za-z_][A-Za-z0-9_]*\(\) *\{')
assign = re.compile(r'''^([A-Za-z_][A-Za-z0-9_]*)=("[^"]*"|'[^']*'|[^\s;'"]*)\s*$''')
ref = re.compile(r'\$\{?([A-Za-z_][A-Za-z0-9_]*)|\$[0-9@*#?]')
# Names a skipped scenario's plain assignment may read: the preamble's own, and those already kept.
defined = set()
for t in lines[:segs[0][0] - 1]:
    m = re.match(r'^(?:export +|readonly +|declare +[-a-z]+ +)?([A-Za-z_][A-Za-z0-9_]*)=', t)
    if m:
        defined.add(m.group(1))
out = lines[:segs[0][0] - 1]
for s, e, o in segs:
    if o == i:
        out += lines[s - 1:e]
        for t in lines[s - 1:e]:
            m = re.match(r'^([A-Za-z_][A-Za-z0-9_]*)=', t)
            if m:
                defined.add(m.group(1))
        continue
    l = s
    while l <= e:
        t = lines[l - 1]
        if fn.match(t):
            acc = [t]
            while not complete('\n'.join(acc) + '\n') and l < e:
                l += 1
                acc.append(lines[l - 1])
            if complete('\n'.join(acc) + '\n'):
                out += acc
        else:
            m = assign.match(t)
            if m and '$(' not in t and '`' not in t:
                names = [x for x in re.findall(r'\$\{?([A-Za-z_][A-Za-z0-9_]*)', t)]
                if all(x in defined for x in names) and '$' not in re.sub(r'\$\{?[A-Za-z_][A-Za-z0-9_]*', '', t):
                    out.append(t)
                    defined.add(m.group(1))
        l += 1
out += lines[tail - 1:]
print('\n'.join(out))
PY
}

if [ "$mode" = list ]; then gen; exit 0; fi
if [ "$mode" = emit ]; then gen; exit 0; fi
tmp="$(dirname "$script")/.shard-$i-of-$n.$$.$(basename "$script")"
trap 'rm -f "$tmp"' EXIT
gen > "$tmp"
bash "$tmp"
