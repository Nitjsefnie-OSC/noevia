# shellcheck shell=bash
# Byte-pinned source snapshots for the image build contexts (monorepo layout, repo consolidation phase 2).
#
# Every image whose Dockerfile builds from rs-pins/ (the five sidecars, core/code-sandbox, deploy/egress-proxy) gets
# each snapshot it pins as <context>/rs-pins/<ref>.tar, made with
#   git -c tar.umask=0002 archive --format=tar --prefix=<name>-<ref>/ <ref>
# from a commit in this repo's own history (an imported noevia-rs commit or, for the model manager's Python test
# oracle, an imported noevia-services commit). The Dockerfile checks that tar's sha256 (the native verifier: its
# reviewed Git-export content digest) before it builds anything. These functions check the same value first, so a
# stale or unmerged pin fails here, before any build. No network, no token: nothing is fetched from GitHub.
#
# The pins a context declares (an explicit list; any other ARG is ignored):
#   Dockerfile          ARG NOEVIA_RS_REF / LEGACY_ORACLE_REF / NATIVE_SUPERVISOR_RS_REF=<40 hex>, each with its
#                       ARG <same prefix>_SHA256=<64 hex>: noevia-rs, sha256 of the tar
#                       Optional ARG NOEVIA_RS_SUBTREE=rs next to NOEVIA_RS_REF: the ref is then a commit of THIS repo
#                       (its main) and the tar is `git archive <ref>:rs` (the rs/ directory as the tar root), for a
#                       build that needs rs/ code newer than the last imported noevia-rs commit. Only `rs` is allowed.
#                       ARG NATIVE_VERIFIER_RS_REF with ARG NATIVE_VERIFIER_SOURCE_SHA256: noevia-rs, content digest
#                       (computed by the context's own verify-native-source.py); optional ARG NATIVE_VERIFIER_RS_SUBTREE=rs
#                       stages git archive <ref>:rs from a main commit of THIS repo.
#   sandbox-bridge.lock NOEVIA_RS_REF / NOEVIA_RS_SHA256: noevia-rs, sha256 of the tar
#   qualification/python-oracle.json  "ref" / "sha256": noevia-services, sha256 of the tar
#
# A context whose Dockerfile does not mention rs-pins (the bind mount) is left alone (an older commit that still downloads its pins).

# ctx_pins_subtree_ok <repo> <ref> <what>: the extra conditions of an rs/ subtree pin (stderr + return 1 on a miss).
#  - git must be new enough for `git archive --mtime` (2.42); older ones would stamp the current time, so the sha256 would differ per run
#  - the ref must be in the history of the MAIN branch (NOEVIA_PIN_MAIN, default origin/main), not just of the commit being built:
#    otherwise a PR could pin its own branch commit, which no longer exists once the PR is squash-merged
ctx_pins_subtree_ok() {
  local repo="$1" ref="$2" what="$3" main="${NOEVIA_PIN_MAIN:-origin/main}" v maj min
  v="$(git --version 2>/dev/null | sed -n 's/^git version \([0-9][0-9]*\)\.\([0-9][0-9]*\).*/\1 \2/p')"
  read -r maj min <<<"$v"
  if [ -z "${maj:-}" ] || [ "$maj" -lt 2 ] || { [ "$maj" -eq 2 ] && [ "$min" -lt 42 ]; }; then
    echo "context pins: $what: an rs/ subtree pin needs git 2.42 or newer (git archive --mtime), found '$(git --version 2>&1 | head -1)'" >&2; return 1
  fi
  git -C "$repo" rev-parse --verify --quiet "$main^{commit}" >/dev/null \
    || { echo "context pins: $what: no $main to check the rs/ subtree pin $ref against (fetch main, or set NOEVIA_PIN_MAIN)" >&2; return 1; }
  git -C "$repo" merge-base --is-ancestor "$ref" "$main" 2>/dev/null \
    || { echo "context pins: $what: the rs/ subtree pin $ref is not in the history of $main (pin a commit that is already on main)" >&2; return 1; }
}

