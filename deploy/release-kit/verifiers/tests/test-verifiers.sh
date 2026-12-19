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

echo "ALL_VERIFIER_TESTS_PASS"
