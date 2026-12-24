#!/usr/bin/env bash
# Self-test of no-cli-credential-access.sh: this repository passes, each fixture violation fails.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
guard="$here/no-cli-credential-access.sh"
fx="$here/fixtures/no-cli-credential-access"
bad=0
expect() { # expect <rc> <root>
  local want=$1 root=$2 rc
  "$guard" "$root"; rc=$?
  if [ "$rc" -eq "$want" ]; then echo "PASS rc=$rc $root"; else echo "FAIL rc=$rc (want $want) $root"; bad=1; fi
}
expect 0 "$here/../.."
expect 0 "$fx/clean"
expect 1 "$fx/violation"
expect 1 "$fx/violation-in-tools"
expect 1 "$fx/allowlisted-read"
expect 1 "$fx/allowlisted-open"
expect 1 "$fx/allowlisted-handle"
[ $bad -eq 0 ] && echo "test-no-cli-credential-access: ok" || echo "test-no-cli-credential-access: FAILED"
exit $bad