ctx_pins_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# ctx_pins_uses_rs_pins <dockerfile>: true iff the Dockerfile has a RUN bind-mount from source=rs-pins (not a comment).
ctx_pins_uses_rs_pins() {
  [ -f "$1" ] && grep -Eq '^[[:space:]]*RUN[[:space:]].*--mount=[^[:space:]]*source=rs-pins(,|[[:space:]]|$)' "$1"
}

# ctx_pins_list <context-dir>: one "<ref> <kind> <want> <repo-name> <declared-by> <subtree>" line per pin (kind: tar|digest;
# subtree: "-" or "rs").
ctx_pins_list() {
  local ctx="$1" df="$1/Dockerfile" var ref want sub
  if [ -f "$df" ]; then
    for var in NOEVIA_RS LEGACY_ORACLE NATIVE_SUPERVISOR_RS; do
      ref="$(sed -n "s/^ARG ${var}_REF=//p" "$df" | head -1)"
      [ -n "$ref" ] || continue
      want="$(sed -n "s/^ARG ${var}_SHA256=//p" "$df" | head -1)"
      sub=-
      if [ "$var" = NOEVIA_RS ]; then
        sub="$(sed -n 's/^ARG NOEVIA_RS_SUBTREE=//p' "$df" | head -1)"; sub="${sub:--}"
      fi
      printf '%s tar %s noevia-rs Dockerfile:%s_REF %s\n' "$ref" "${want:-none}" "$var" "$sub"
    done
    ref="$(sed -n 's/^ARG NATIVE_VERIFIER_RS_REF=//p' "$df" | head -1)"
    if [ -n "$ref" ]; then
      want="$(sed -n 's/^ARG NATIVE_VERIFIER_SOURCE_SHA256=//p' "$df" | head -1)"
      sub="$(sed -n 's/^ARG NATIVE_VERIFIER_RS_SUBTREE=//p' "$df" | head -1)"; sub="${sub:--}"
      printf '%s digest %s noevia-rs Dockerfile:NATIVE_VERIFIER_RS_REF %s\n' "$ref" "${want:-none}" "$sub"
    fi
  fi
  if [ -f "$ctx/sandbox-bridge.lock" ]; then
    ref="$(sed -n 's/^NOEVIA_RS_REF=//p' "$ctx/sandbox-bridge.lock" | tail -1)"
    want="$(sed -n 's/^NOEVIA_RS_SHA256=//p' "$ctx/sandbox-bridge.lock" | tail -1)"
    printf '%s tar %s noevia-rs sandbox-bridge.lock -\n' "${ref:-none}" "${want:-none}"
  fi
  if [ -f "$ctx/qualification/python-oracle.json" ]; then
    python3 -I -c 'import json, sys
m = json.load(open(sys.argv[1]))
ref, want = m.get("ref"), m.get("sha256")
if not isinstance(ref, str) or not isinstance(want, str) or " " in ref + want or not ref or not want:
    sys.exit("qualification/python-oracle.json has no ref and sha256")
print(ref, "tar", want, "noevia-services", "qualification/python-oracle.json", "-")' "$ctx/qualification/python-oracle.json" || return 1
  fi
}

