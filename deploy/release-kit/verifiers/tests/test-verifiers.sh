#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd -- "$(dirname -- "$0")/.." && pwd)"
echo "=== test-verifiers: $DIR ==="

# 1. Syntax checks
bash -n "$DIR/post-stage3.sh"
bash -n "$DIR/verify-web-supervisor.sh"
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

# 1b. The Diary lock's fixed 403 counts as a refusal only with a lock present and only with exactly that text.
python3 - "$DIR" <<'PY'
import contextlib, io, os, sys
sys.path.insert(0, sys.argv[1])
from diary_lock import refused_by_lock as r
T = '{"code":"diary_tainted_external_refused","error":"diary_tainted_external_refused"}'
def ask(lock, st, txt):
    os.environ["NOEVIA_DIARY_LOCKED"] = lock
    with contextlib.redirect_stdout(io.StringIO()):
        return r(st, txt)
assert ask("1", 403, T) is True
for bad in [("0", 403, T), ("", 403, T), ("1", 200, T), ("1", 500, T), ("1", 403, "{}"), ("1", 403, ""), ("1", 403, '{"error":"forbidden"}'), ("1", 403, T[:-1] + ',"data":1}'), ("1", 403, "[" + T + "]")]:
    assert ask(*bad) is False, bad
PY
post_refused() { # LOCKS answer: the function exactly as post-stage3.sh has it
  LOCKS="$1" bash -c "$(grep -E "^(LOCK_REFUSAL=|refused\(\))" "$DIR/post-stage3.sh")"$'\n''refused "$1"' _ "$2"
}
LR='{"code":"diary_tainted_external_refused","error":"diary_tainted_external_refused"}'
post_refused 0 '{"error":"unauthorized"}401'
post_refused 1 "${LR}403"
if post_refused 0 "${LR}403"; then echo "FAIL: counted as refused"; exit 1; fi
if post_refused 1 "${LR}200"; then echo "FAIL: counted as refused"; exit 1; fi
if post_refused 1 '{"error":"forbidden"}403'; then echo "FAIL: counted as refused"; exit 1; fi
if post_refused 1 "x${LR}403"; then echo "FAIL: counted as refused"; exit 1; fi
if post_refused 1 '[]200'; then echo "FAIL: counted as refused"; exit 1; fi
if post_refused 1 ''; then echo "FAIL: counted as refused"; exit 1; fi
echo "PASS: Diary lock refusal is recognised, nothing else"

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
bash "$DIR/verify-web-supervisor.sh" --help >/dev/null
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
! bash "$DIR/verify-web-supervisor.sh" >/dev/null 2>&1
! bash "$DIR/verify-web-supervisor.sh" --expect-active bogus cowork-web:test >/dev/null 2>&1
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
assert.strictEqual(n8n.checkSwitcherOff(["Noevia", "Hermes"]).pass, true);
assert.strictEqual(n8n.checkSwitcherOff(["Noevia", "Hermes", "n8n"]).pass, false);
const lm = require(path.join(dir, "live-member.cjs"));
assert.strictEqual(lm.parseArgs(["--shots-dir", "/tmp/s", "--base-url", "https://example.invalid/", "--accounts-env", "/tmp/a.env"]).baseUrl, "https://example.invalid");
const cm = require(path.join(dir, "verify-code-mode-e2e.cjs"));
assert.strictEqual(cm.parseArgs(["--base-url", "https://example.invalid", "--accounts-env", "/tmp/a.env", "--project-id", "p1"]).projectId, "p1");
// noevia#4659: a completed task that did nothing is not a pass.
const smoke = "qa_code_mode_smoke.py";
const task = (m) => ({ status: "completed", result: { meta: { messageChunks: 2, commands: 1, failedCommands: 0, ...m } } });
const diff = { available: true, files: [{ path: smoke, patch: "--- /dev/null\n+++ b/" + smoke + "\n@@ -0,0 +1 @@\n+def add(a, b): return a + b\n" }] };
assert.deepStrictEqual(cm.emptyTaskProblems(task({}), diff, smoke), []);
assert.strictEqual(cm.emptyTaskProblems({ status: "completed", result: { meta: { messageChunks: 0, commands: 0 } } }, { available: true, files: [] }, smoke).length, 3);
assert.deepStrictEqual(cm.emptyTaskProblems(task({ messageChunks: 0 }), diff, smoke), ["no message from the model"]);
assert.deepStrictEqual(cm.emptyTaskProblems(task({ commands: 0 }), diff, smoke), ["no command ran successfully"]);
assert.deepStrictEqual(cm.emptyTaskProblems(task({ failedCommands: 1 }), diff, smoke), ["no command ran successfully"]);
for (const none of [null, { available: false }, { available: true, files: [] }, { available: true, files: [{ path: smoke, patch: "--- a/x\n+++ b/x\n" }] }, { available: true, files: [{ path: "other.py", patch: "+x" }] }]) {
  assert.deepStrictEqual(cm.emptyTaskProblems(task({}), none, smoke), ["no real change of " + smoke]);
}
const npu = require(path.join(dir, "verify-npu-tool-gate.cjs"));
const eq = (got, want, what) => { if (JSON.stringify(got) !== JSON.stringify(want)) { console.error("FAIL: npu newest " + what + " got " + JSON.stringify(got)); process.exit(1); } };
const full = Array.from({ length: 200 }, (_, i) => i);
eq(npu.newest(full, { classify_ok: 500 }, { classify_ok: 503 }), [197, 198, 199], "full list");
eq(npu.newest([1, 2, 3], { classify_ok: 1 }, { classify_ok: 3 }), [2, 3], "growing list");
eq(npu.newest(full, { classify_ok: 5 }, { classify_ok: 5 }), [], "nothing new");
eq(npu.newest(undefined, {}, { classify_ok: 2 }), [], "no list");
assert.strictEqual(npu.percentile([10, 2, 30, 4], 50), 7);
const app = require(path.join(dir, "app-canary.cjs"));
assert.strictEqual(app.norm("  *Red.* "), "red");
assert.strictEqual(app.factOk("The harbor is Grey Lantern Bay.", /grey lantern bay/i), true);
assert.strictEqual(app.factOk("The harbor is not Grey Lantern Bay.", /grey lantern bay/i), false);
console.log("PASS: JS module exports & pure checks");
' "$DIR"

