#!/usr/bin/env bash
# Tests tools/service-oracles.sh against this checkout's own history (no network: curl is a failing PATH shim).
# Needs a full clone of the monorepo (the pinned commits are former services-repository commits in its history).
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
script="$here/service-oracles.sh"
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT
fail=0
check() { if eval "$2"; then echo "ok: $1"; else echo "FAIL: $1"; fail=1; fi; }

mkdir -p "$work/bin"
for t in curl wget; do printf '#!/bin/sh\necho "network used: %s $*" >>"%s/net"\nexit 1\n' "$t" "$work" >"$work/bin/$t"; chmod +x "$work/bin/$t"; done
run() { env -u NOEVIA_READ_TOKEN PATH="$work/bin:$PATH" NOEVIA_READ_TOKEN_FILE=/nonexistent bash "$@" >"$work/out" 2>"$work/err"; }

run "$script" "$work/c"; rc=$?
check "exports both oracles from local history with no token or network" '[ $rc -eq 0 ] && [ ! -e "$work/net" ]'
check "prints both variables" 'grep -qx "NOEVIA_DOCLING_REFERENCE=$work/c/docling-bbed9b8a5af9f66ea3133fd8ee5495013d11d6c7/docling" "$work/out" && grep -qx "NOEVIA_LAYA_REFERENCE=$work/c/laya-920d57d82d8f4c817760255cff602e15ccc64448/laya" "$work/out"'
repo=$(git -C "$here" rev-parse --show-toplevel)
check "the export is exactly the pinned tree's files" \
  '[ "$(cd "$work/c/docling-bbed9b8a5af9f66ea3133fd8ee5495013d11d6c7" && find docling -type f | LC_ALL=C sort)" = "$(git -C "$repo" ls-tree -r --name-only --full-tree bbed9b8a5af9f66ea3133fd8ee5495013d11d6c7 docling | LC_ALL=C sort)" ]'
check "an exported file matches its blob" \
  'f=$(git -C "$repo" ls-tree -r --name-only bbed9b8a5af9f66ea3133fd8ee5495013d11d6c7 docling | head -1); cmp -s "$work/c/docling-bbed9b8a5af9f66ea3133fd8ee5495013d11d6c7/$f" <(git -C "$repo" show "bbed9b8a5af9f66ea3133fd8ee5495013d11d6c7:$f")'

echo sentinel >"$work/c/laya-920d57d82d8f4c817760255cff602e15ccc64448/laya/.sentinel"
run "$script" "$work/c"; rc=$?
check "a stamped extraction is reused" '[ $rc -eq 0 ] && [ -e "$work/c/laya-920d57d82d8f4c817760255cff602e15ccc64448/laya/.sentinel" ]'

echo 0000000000000000000000000000000000000000 >"$work/c/laya-920d57d82d8f4c817760255cff602e15ccc64448/.noevia-oracle-tree"
run "$script" "$work/c"; rc=$?
check "an extraction with another stamp is exported again" '[ $rc -eq 0 ] && [ ! -e "$work/c/laya-920d57d82d8f4c817760255cff602e15ccc64448/laya/.sentinel" ]'

sed 's/2d8248aeed521bab5b607ebbe0b8f187dcd6d12a/1111111111111111111111111111111111111111/' "$script" >"$work/moved-tree.sh"
NOEVIA_MONOREPO="$repo" run "$work/moved-tree.sh" "$work/c2"; rc=$?
check "a tree that does not match its pin is refused" '[ $rc -ne 0 ] && grep -q "pinned 1111111111111111111111111111111111111111" "$work/err" && [ ! -d "$work/c2/docling-bbed9b8a5af9f66ea3133fd8ee5495013d11d6c7" ]'

sed 's/bbed9b8a5af9f66ea3133fd8ee5495013d11d6c7/2222222222222222222222222222222222222222/' "$script" >"$work/moved-commit.sh"
NOEVIA_MONOREPO="$repo" run "$work/moved-commit.sh" "$work/c3"; rc=$?
check "a commit missing from the history is refused" '[ $rc -ne 0 ] && grep -q "2222222222222222222222222222222222222222 is not in" "$work/err"'

mkdir "$work/norepo"
NOEVIA_MONOREPO="$work/norepo" run "$script" "$work/c4"; rc=$?
check "outside a git checkout it refuses with the reason" '[ $rc -ne 0 ] && grep -q "not in a git checkout" "$work/err"'

# Concurrent cold-cache calls should share one extraction per oracle.
real_git=$(command -v git)
cat >"$work/bin/git" <<'SH'
#!/usr/bin/env bash
if [[ ${3:-} == archive ]]; then
  printf '%s\n' "$*" >>"$ORACLE_ARCHIVES"
  sleep 0.1
fi
exec "$REAL_GIT" "$@"
SH
chmod +x "$work/bin/git"

pids=()
for i in {1..8}; do
  REAL_GIT="$real_git" ORACLE_ARCHIVES="$work/archives" PATH="$work/bin:$PATH" \
    bash "$script" "$work/shared" >"$work/shared-$i.out" 2>"$work/shared-$i.err" &
  pids+=("$!")
done
all_succeeded=1
for pid in "${pids[@]}"; do
  wait "$pid" || all_succeeded=0
done
check "all concurrent callers succeed" '[ "$all_succeeded" -eq 1 ]'
check "every caller sees the same two oracle paths" '
  (for i in {1..8}; do
    cmp -s "$work/shared-1.out" "$work/shared-$i.out" || exit 1
  done
  [ "$(wc -l <"$work/shared-1.out")" -eq 2 ])
'
check "concurrent cold-cache callers extract each oracle once" \
  '[ -f "$work/archives" ] && [ "$(wc -l <"$work/archives")" -eq 2 ]'
check "no staged export remains or lands inside an oracle directory" \
  '[ -z "$(find "$work/shared" -maxdepth 2 \( -name ".export-*" -o -name tree \) -print)" ]'

check "no network was used in any run" '[ ! -e "$work/net" ]'
exit $fail
