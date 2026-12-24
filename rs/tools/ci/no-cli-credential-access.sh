#!/usr/bin/env bash
# Subscription sign-in (plan 2026-12-04 §E1): no Noevia code may touch the official CLIs' own
# credential stores. Fails on any mention, in any file under crates/, bins/ or tools/, of a CLI credential
# file or store, outside one allowlisted file: bins/cli-runner/src/home.rs, which may only create,
# chown and remove directories (it is also checked for any file read). This script and its fixtures, which
# have to name them, are left out. Three lines are let through, each only
# as written below: the Codex home sweep's listing of entry names (`// guard:names-only`), its open of a directory
# handle (`// guard:directory-only`, with flags that open nothing but a directory), and its open of a handle nothing can
# be read or listed through (`// guard:handle-only`, the same with O_PATH).
#
# Usage: tools/ci/no-cli-credential-access.sh [root]   (default: this repository)
# Exit: 0 clean, 1 a violation (each printed as path:line), 2 usage.
set -euo pipefail
root=${1:-$(cd "$(dirname "$0")/../.." && pwd)}
[ -d "$root" ] || { echo "no-cli-credential-access: $root is not a directory" >&2; exit 2; }
cd "$root"
ALLOW="bins/cli-runner/src/home.rs"
SELF="tools/ci/no-cli-credential-access.sh"
FIXTURES="tools/ci/fixtures/no-cli-credential-access/"
# The CLIs' credential files and stores (case-insensitive). `.credentials` only as a file name, so
# a method such as `self.credentials()` is not a hit.
PATTERN='\.credentials(\.json|["'"'"'/\\])|auth\.json|oauth_creds|acp_token|google_accounts|\.claude\.json|keychain|find-generic-password|claudeAiOauth'
# What the allowlisted file must never do: open, read, copy, map or list a file, or run a program.
READS='File::open|fs::read|read_to_string|read_to_end|OpenOptions|read_dir|read_from|openat|fs::open|io::read|fs::copy|io::copy|Command::new|mmap|BufReader'
LISTS='let entries = rustix::fs::Dir::read_from\(dir\)\?; // guard:names-only$'
OPENS='Ok\(rustix::fs::openat\(parent, name, DIRECTORY_ONLY, Mode::empty\(\)\)\?\) // guard:directory-only$'
HOLDS='Ok\(rustix::fs::openat\(parent, name, HANDLE_ONLY, Mode::empty\(\)\)\?\) // guard:handle-only$'
HANDLE='const HANDLE_ONLY: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);'
FLAGS='const DIRECTORY_ONLY: OFlags = OFlags::DIRECTORY.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);'
dirs=()
for d in crates bins tools; do [ -d "$d" ] && dirs+=("$d"); done
fail=0
if [ ${#dirs[@]} -gt 0 ]; then
  hits=$(grep -rnIiE --exclude-dir=target "$PATTERN" "${dirs[@]}" | grep -vE "^($ALLOW:|$SELF:|$FIXTURES)" || true)
  if [ -n "$hits" ]; then
    echo "no-cli-credential-access: a CLI credential file or store is named outside $ALLOW:" >&2
    echo "$hits" >&2
    fail=1
  fi
fi
if [ -f "$ALLOW" ]; then
  reads=$(grep -nE "$READS" "$ALLOW" | grep -vE "$LISTS" | { if grep -qxF "$FLAGS" "$ALLOW"; then grep -vE "$OPENS"; else cat; fi; } \
    | { if grep -qxF "$HANDLE" "$ALLOW"; then grep -vE "$HOLDS"; else cat; fi; } || true)
  if [ -n "$reads" ]; then
    echo "no-cli-credential-access: $ALLOW may only create, chown and remove directories, but reads:" >&2
    echo "$reads" | sed "s|^|$ALLOW:|" >&2
    fail=1
  fi
fi
if [ $fail -eq 0 ]; then echo "no-cli-credential-access: ok ($root)"; fi
exit $fail