# 4b. app-canary.cjs deletes exactly the chats it made (made-up app on loopback)
node --test "$DIR/tests/app-canary-chats.test.cjs" >/dev/null
echo "PASS: app-canary.cjs cleans up its own chats"

# 4c. verify-npu-tool-gate.cjs is green for an app that asks the filter for the card alone and for one that does not
node --test "$DIR/tests/npu-tool-gate.test.cjs" >/dev/null
echo "PASS: verify-npu-tool-gate.cjs judges casual turns with and without tools"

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


# 7. Unit check: verify-web-supervisor.sh with stubbed docker (passes clean image, rejects bad outputs/echoes)
tmp_vws="$(mktemp -d)"
trap 'rm -rf "$tmp_vws"' EXIT
cat > "$tmp_vws/docker" <<'STUB'
#!/usr/bin/env bash
cmd="$1"; shift
case "$cmd" in
  run)
    args="$*"
    if [[ "$args" == *"SECRET_INVALID_SENTINEL"* ]]; then
      if [ "${STUB_ECHO_BAD:-0}" = 1 ]; then
        echo "bad SECRET_INVALID_SENTINEL" >&2
      else
        echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_RUST must be unset, empty, 0 or 1; refusing to start" >&2
      fi
      exit "${STUB_BAD_RC:-2}"
    fi
    if [[ "$args" == *"NOEVIA_WEB_SUPERVISOR_BIN="* ]]; then
      echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_BIN override is not allowed; refusing to start" >&2
      exit 2
    fi
    if [[ "$args" == *"--check"* ]]; then
      printf "web-supervisor: pair ok\nweb-supervisor: memory: %s\n" "${STUB_MEM_LINE:-RLIMIT_CORE=0/0 dumpable=0}"
      exit "${STUB_CHECK_RC:-0}"
    fi
    exit 0
    ;;
  image)
    printf "%s\n" "${STUB_IMG_ENV:-UI_PORT=8021}"
    exit 0
    ;;
  inspect)
    printf "%s\n" "${STUB_CTR_ENV:-UI_PORT=8021}"
    exit 0
    ;;
  exec)
    if [[ "$*" == *"--health"* ]]; then exit 0; fi
    if [[ "$*" == *"environ"* ]]; then exit 0; fi
    echo "ok:sup_pid=42 uid=10001 gid=10001 core=0/0"
    exit 0
    ;;
