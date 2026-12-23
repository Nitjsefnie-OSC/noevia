#!/bin/sh
# Install the host-hygiene git hooks (pre-commit and pre-push).
#
# - The scanner is copied next to the hooks (<hooks dir>/host-hygiene/scan.py), so a checkout
#   of an older branch cannot make the hook silently pass. A missing scanner FAILS the hook.
# - Our block is placed at the TOP of an existing hook, so a later `exit 0` cannot skip it.
# - The pre-push block saves the ref lines it reads from stdin and replays them for the rest
#   of the hook.
# - Idempotent: running it twice leaves one block. Re-run it to pick up a newer scanner.
# Do not bypass with --no-verify: the pre-push hook and CI scan the same lines again.
# Set HOST_HYGIENE_REQUIRE=1 in your shell to make a missing private denylist an error.
set -eu

root=$(git rev-parse --show-toplevel)
hooks=$(git -C "$root" rev-parse --git-path hooks)
case "$hooks" in /*) ;; *) hooks="$root/$hooks" ;; esac
src="$root/tools/host-hygiene/scan.py"
[ -f "$src" ] || { echo "host-hygiene: $src not found" >&2; exit 1; }
mkdir -p "$hooks/host-hygiene"
cp "$src" "$hooks/host-hygiene/scan.py"

BEGIN='# >>> host-hygiene >>>'
END='# <<< host-hygiene <<<'

install_one() {
  name=$1
  body=$2
  file="$hooks/$name"
  tmp=$(mktemp)
  if [ -f "$file" ]; then
    first=$(head -n 1 "$file")
    case "$first" in
      '#!'*)
        # allow only POSIX-style shells; anything else (fish, python, ...) is wired in by hand
        words=$(printf '%s' "$first" | sed 's/^#![[:space:]]*//')
        set -- $words
        interp=${1##*/}
        shift
        if [ "$interp" = env ]; then
          interp=${1##*/}
          shift || true
        fi
        case "$interp" in
          sh|bash|dash|zsh|ksh) ;;
          *) echo "host-hygiene: existing $name hook is not a POSIX shell script; wire $hooks/host-hygiene/scan.py into it by hand" >&2; rm -f "$tmp"; exit 1 ;;
        esac
        for flag in "$@"; do
          case "$flag" in
            -e|-u|-eu|-ue) ;;
            *) echo "host-hygiene: existing $name hook uses shell options ($flag) that could skip the guard; wire $hooks/host-hygiene/scan.py into it by hand" >&2; rm -f "$tmp"; exit 1 ;;
          esac
        done
        shebang=$first
        ;;
      *) shebang='#!/bin/sh' ;;
    esac
    # existing content without our old block and without its shebang line
    awk -v b="$BEGIN" -v e="$END" -v first="$first" '
      NR==1 && $0==first && first ~ /^#!/ {next}
      $0==b {skip=1}
      !skip {print}
      $0==e {skip=0}
    ' "$file" >"$tmp.rest"
  else
    shebang='#!/bin/sh'
    : >"$tmp.rest"
  fi
  {
    printf '%s\n' "$shebang"
    printf '%s\n' "$BEGIN"
    printf '%s\n' "$body"
    printf '%s\n' "$END"
    cat "$tmp.rest"
  } >"$tmp"
  mv "$tmp" "$file"
  rm -f "$tmp.rest"
  chmod +x "$file"
}

install_one pre-commit '_hh="$(dirname "$0")/host-hygiene/scan.py"
[ -f "$_hh" ] || { echo "host-hygiene: scanner missing; run: sh tools/host-hygiene/install-hook.sh" >&2; exit 1; }
python3 "$_hh" --staged || exit 1'

install_one pre-push '_hh="$(dirname "$0")/host-hygiene/scan.py"
[ -f "$_hh" ] || { echo "host-hygiene: scanner missing; run: sh tools/host-hygiene/install-hook.sh" >&2; exit 1; }
_hh_in=$(mktemp) || exit 1
cat > "$_hh_in"
python3 "$_hh" --push "$1" --push-url "$2" < "$_hh_in" || { rm -f "$_hh_in"; exit 1; }
exec < "$_hh_in"
rm -f "$_hh_in"'

echo "host-hygiene: hooks installed in $hooks"
