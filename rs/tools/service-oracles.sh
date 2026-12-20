#!/usr/bin/env bash
# Export the pinned retired-Python service sources that the docling-service, sensitivity-service,
# noevia-docling and noevia-laya oracle tests read (NOEVIA_DOCLING_REFERENCE, NOEVIA_LAYA_REFERENCE),
# then print both variables in env-file form (noevia#3104). The pins are commits of the former services repository;
# since the monorepo consolidation they are ancestors of this repo's main (services/ was imported with its
# full history), so each one is read from the local git history: no network, no token (monorepo phase 3).
# crates/docling-service/tests/service_oracles_pins.rs holds the same list.
#
# Usage: tools/service-oracles.sh <cache dir>
#   Each pinned commit must be in the history of this checkout's HEAD (a full clone; a shallow one is
#   refused), and its <subdirectory> must be the pinned git tree. That tree is exported with `git archive`
#   to <cache dir>/<name>-<commit>/<subdirectory>; an existing extraction is reused only when it carries
#   the stamp of that same tree. Build hosts keep the output as /cache/oracles/env, which their login
#   profile loads for variables that are not already set:
#     tools/service-oracles.sh /cache/oracles > /cache/oracles/env.new && mv /cache/oracles/env.new /cache/oracles/env
#   A host whose checkout has no .git (pcrun/n5run syncs) is provisioned by copying an exported <cache dir>
#   from a host that has the repository.
# NOEVIA_MONOREPO overrides the repository read (default: the checkout this script is in).
set -euo pipefail

# name commit subdirectory-tree subdirectory variable
ORACLES=(
  "docling bbed9b8a5af9f66ea3133fd8ee5495013d11d6c7 2d8248aeed521bab5b607ebbe0b8f187dcd6d12a docling NOEVIA_DOCLING_REFERENCE"
  "laya 920d57d82d8f4c817760255cff602e15ccc64448 db6f860df278e7d1eb2e45dd1a98872a756794fd laya NOEVIA_LAYA_REFERENCE"
)
STAMP=.noevia-oracle-tree

[ $# -eq 1 ] || { echo "usage: $0 <cache dir>" >&2; exit 2; }
mkdir -p "$1"
cache=$(cd "$1" && pwd -P)
[ -n "$cache" ] && [ "$cache" != / ] || { echo "error: refusing cache dir '$1'" >&2; exit 2; }

repo=""
# open_repo: sets repo to the monorepo top level or exits with the reason; only called when a tree must be exported.
open_repo() {
  local here
  here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
  repo=$(git -C "${NOEVIA_MONOREPO:-$here}" rev-parse --show-toplevel 2>/dev/null) || {
    echo "error: ${NOEVIA_MONOREPO:-$here} is not in a git checkout of the monorepo (the pinned oracle trees are read from its history)" >&2
    exit 1
  }
  if [ "$(git -C "$repo" rev-parse --is-shallow-repository)" = true ]; then
    echo "error: $repo is a shallow clone; the pinned oracle commits need its full history (git fetch --unshallow)" >&2
    exit 1
  fi
}

# Serialize cache validation and replacement so only one caller exports a missing tree.
exec 9>>"$cache/.lock"
flock -x 9

for entry in "${ORACLES[@]}"; do
  read -r name commit tree dir var <<<"$entry"
  dest="${cache:?}/$name-$commit"
  if [ ! -d "$dest/$dir" ] || [ "$(cat "$dest/$STAMP" 2>/dev/null)" != "$tree" ]; then
    [ -n "$repo" ] || open_repo
    git -C "$repo" cat-file -e "$commit^{commit}" 2>/dev/null ||
      { echo "$name: pinned commit $commit is not in $repo" >&2; exit 1; }
    git -C "$repo" merge-base --is-ancestor "$commit" HEAD ||
      { echo "$name: pinned commit $commit is not in the history of $repo HEAD" >&2; exit 1; }
    got=$(git -C "$repo" rev-parse --verify --quiet "$commit:$dir" || true)
    [ "$got" = "$tree" ] || { echo "$name: $commit:$dir is tree '${got:-missing}', pinned $tree" >&2; exit 1; }
    work=$(mktemp -d "$cache/.export-$name.XXXXXX")
    trap 'rm -rf "${work:?}"' EXIT
    mkdir "$work/tree"
    git -C "$repo" archive --format=tar --prefix="$dir/" "$tree" |
      tar -xf - -C "$work/tree" --no-same-owner --no-same-permissions
    [ -d "$work/tree/$dir" ] || { echo "$name: export has no $dir/" >&2; exit 1; }
    printf '%s\n' "$tree" >"$work/tree/$STAMP"
    rm -rf "${dest:?}"
    mv -T -- "$work/tree" "$dest"
    rm -rf "${work:?}"
    trap - EXIT
  fi
  echo "$var=$dest/$dir"
done