esac
exit 1
STUB
chmod +x "$tmp_vws/docker"
PATH="$tmp_vws:$PATH" bash "$DIR/verify-web-supervisor.sh" --container cowork-web-1 --expect-active auto cowork-web:test >/dev/null
PATH="$tmp_vws:$PATH" STUB_CTR_ENV="NOEVIA_WEB_SUPERVISOR_RUST=1" bash "$DIR/verify-web-supervisor.sh" --container cowork-web-1 --expect-active 1 cowork-web:test >/dev/null
! PATH="$tmp_vws:$PATH" STUB_MEM_LINE="RLIMIT_CORE=0/0 dumpable=1" bash "$DIR/verify-web-supervisor.sh" cowork-web:test >/dev/null 2>&1
! PATH="$tmp_vws:$PATH" STUB_ECHO_BAD=1 bash "$DIR/verify-web-supervisor.sh" cowork-web:test >/dev/null 2>&1
! PATH="$tmp_vws:$PATH" STUB_IMG_ENV="NOEVIA_WEB_SUPERVISOR_BIN=/tmp/x" bash "$DIR/verify-web-supervisor.sh" cowork-web:test >/dev/null 2>&1
! PATH="$tmp_vws:$PATH" STUB_CTR_ENV="NOEVIA_WEB_SUPERVISOR_RUST=0" bash "$DIR/verify-web-supervisor.sh" --container cowork-web-1 --expect-active 1 cowork-web:test >/dev/null 2>&1
! PATH="$tmp_vws:$PATH" STUB_CTR_ENV="NOEVIA_WEB_SUPERVISOR_RUST=1" bash "$DIR/verify-web-supervisor.sh" --container cowork-web-1 --expect-active 0 cowork-web:test >/dev/null 2>&1
set +e
bad_ctr_out="$(PATH="$tmp_vws:$PATH" STUB_CTR_ENV="NOEVIA_WEB_SUPERVISOR_RUST=SECRET_BAD_4358" bash "$DIR/verify-web-supervisor.sh" --container cowork-web-1 --expect-active auto cowork-web:test 2>&1)"
bad_ctr_rc=$?
set -e
[ "$bad_ctr_rc" -ne 0 ] && ! grep -qF "SECRET_BAD_4358" <<<"$bad_ctr_out"
! PATH="$tmp_vws:$PATH" bash "$DIR/verify-web-supervisor.sh" -- cowork-web:test extra-arg >/dev/null 2>&1
! bash "$DIR/post-stage3.sh" --app-data-dir /tmp --web-version deadbeef --web-image-id sha256:x --cli-runner-tag a:1 --helper-tag b:1 --sandbox-tag c:1 --egress-image-id sha256:y --diary-image-id sha256:z --expect-rust-supervisor bogus /tmp >/dev/null 2>&1
bash "$DIR/post-stage3.sh" --help | grep -q -- "--expect-rust-supervisor"
bash "$DIR/post-stage3.sh" --help | grep -q -- "--min-tables"
bash "$DIR/post-stage3.sh" --help | grep -q -- "-h, --help"
! bash "$DIR/verify-web-supervisor.sh" --help | grep -q "set -euo pipefail"
echo "PASS: verify-web-supervisor.sh & post-stage3.sh CLI/negative checks"

