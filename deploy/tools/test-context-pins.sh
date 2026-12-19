#!/usr/bin/env bash
# lib/context-pins.sh: the imported noevia-rs root pin still stages as before, and the rs/ subtree pin
# (ARG NOEVIA_RS_SUBTREE=rs, tar = git archive <ref>:rs) stages reproducibly and refuses every mismatch.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"
. "$here/lib/context-pins.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/context-pins-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT
g() { git -C "$work/repo" -c user.name=t -c user.email=t@example.invalid "$@"; }
passes=0; fails=0
ok() { passes=$((passes+1)); echo "ok - $1"; }
bad() { fails=$((fails+1)); echo "FAIL - $1: $2"; }

git init -q "$work/repo"
# c1: an imported noevia-rs commit (Cargo.toml at the root). c2: a monorepo commit carrying rs/. c3: a side branch.
echo root > "$work/repo/Cargo.toml"; g add -A; g commit -q -m c1; c1="$(g rev-parse HEAD)"
mkdir -p "$work/repo/rs/bins/x"; echo '[workspace]' > "$work/repo/rs/Cargo.toml"; echo code > "$work/repo/rs/bins/x/main.rs"
echo outside > "$work/repo/other.txt"; rm "$work/repo/Cargo.toml"; g add -A; g commit -q -m c2; c2="$(g rev-parse HEAD)"
g branch -f main "$c2"; export NOEVIA_PIN_MAIN=main
g checkout -q -b side "$c1"; mkdir -p "$work/repo/rs"; echo '[workspace]' > "$work/repo/rs/Cargo.toml"; g add -A; g commit -q -m side
side="$(g rev-parse HEAD)"; g checkout -q -; head="$c2"

tar_sha() { # <ref> <treeish>: a subtree archive is pinned to the commit time (a tree has none)
  local m=(); case "$2" in *:*) m=(--mtime="$(git -C "$work/repo" show -s --format=%cI "$1")");; esac
  git -C "$work/repo" -c tar.umask=0002 archive --format=tar "${m[@]+"${m[@]}"}" --prefix="noevia-rs-$1/" "$2" | sha256sum | cut -d' ' -f1; }
ctx() { # <name> <ref> <sha> [<subtree-line>]
  rm -rf "$work/$1"; mkdir -p "$work/$1"
  { echo 'FROM scratch'; echo "ARG NOEVIA_RS_REF=$2"; echo "ARG NOEVIA_RS_SHA256=$3"; [ -z "${4:-}" ] || echo "$4"
    echo 'RUN --mount=type=bind,source=rs-pins,target=/pins true'; } > "$work/$1/Dockerfile"
}
stage() { ctx_pins_stage "$work/repo" "$head" "$work/cache-$1" "$work/$1" 2>"$work/err-$1" >"$work/out-$1"; }

# 1. the old root-Cargo.toml pin
ctx old "$c1" "$(tar_sha "$c1" "$c1")"
stage old && [ -f "$work/old/rs-pins/$c1.tar" ] && ok "root pin stages as before" || bad "root pin stages as before" "$(cat "$work/err-old")"

# 2. the subtree pin, staged into two contexts with two caches: same bytes, same sha256, equal to the declared one
want="$(tar_sha "$c2" "$c2:rs")"
ctx sub1 "$c2" "$want" "ARG NOEVIA_RS_SUBTREE=rs"; ctx sub2 "$c2" "$want" "ARG NOEVIA_RS_SUBTREE=rs"
stage sub1 && sleep 2 && stage sub2 || bad "subtree pin stages" "$(cat "$work/err-sub1" "$work/err-sub2")"
a="$(sha256sum "$work/sub1/rs-pins/$c2.tar" | cut -d' ' -f1)"; b="$(sha256sum "$work/sub2/rs-pins/$c2.tar" | cut -d' ' -f1)"
{ [ "$a" = "$b" ] && [ "$a" = "$want" ]; } && ok "subtree pin stages twice to the same sha256 (the declared one)" || bad "subtree reproducibility" "$a $b $want"
tar -tf "$work/sub1/rs-pins/$c2.tar" | grep -qx "noevia-rs-$c2/Cargo.toml" && ! tar -tf "$work/sub1/rs-pins/$c2.tar" | grep -q other.txt \
  && ok "the subtree tar holds rs/ as its root and nothing outside it" || bad "subtree tar layout" "$(tar -tf "$work/sub1/rs-pins/$c2.tar" | head -5)"

