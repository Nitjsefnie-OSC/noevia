#!/usr/bin/env bash
# Subscription sign-in (plan 2026-12-04 §E1): no Noevia code may touch the official CLIs' own
# credential stores. Fails on any mention, in any file under crates/ or bins/, of a CLI credential
# file or store, outside one allowlisted file: bins/cli-runner/src/home.rs, which may only create,
# chown and remove directories (it is also checked for any file read). One listing is let through: a line marked
# `// guard:names-only`, the Codex home sweep, which looks at entry names to remove them.
#
# Usage: tools/ci/no-cli-credential-access.sh [root]   (default: this repository)
# Exit: 0 clean, 1 a violation (each printed as path:line), 2 usage.
set -euo pipefail
root=${1:-$(cd "$(dirname "$0")/../.." && pwd)}
[ -d "$root" ] || { echo "no-cli-credential-access: $root is not a directory" >&2; exit 2; }
cd "$root"
ALLOW="bins/cli-runner/src/home.rs"
# The CLIs' credential files and stores (case-insensitive). `.credentials` only as a file name, so
# a method such as `self.credentials()` is not a hit.
PATTERN='\.credentials(\.json|["'"'"'/\\])|auth\.json|oauth_creds|acp_token|google_accounts|\.claude\.json|keychain|find-generic-password|claudeAiOauth'
# What the allowlisted file must never do: open, read, copy, map or list a file, or run a program.
READS='File::open|fs::read|read_to_string|read_to_end|OpenOptions|read_dir|fs::copy|io::copy|Command::new|mmap|BufReader'
dirs=()
for d in crates bins; do [ -d "$d" ] && dirs+=("$d"); done
fail=0
if [ ${#dirs[@]} -gt 0 ]; then
  hits=$(grep -rnIiE --exclude-dir=target "$PATTERN" "${dirs[@]}" | grep -v "^$ALLOW:" || true)
  if [ -n "$hits" ]; then
    echo "no-cli-credential-access: a CLI credential file or store is named outside $ALLOW:" >&2
    echo "$hits" >&2
    fail=1
  fi
fi
if [ -f "$ALLOW" ]; then
  reads=$(grep -nE "$READS" "$ALLOW" | grep -vE 'let entries = std::fs::read_dir\(dir\)\?; // guard:names-only$' || true)
  if [ -n "$reads" ]; then
    echo "no-cli-credential-access: $ALLOW may only create, chown and remove directories, but reads:" >&2
    echo "$reads" | sed "s|^|$ALLOW:|" >&2
    fail=1
  fi
fi
if [ $fail -eq 0 ]; then echo "no-cli-credential-access: ok ($root)"; fi
exit $fail
