#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd -- "$(dirname -- "$0")/.." && pwd)"
echo "=== test-verifiers: $DIR ==="

# 1. Syntax checks
bash -n "$DIR/post-stage3.sh"
bash -n "$DIR/tests/test-verifiers.sh"
echo "PASS: bash -n"

for py in \
  "$DIR/verify-rhythm-tick.py" \
  "$DIR/verify-wave4-step.py" \
  "$DIR/verify-diary-bridge.py" \
  "$DIR/live-smoke.py" \
  "$DIR/verify-never-expire.py"; do
  python3 -m py_compile "$py"
done
echo "PASS: py_compile"

for js in \
  "$DIR/live-member.cjs" \
  "$DIR/verify-code-mode-e2e.cjs" \
  "$DIR/verify-npu-tool-gate.cjs" \
  "$DIR/n8n-browser-canary.cjs" \
  "$DIR/app-canary-lib.cjs" \
  "$DIR/app-canary.cjs"; do
  node --check "$js"
done
echo "PASS: node --check"

# 2. --help / arg parsing checks
bash "$DIR/post-stage3.sh" --help >/dev/null
python3 "$DIR/verify-rhythm-tick.py" --help >/dev/null
python3 "$DIR/verify-wave4-step.py" --help >/dev/null
python3 "$DIR/verify-diary-bridge.py" --help >/dev/null
python3 "$DIR/live-smoke.py" --help >/dev/null
python3 "$DIR/verify-never-expire.py" --help >/dev/null
node "$DIR/live-member.cjs" --help >/dev/null
node "$DIR/verify-code-mode-e2e.cjs" --help >/dev/null
node "$DIR/verify-npu-tool-gate.cjs" --help >/dev/null
node "$DIR/n8n-browser-canary.cjs" --help >/dev/null
node "$DIR/app-canary.cjs" --help >/dev/null
echo "PASS: --help on all verifiers"

# 3. Verify missing required args fail cleanly with non-zero exit
! bash "$DIR/post-stage3.sh" >/dev/null 2>&1
! python3 "$DIR/verify-rhythm-tick.py" --since 2026-01-01T00:00:00Z --expect-v1 1 >/dev/null 2>&1
! python3 "$DIR/verify-wave4-step.py" step3b >/dev/null 2>&1
! python3 "$DIR/verify-diary-bridge.py" on >/dev/null 2>&1
! python3 "$DIR/live-smoke.py" >/dev/null 2>&1
! python3 "$DIR/verify-never-expire.py" >/dev/null 2>&1
! node "$DIR/live-member.cjs" >/dev/null 2>&1
! node "$DIR/verify-code-mode-e2e.cjs" >/dev/null 2>&1
! node "$DIR/verify-npu-tool-gate.cjs" live >/dev/null 2>&1
! node "$DIR/n8n-browser-canary.cjs" >/dev/null 2>&1
! node "$DIR/app-canary.cjs" >/dev/null 2>&1
echo "PASS: missing-arg rejection on all verifiers"

# 4. Unit check: exported JS parseArgs + n8n-browser-canary pure checks
node -e '
const assert = require("assert");
const path = require("path");
const dir = process.argv[1];
const n8n = require(path.join(dir, "n8n-browser-canary.cjs"));
assert.strictEqual(n8n.checkAuth(403, 401).pass, true);
assert.strictEqual(n8n.checkAuth(200, 401).pass, false);
assert.strictEqual(n8n.checkConsole([]).pass, true);
assert.strictEqual(n8n.checkConsole(["Refused to execute script MIME type"]).pass, false);
const lm = require(path.join(dir, "live-member.cjs"));
assert.strictEqual(lm.parseArgs(["--shots-dir", "/tmp/s", "--base-url", "https://example.invalid/", "--accounts-env", "/tmp/a.env"]).baseUrl, "https://example.invalid");
const cm = require(path.join(dir, "verify-code-mode-e2e.cjs"));
assert.strictEqual(cm.parseArgs(["--base-url", "https://example.invalid", "--accounts-env", "/tmp/a.env", "--project-id", "p1"]).projectId, "p1");
const npu = require(path.join(dir, "verify-npu-tool-gate.cjs"));
assert.strictEqual(npu.percentile([10, 2, 30, 4], 50), 7);
const app = require(path.join(dir, "app-canary.cjs"));
assert.strictEqual(app.norm("  *Red.* "), "red");
assert.strictEqual(app.factOk("The harbor is Grey Lantern Bay.", /grey lantern bay/i), true);
assert.strictEqual(app.factOk("The harbor is not Grey Lantern Bay.", /grey lantern bay/i), false);
console.log("PASS: JS module exports & pure checks");
' "$DIR"

# 5. Unit check: post-stage3.sh growing-table classification helper
grep -q "is_growing_table" "$DIR/post-stage3.sh"
grep -q "audit_events" "$DIR/post-stage3.sh"
grep -q "count_ge" "$DIR/post-stage3.sh"
grep -q "count_eq" "$DIR/post-stage3.sh"
echo "PASS: post-stage3.sh growing-table rules present"

# 6. Unit checks: verify-never-expire.py scope matches server canonical Scope list; verify-rhythm-tick.py quotes awk $1/$2
python3 - "$DIR" <<'PY'
import importlib.util
import re
import shlex
import sys
from pathlib import Path

vdir = Path(sys.argv[1])
repo_root = vdir.parents[2]

# 6a. Check verify-never-expire.py scopes against rs/crates/server-auth/src/service.rs
service_rs = (repo_root / "rs/crates/server-auth/src/service.rs").read_text(encoding="utf-8")
valid_scopes = set(re.findall(r'Scope::[A-Za-z0-9_]+\s*=>\s*"([^"]+)"', service_rs))
assert "brain_read" in valid_scopes, f"failed to parse canonical scopes from service.rs: {valid_scopes}"
vne = (vdir / "verify-never-expire.py").read_text(encoding="utf-8")
m = re.search(r'"scopes"\s*:\s*\[([^\]]+)\]', vne)
assert m, "could not find scopes list in verify-never-expire.py"
used_scopes = re.findall(r'"([^"]+)"', m.group(1))
assert used_scopes, f"no scopes found in verify-never-expire.py: {m.group(0)}"
bad = [s for s in used_scopes if s not in valid_scopes]
assert not bad, f"invalid scopes in verify-never-expire.py: {bad} (valid: {sorted(valid_scopes)})"
print(f"PASS: verify-never-expire.py scopes valid: {used_scopes}")

# 6b. Check verify-rhythm-tick.py build_kit_conf_cmd preserves $1 and $2 safely
spec = importlib.util.spec_from_file_location("verify_rhythm_tick", vdir / "verify-rhythm-tick.py")
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
cmd = mod.build_kit_conf_cmd("/path/with space/kit.conf")
parts = shlex.split(cmd)
expected_awk = '$1=="WEB_HARDENING_MODE"{print $2}'
assert "$1" in cmd and "$2" in cmd, f"expected $1 and $2 in command: {cmd!r}"
assert f"'{expected_awk}'" in cmd, f"awk program not single-quoted: {cmd!r}"
assert parts == ["awk", "-F=", expected_awk, "/path/with space/kit.conf"], f"unexpected parsed command: {parts!r}"
print("PASS: verify-rhythm-tick.py build_kit_conf_cmd preserves $1/$2")
PY

echo "ALL_VERIFIER_TESTS_PASS"