# 3. refusals
ctx e1 "$c2" "$(printf '0%.0s' $(seq 64))" "ARG NOEVIA_RS_SUBTREE=rs"
! stage e1 && grep -q "the build expects" "$work/err-e1" && ok "a wrong sha256 is refused" || bad "wrong sha256 refused" "$(cat "$work/err-e1")"
ctx e2 "$c1" "$(tar_sha "$c1" "$c1:rs" 2>/dev/null || echo x)" "ARG NOEVIA_RS_SUBTREE=rs"
! stage e2 && grep -q "not a noevia-rs commit" "$work/err-e2" && ok "a subtree pin on a commit without rs/Cargo.toml is refused" || bad "no rs/Cargo.toml refused" "$(cat "$work/err-e2")"
ctx e3 "$c2" "$want" "ARG NOEVIA_RS_SUBTREE=bins"
! stage e3 && grep -q "only rs is allowed" "$work/err-e3" && ok "another subtree name is refused" || bad "other subtree refused" "$(cat "$work/err-e3")"
ctx e4 "$side" "$(tar_sha "$side" "$side:rs")" "ARG NOEVIA_RS_SUBTREE=rs"
! stage e4 && grep -q "not in the history" "$work/err-e4" && ok "a subtree pin outside the build commit's history is refused" || bad "outside history refused" "$(cat "$work/err-e4")"
ctx e5 "$c2" "$want"
! stage e5 && grep -q "not a noevia-rs commit" "$work/err-e5" && ok "without the SUBTREE line the monorepo commit is still refused as a root pin" || bad "root pin on monorepo commit refused" "$(cat "$work/err-e5")"

# 4. the subtree pin must be on main, not just in the history of the commit being built (a PR must not pin its own branch)
g checkout -q -b feature "$c2"; echo more > "$work/repo/rs/bins/x/more.rs"; g add -A; g commit -q -m feature; feat="$(g rev-parse HEAD)"; g checkout -q -
ctx e6 "$feat" "$(tar_sha "$feat" "$feat:rs")" "ARG NOEVIA_RS_SUBTREE=rs"
head_save="$head"; head="$feat"
! stage e6 && grep -q "not in the history of main" "$work/err-e6" && ok "a subtree pin in the build commit's history but not on main is refused" || bad "pin off main refused" "$(cat "$work/err-e6")"
head="$head_save"
NOEVIA_PIN_MAIN=no-such-ref
ctx e7 "$c2" "$want" "ARG NOEVIA_RS_SUBTREE=rs"
! stage e7 && grep -q "no no-such-ref to check" "$work/err-e7" && ok "a missing main ref refuses the subtree pin (fail closed)" || bad "missing main refused" "$(cat "$work/err-e7")"
export NOEVIA_PIN_MAIN=main
# 5. an old git is refused with a clear error (a PATH shim answers --version only)
mkdir -p "$work/oldgit"; real_git="$(command -v git)"
printf '#!/bin/sh\nif [ "$1" = --version ]; then echo "git version 2.40.1"; exit 0; fi\nexec %s "$@"\n' "$real_git" > "$work/oldgit/git"; chmod +x "$work/oldgit/git"
ctx e8 "$c2" "$want" "ARG NOEVIA_RS_SUBTREE=rs"
! PATH="$work/oldgit:$PATH" stage e8 && grep -q "needs git 2.42 or newer" "$work/err-e8" && ok "git older than 2.42 refuses the subtree pin" || bad "old git refused" "$(cat "$work/err-e8")"
# the same context with the real git still stages
stage e8 && ok "...and stages with the real git" || bad "e8 with real git" "$(cat "$work/err-e8")"