# ctx_pins_stage <repo> <commit> <cache-dir> <context-dir>: stage every pin of one context; prints
# "staged <context>/rs-pins/<ref>.tar (<declared-by>)" per pin, or the reason on stderr and returns 1.
ctx_pins_stage() {
  local repo="$1" commit="$2" cache="$3" ctx="$4" list ref kind want name what sub root tar got
  [ -f "$ctx/Dockerfile" ] || { echo "context pins: $ctx has no Dockerfile" >&2; return 1; }
  ctx_pins_uses_rs_pins "$ctx/Dockerfile" || return 0
  list="$(ctx_pins_list "$ctx")" || { echo "context pins: could not read the pins of $ctx" >&2; return 1; }
  [ -n "$list" ] || { echo "context pins: $ctx/Dockerfile builds from rs-pins/ but declares no pin" >&2; return 1; }
  mkdir -p "$cache" "$ctx/rs-pins" || return 1
  while read -r ref kind want name what sub; do
    [[ "$ref" =~ ^[0-9a-f]{40}$ ]] || { echo "context pins: $ctx $what is '$ref', not a 40-char lowercase sha" >&2; return 1; }
    [[ "$want" =~ ^[0-9a-f]{64}$ ]] || { echo "context pins: $ctx $what $ref has no 64-hex sha256 beside it" >&2; return 1; }
    [ "$(git -C "$repo" cat-file -t "$ref" 2>/dev/null)" = commit ] \
      || { echo "context pins: $ctx $what pins $ref, which is not a commit in this repo (fetch with full history)" >&2; return 1; }
    git -C "$repo" merge-base --is-ancestor "$ref" "$commit" 2>/dev/null \
      || { echo "context pins: $ctx $what pins $ref, which is not in the history of $commit" >&2; return 1; }
    case "$sub" in
      -|rs) ;;
      *) echo "context pins: $ctx $what has subtree '$sub'; only rs is allowed" >&2; return 1 ;;
    esac
    if [ "$sub" != - ] && { [ "$name" != noevia-rs ] || { [ "$kind" != tar ] && [ "$kind" != digest ]; }; }; then
      echo "context pins: $ctx $what: a subtree pin is only for a noevia-rs archive" >&2; return 1
    fi
    if [ "$sub" != - ]; then ctx_pins_subtree_ok "$repo" "$ref" "$ctx $what" || return 1; fi
    case "$name" in
      noevia-rs) root=Cargo.toml; [ "$sub" = - ] || root="$sub/Cargo.toml" ;;
      noevia-services) root=model-manager ;;
      *) echo "context pins: unknown snapshot repo $name" >&2; return 1 ;;
    esac
    git -C "$repo" cat-file -e "$ref:$root" 2>/dev/null \
      || { echo "context pins: $ctx $what pins $ref, which is not a $name commit (no $root at its root)" >&2; return 1; }
    # A tree-ish (<ref>:rs) has no commit time, so git stamps the entries with the current time and the tar would differ on
    # every run: a subtree archive is pinned to the commit's own committer time (needs a git whose archive has --mtime).
    tar="$cache/$name-$ref.tar"; treeish="$ref"; mtime=()
    [ "$sub" = - ] || tar="$cache/$name-$sub-$ref.tar"
    if [ "$sub" != - ]; then
      treeish="$ref:$sub"; mtime=(--mtime="$(git -C "$repo" show -s --format=%cI "$ref")")
      [ -n "${mtime[0]#--mtime=}" ] || { echo "context pins: no commit time for $ref" >&2; return 1; }
    fi
    if [ ! -f "$tar" ]; then
      git -C "$repo" -c tar.umask=0002 archive --format=tar "${mtime[@]+"${mtime[@]}"}" --prefix="$name-$ref/" "$treeish" > "$tar.partial" \
        && mv -f "$tar.partial" "$tar" \
        || { rm -f "$tar.partial"; echo "context pins: git archive of $ref failed" >&2; return 1; }
    fi
    if [ "$kind" = digest ]; then
      got="$(python3 -I "$ctx/verify-native-source.py" digest "$tar" "$name-$ref" 2>/dev/null)" || got="unreadable"
    else
      got="$(ctx_pins_sha256 "$tar")"
    fi
    [ "$got" = "$want" ] \
      || { echo "context pins: $ctx $what: the git archive of $ref has $kind $got, the build expects $want" >&2; return 1; }
    # One copy on disk (and in a release tarball): every context holds a hard link to the cached tar where it can.
    rm -f "$ctx/rs-pins/$ref.tar"
    ln "$tar" "$ctx/rs-pins/$ref.tar" 2>/dev/null || cp "$tar" "$ctx/rs-pins/$ref.tar" || return 1
    echo "staged $ctx/rs-pins/$ref.tar ($what)"
  done <<<"$list"
}