# 8. Real shell-level test of check_proc_nondumpable (no mocking of the refusal logic; covers H1 + L3).
# shellcheck source=../verify-web-supervisor.sh
source "$DIR/verify-web-supervisor.sh"
# 8a. Invalid/non-numeric PID fails closed.
! check_proc_nondumpable "abc" "$tmp_vws" >/dev/null 2>&1
# 8b. Vanished PID (missing environ/mem) fails closed (never false-passes on ENOENT).
! check_proc_nondumpable "999999" "$tmp_vws" >/dev/null 2>&1
# 8c. Real dumpable process (O_RDONLY open on /proc/<pid>/mem succeeds) MUST FAIL.
sleep 30 &
dump_pid=$!
trap 'kill "$dump_pid" 2>/dev/null || true; wait "$dump_pid" 2>/dev/null || true; rm -rf "$tmp_vws"' EXIT
set +e
dump_err="$(check_proc_nondumpable "$dump_pid" /proc 2>&1)"
dump_rc=$?
set -e
[ "$dump_rc" -ne 0 ] && [[ "$dump_err" == *"readable"* ]]
# 8d. Mocked proc dir with unreadable environ (chmod 000) and readable mem MUST FAIL (isolates mem check).
mkdir -p "$tmp_vws/proc_mem/100"
: > "$tmp_vws/proc_mem/100/environ"
: > "$tmp_vws/proc_mem/100/mem"
chmod 000 "$tmp_vws/proc_mem/100/environ"
set +e
mem_err="$(check_proc_nondumpable 100 "$tmp_vws/proc_mem" 2>&1)"
mem_rc=$?
set -e
chmod 600 "$tmp_vws/proc_mem/100/environ"
[ "$mem_rc" -ne 0 ] && [[ "$mem_err" == *"err:mem_readable"* ]]
# 8e. Confirm O_RDONLY open on /proc/self/mem directly succeeds (proving H1 fix vs EIO at offset 0,
# independent of yama.ptrace_scope on sibling/child PIDs).
( exec <"/proc/self/mem" ) 2>/dev/null
# Also confirm unreadable non-root-owned mock entries fail the root-owner check.
chmod 000 "$tmp_vws/proc_mem/100/environ" "$tmp_vws/proc_mem/100/mem"
set +e
owner_err="$(check_proc_nondumpable 100 "$tmp_vws/proc_mem" 2>&1)"
owner_rc=$?
set -e
chmod 600 "$tmp_vws/proc_mem/100/environ" "$tmp_vws/proc_mem/100/mem"
[ "$owner_rc" -ne 0 ] && [[ "$owner_err" == *"err:proc_owner_not_root"* ]]
# 8f. Confirm post-stage3.sh fails closed with verify_web_supervisor_missing when verifier script is absent.
mkdir -p "$tmp_vws/empty-kit" "$tmp_vws/bin-stub"
cp "$DIR/post-stage3.sh" "$tmp_vws/empty-kit/post-stage3.sh"
cat > "$tmp_vws/empty-kit/check-web-nonroot.sh" <<'CHK'
#!/usr/bin/env bash
exit 0
CHK
chmod +x "$tmp_vws/empty-kit/check-web-nonroot.sh"
mkdir -p "$tmp_vws/bkp"
for f in key-before.sha256 keydir-before.stat egress-control-dir.tar.gz state-web.pre-stage3.tar.gz before-web.schema before-web.counts; do
  echo x > "$tmp_vws/bkp/$f"
done
cat > "$tmp_vws/bin-stub/docker" <<'DK'
#!/usr/bin/env bash
if [[ "$*" == *"Config.Image"* ]]; then echo "cowork-web:deadbeef"; exit 0; fi
if [[ "$*" == *"{{.Image}}"* ]]; then echo "sha256:x"; exit 0; fi
if [[ "$*" == *"Health.Status"* ]]; then echo "running healthy 0"; exit 0; fi
exit 0
DK
chmod +x "$tmp_vws/bin-stub/docker"
set +e
miss_out="$(PATH="$tmp_vws/bin-stub:$PATH" bash "$tmp_vws/empty-kit/post-stage3.sh" --app-data-dir "$tmp_vws" --kit-dir "$tmp_vws/empty-kit" --web-version deadbeef --web-image-id sha256:x --cli-runner-tag a:1 --helper-tag b:1 --sandbox-tag c:1 --egress-image-id sha256:y --diary-image-id sha256:z --expect-rust-supervisor 1 "$tmp_vws/bkp" 2>&1)"
miss_rc=$?
set -e
[ "$miss_rc" -ne 0 ] && grep -qF "POST_STAGE3_FAIL verify_web_supervisor_missing" <<<"$miss_out"
# 8g. Confirm post-stage3.sh resolves verify-web-supervisor.sh from $SCRIPT_DIR even when --kit-dir lacks it.
cat > "$tmp_vws/empty-kit/verify-web-supervisor.sh" <<'VWS'
#!/usr/bin/env bash
exit 0
VWS
mkdir -p "$tmp_vws/other-kit"
cp "$tmp_vws/empty-kit/check-web-nonroot.sh" "$tmp_vws/other-kit/check-web-nonroot.sh"
set +e
found_out="$(PATH="$tmp_vws/bin-stub:$PATH" bash "$tmp_vws/empty-kit/post-stage3.sh" --app-data-dir "$tmp_vws" --kit-dir "$tmp_vws/other-kit" --web-version deadbeef --web-image-id sha256:x --cli-runner-tag a:1 --helper-tag b:1 --sandbox-tag c:1 --egress-image-id sha256:y --diary-image-id sha256:z --expect-rust-supervisor 1 "$tmp_vws/bkp" 2>&1)"
set -e
grep -qF "ok verify_web_supervisor_1" <<<"$found_out" && ! grep -qF "verify_web_supervisor_missing" <<<"$found_out"
kill "$dump_pid" 2>/dev/null || true
wait "$dump_pid" 2>/dev/null || true
echo "PASS: check_proc_nondumpable real shell & negative checks"