# 6. native verifier digest pin with NATIVE_VERIFIER_RS_SUBTREE=rs
vctx() { # <name> <ref> <digest> [<subtree-line>]
  rm -rf "$work/$1"; mkdir -p "$work/$1"
  cp "$here/../../core/code-sandbox/verify-native-source.py" "$work/$1/verify-native-source.py"
  { echo 'FROM scratch'; echo "ARG NATIVE_VERIFIER_RS_REF=$2"; echo "ARG NATIVE_VERIFIER_SOURCE_SHA256=$3"; [ -z "${4:-}" ] || echo "$4"
    echo 'RUN --mount=type=bind,source=rs-pins,target=/pins true'; } > "$work/$1/Dockerfile"
}
vtar="$work/v-$c2.tar"
git -C "$work/repo" -c tar.umask=0002 archive --format=tar --mtime="$(git -C "$work/repo" show -s --format=%cI "$c2")" --prefix="noevia-rs-$c2/" "$c2:rs" > "$vtar"
vdigest="$(python3 -I "$here/../../core/code-sandbox/verify-native-source.py" digest "$vtar" "noevia-rs-$c2")"
vctx v1 "$c2" "$vdigest" "ARG NATIVE_VERIFIER_RS_SUBTREE=rs"
stage v1 && [ -f "$work/v1/rs-pins/$c2.tar" ] && ok "native verifier subtree digest pin stages" || bad "native verifier subtree digest pin" "$(cat "$work/err-v1")"
vctx v2 "$c2" "$(printf '0%.0s' $(seq 64))" "ARG NATIVE_VERIFIER_RS_SUBTREE=rs"
! stage v2 && grep -q "the build expects" "$work/err-v2" && ok "native verifier wrong digest is refused" || bad "native verifier wrong digest refused" "$(cat "$work/err-v2")"
vctx v3 "$c2" "$vdigest" "ARG NATIVE_VERIFIER_RS_SUBTREE=bins"
! stage v3 && grep -q "only rs is allowed" "$work/err-v3" && ok "native verifier non-rs subtree is refused" || bad "native verifier non-rs subtree refused" "$(cat "$work/err-v3")"
vctx v4 "$feat" "$vdigest" "ARG NATIVE_VERIFIER_RS_SUBTREE=rs"
head_save="$head"; head="$feat"
! stage v4 && grep -q "not in the history of main" "$work/err-v4" && ok "native verifier subtree pin off main is refused" || bad "native verifier off-main refused" "$(cat "$work/err-v4")"
head="$head_save"

# 7. extra regression checks: branch ref, traversal subtree, and rs/ tar excludes repo-root files
! tar -tf "$work/v1/rs-pins/$c2.tar" | grep -q 'other.txt' && ok "native verifier subtree tar excludes repo-root other.txt" || bad "other.txt excluded from subtree tar" "$(tar -tf "$work/v1/rs-pins/$c2.tar")"
vctx v5 main "$vdigest" "ARG NATIVE_VERIFIER_RS_SUBTREE=rs"
! stage v5 && grep -q "not a 40-char lowercase sha" "$work/err-v5" && ok "branch ref is refused as native verifier pin" || bad "branch ref refused" "$(cat "$work/err-v5")"
vctx v6 "$c2" "$vdigest" "ARG NATIVE_VERIFIER_RS_SUBTREE=.."
! stage v6 && grep -q "only rs is allowed" "$work/err-v6" && grep -q "has subtree" "$work/err-v6" && ok "traversal subtree is refused with generic subtree message" || bad "traversal subtree refused" "$(cat "$work/err-v6")"

echo "$passes passed, $fails failed"; [ "$fails" = 0 ]