# 9. Confirm post-stage3.sh skips n8n-owner-login.json when unmounted (retired) and enforces it when mounted.
mkdir -p "$tmp_vws/config"
printf '{"email":"a@example.invalid","password":"synthetic-password-123"}\n' > "$tmp_vws/config/n8n-owner-login.json"
chmod 0644 "$tmp_vws/config/n8n-owner-login.json"
cat > "$tmp_vws/bin-stub/docker" <<'DK2'
#!/usr/bin/env bash
if [[ "$*" == *"Config.Image"* ]]; then echo "cowork-web:deadbeef"; exit 0; fi
if [[ "$*" == *"{{.Image}}"* ]]; then echo "sha256:x"; exit 0; fi
if [[ "$*" == *"Health.Status"* ]]; then echo "running healthy 0"; exit 0; fi
if [[ "$*" == *".Mounts"* ]]; then
  [ "${MOCK_N8N_MOUNTED:-0}" = "1" ] && echo "/run/n8n/owner-login.json"
  exit 0
fi
exit 0
DK2
chmod +x "$tmp_vws/bin-stub/docker"
set +e
n8n_off_out="$(MOCK_N8N_MOUNTED=0 PATH="$tmp_vws/bin-stub:$PATH" bash "$tmp_vws/empty-kit/post-stage3.sh" --app-data-dir "$tmp_vws" --kit-dir "$tmp_vws/other-kit" --web-version deadbeef --web-image-id sha256:x --cli-runner-tag a:1 --helper-tag b:1 --sandbox-tag c:1 --egress-image-id sha256:y --diary-image-id sha256:z --expect-rust-supervisor 1 "$tmp_vws/bkp" 2>&1)"
n8n_on_bad_out="$(MOCK_N8N_MOUNTED=1 PATH="$tmp_vws/bin-stub:$PATH" bash "$tmp_vws/empty-kit/post-stage3.sh" --app-data-dir "$tmp_vws" --kit-dir "$tmp_vws/other-kit" --web-version deadbeef --web-image-id sha256:x --cli-runner-tag a:1 --helper-tag b:1 --sandbox-tag c:1 --egress-image-id sha256:y --diary-image-id sha256:z --expect-rust-supervisor 1 "$tmp_vws/bkp" 2>&1)"
command rm -f "$tmp_vws/config/n8n-owner-login.json"
n8n_on_miss_out="$(MOCK_N8N_MOUNTED=1 PATH="$tmp_vws/bin-stub:$PATH" bash "$tmp_vws/empty-kit/post-stage3.sh" --app-data-dir "$tmp_vws" --kit-dir "$tmp_vws/other-kit" --web-version deadbeef --web-image-id sha256:x --cli-runner-tag a:1 --helper-tag b:1 --sandbox-tag c:1 --egress-image-id sha256:y --diary-image-id sha256:z --expect-rust-supervisor 1 "$tmp_vws/bkp" 2>&1)"
set -e
grep -qF "ok web_only_secret n8n-owner-login.json skipped_unmounted" <<<"$n8n_off_out"
! grep -qF "POST_STAGE3_FAIL web_only_secret n8n-owner-login.json" <<<"$n8n_off_out"
grep -qF "POST_STAGE3_FAIL web_only_secret n8n-owner-login.json got=" <<<"$n8n_on_bad_out"
grep -qF "POST_STAGE3_FAIL web_only_secret n8n-owner-login.json missing_while_mounted" <<<"$n8n_on_miss_out"
echo "PASS: post-stage3 n8n-owner-login mount-conditional guard"
