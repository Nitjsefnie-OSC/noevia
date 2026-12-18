//! Owner-account loop Slice 1 supervisor tests (Spec v2.3 decision N1, AT-3, AT-46).
//!
//! Verifies:
//! 1. Switch validation, `owner-loop-secret-fd` feature pairing, and unconditional Code spawn mode
//!    refusal under `noevia-web-supervisor` (AT-3).
//! 2. Pre-start secret watcher + AT-46 (Core half) + supervisor memory hardening (`RLIMIT_CORE=0/0`
//!    and `PR_SET_DUMPABLE=0`) on the real `noevia-web-supervisor` binary driving real Node
//!    (`core/server/owner-loop.cjs` `takeLoopSecretFromEnv`) and a front stub.
//! 3. Shell-supervisor refusal (N1): starting via `build/web-supervisor.sh` with `NOEVIA_OWNER_LOOP=1`
//!    delivers NO loop secret pipe, so Core refuses with `reason: "secret"` (and front refuses
//!    enable with `secret`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BASE_FEATURES: &str = "code-net-guard rust-auth client-address-header rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store store-token-fd";
const LOOP_FEATURES: &str = "code-net-guard rust-auth client-address-header rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store store-token-fd owner-loop-secret-fd";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(target_os = "linux")]
fn running_as_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self")
        .map(|m| m.uid() == 0)
        .unwrap_or(false)
}

fn have_node() -> bool {
    Command::new("node")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn stub_work() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir_all(d.join("bin")).unwrap();
    let stub = |name: &str| {
        format!(
            r#"#!/usr/bin/env bash
[ "${{1:-}}" = -e ] && exit 0
if [ "${{1:-}}" = --features ]; then printf '%s\n' ${{STUB_FEATURES-{LOOP_FEATURES}}}; exit 0; fi
stok=""
if [ -n "${{NOEVIA_PROJECT_STORE_TOKEN_FD:-}}" ]; then
  IFS= read -r -u "$NOEVIA_PROJECT_STORE_TOKEN_FD" stok || true
  exec {{NOEVIA_PROJECT_STORE_TOKEN_FD}}<&- 2>/dev/null || true
fi
ltok=""
if [ -n "${{NOEVIA_OWNER_LOOP_SECRET_FD:-}}" ]; then
  IFS= read -r -u "$NOEVIA_OWNER_LOOP_SECRET_FD" ltok || true
  exec {{NOEVIA_OWNER_LOOP_SECRET_FD}}<&- 2>/dev/null || true
fi
echo "{name} STOKENV=${{NOEVIA_PROJECT_STORE_TOKEN-unset}} STOKVAL=$stok LTOKENV=${{NOEVIA_OWNER_LOOP_SECRET-unset}} LTOKFD=${{NOEVIA_OWNER_LOOP_SECRET_FD-unset}} LTOKVAL=$ltok" >> "{log}"
trap 'exit 0' TERM
for _ in $(seq 1 400); do [ -f "{die}" ] && exit 3; sleep 0.05; done
"#,
            log = d.join("log").display(),
            die = d.join(format!("die-{name}")).display(),
        )
    };
    write_exec(&d.join("bin/node"), &stub("node"));
    write_exec(&d.join("noevia-server"), &stub("front"));
    dir
}

fn rust_sup(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_noevia-web-supervisor"));
    let path = format!(
        "{}:{}",
        dir.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    cmd.current_dir(dir)
        .env_clear()
        .env("PATH", path)
        .env("NOEVIA_SERVER_BIN", dir.join("noevia-server"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

#[test]
fn n1_switch_feature_and_unconditional_code_spawn_refusal() {
    // 1. Invalid NOEVIA_OWNER_LOOP -> exit 2, zero launches.
    let w = stub_work();
    let out = rust_sup(w.path())
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "yes")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("NOEVIA_OWNER_LOOP must be"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!w.path().join("log").exists());

    // 2. NOEVIA_OWNER_LOOP=1 without owner-loop-secret-fd -> exit 2, "update the paired image".
    let w = stub_work();
    let out = rust_sup(w.path())
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "1")
        .env("STUB_FEATURES", BASE_FEATURES)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("owner-loop-secret-fd"), "{err}");
    assert!(err.contains("update the paired image"), "{err}");
    assert!(!w.path().join("log").exists());

    // 3. AT-3: Code spawn mode is refused when NOEVIA_OWNER_LOOP=1, even with
    //    NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1 (exit 2).
    let w = stub_work();
    let out = rust_sup(w.path())
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "1")
        .env("NOEVIA_OWNER_LOOP_STATE_DIR", w.path().join("loop-state"))
        .env("CODE_HARNESS_COMMAND", "opencode")
        .env("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN", "1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("NOEVIA_OWNER_LOOP=1 refuses Code spawn mode"),
        "{err}"
    );
    assert!(!w.path().join("log").exists());

    // 3b. F1: NOEVIA_OWNER_LOOP=1 with unset NOEVIA_OWNER_LOOP_STATE_DIR (or inside UI_DATA_DIR)
    //     is refused with exit 2 (no default state dir).
    let w = stub_work();
    let out = rust_sup(w.path())
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "1")
        .env("CODE_HARNESS_ENDPOINT", "code-sandbox:8030")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("NOEVIA_OWNER_LOOP_STATE_DIR"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!w.path().join("log").exists());

    let w = stub_work();
    let out = rust_sup(w.path())
        .env("UI_PORT", "8021")
        .env("UI_DATA_DIR", w.path().join("ui-data"))
        .env("NOEVIA_OWNER_LOOP", "1")
        .env("NOEVIA_OWNER_LOOP_STATE_DIR", w.path().join("ui-data/loop"))
        .env("CODE_HARNESS_ENDPOINT", "code-sandbox:8030")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("outside UI_DATA_DIR"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!w.path().join("log").exists());

    // 4. Default-off (NOEVIA_OWNER_LOOP=0) scrubs inherited loop secret env vars & passes no fd.
    let w = stub_work();
    fs::write(w.path().join("die-front"), "").unwrap();
    let out = rust_sup(w.path())
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "0")
        .env("NOEVIA_OWNER_LOOP_SECRET", "spoof-secret")
        .env("NOEVIA_OWNER_LOOP_SECRET_FD", "99")
        .env("NOEVIA_OWNER_LOOP_SECRET_FILE", "/tmp/spoof")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let logged = fs::read_to_string(w.path().join("log")).unwrap();
    assert!(
        logged.contains("LTOKENV=unset LTOKFD=unset LTOKVAL=\n"),
        "{logged}"
    );
}

#[test]
fn at3_and_at46_rust_supervisor_prestart_watcher_pipe_handoff_and_core_rlimit() {
    if !have_node() {
        assert!(
            std::env::var_os("CI").is_none(),
            "AT-3 / AT-46 requires real node on PATH under CI"
        );
        return;
    }
    #[cfg(not(target_os = "linux"))]
    {
        return;
    }
    #[cfg(target_os = "linux")]
    {
        let root = repo_root();
        let w = tempfile::tempdir().unwrap();
        let d = w.path();
        fs::create_dir_all(d.join("server/ui-data")).unwrap();
        fs::create_dir_all(d.join("tmp")).unwrap();
        fs::create_dir_all(d.join("data")).unwrap();
        fs::create_dir_all(d.join("verify")).unwrap();

        let watcher_js = d.join("watcher.cjs");
        fs::write(
            &watcher_js,
            r#"'use strict';
const fs = require('node:fs');
const path = require('node:path');

const watchTmp = process.env.AT3_TMP;
const watchData = process.env.AT3_DATA;
const sentinel = process.env.AT3_SENTINEL;
const readyFile = process.env.AT3_READY;
const outFile = process.env.AT3_WATCH_OUT;

let sentinelHits = 0;
const seenEnvs = [];
const seenCmds = [];
const seenFiles = [];

function walkFiles(dir) {
  let entries;
  try { entries = fs.readdirSync(dir, { withFileTypes: true }); } catch { return; }
  for (const ent of entries) {
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) walkFiles(full);
    else if (ent.isFile()) {
      let body = '';
      try { body = fs.readFileSync(full, 'utf8').slice(0, 4096); } catch {}
      seenFiles.push({ path: full, body });
    }
  }
}

function scanOnce() {
  let pids;
  try { pids = fs.readdirSync('/proc'); } catch { return; }
  for (const pid of pids) {
    if (!/^[0-9]+$/.test(pid)) continue;
    let envStr;
    try { envStr = fs.readFileSync(`/proc/${pid}/environ`, 'utf8'); } catch { continue; }
    if (!envStr.includes(sentinel)) continue;
    sentinelHits += 1;
    seenEnvs.push(envStr.replace(/\0/g, '\n'));
    try { seenCmds.push(fs.readFileSync(`/proc/${pid}/cmdline`, 'utf8').replace(/\0/g, ' ')); } catch {}
  }
  walkFiles(watchTmp);
  walkFiles(watchData);
}

let running = true;
function finish() {
  running = false;
  scanOnce();
  fs.writeFileSync(outFile, JSON.stringify({ sentinelHits, seenEnvs, seenCmds, seenFiles }));
  process.exit(0);
}
process.on('SIGTERM', finish);
process.on('SIGINT', finish);

fs.writeFileSync(readyFile, 'ready\n');
setInterval(() => { if (running) scanOnce(); }, 10);
"#,
        )
        .unwrap();

        fs::write(
            d.join("server/index.cjs"),
            format!(
                r#"'use strict';
const fs = require('node:fs');
const cp = require('node:child_process');
const path = require('node:path');
const psc = require({psc:?});
const ol = require({ol:?});
const origLoopFd = process.env.NOEVIA_OWNER_LOOP_SECRET_FD;
const storeSecret = psc.takeTokenFromEnv(process.env);
const loopSecret = ol.takeLoopSecretFromEnv(process.env);
let loopFdClosed = false;
try {{ fs.fstatSync(Number(origLoopFd)); }} catch (e) {{ loopFdClosed = e && e.code === 'EBADF'; }}
const childCheck = cp.execFileSync('/usr/bin/env', ['bash', '-c', [
  'tr "\\0" "\\n" < "/proc/$PPID/environ"',
  'if [ -e "/proc/self/fd/$1" ]; then echo "CHILD_LOOP_FD=OPEN"; else echo "CHILD_LOOP_FD=CLOSED"; fi',
].join('\n'), '_', String(origLoopFd)], {{ encoding: 'utf8' }});
const parentArgv0 = fs.readFileSync(`/proc/${{process.ppid}}/cmdline`, 'utf8').split('\0')[0] || '';
const parentComm = fs.readFileSync(`/proc/${{process.ppid}}/comm`, 'utf8').trim();
fs.writeFileSync(path.join(process.env.AT3_VERIFY, 'node-report.json'), JSON.stringify({{
  pid: process.pid,
  parentArgv0,
  parentComm,
  origLoopFd: Number(origLoopFd),
  storeSecret,
  loopSecret,
  loopFdClosed,
  envLoopFdAfter: process.env.NOEVIA_OWNER_LOOP_SECRET_FD ?? null,
  childCheck,
}}));
process.on('SIGTERM', () => process.exit(0));
setInterval(() => {{}}, 1000);
"#,
                psc = root.join("core/server/project-store-client.cjs").to_str().unwrap(),
                ol = root.join("core/server/owner-loop.cjs").to_str().unwrap(),
            ),
        )
        .unwrap();

        write_exec(
            &d.join("noevia-server"),
            &format!(
                r#"#!/usr/bin/env bash
set -u
if [ "${{1:-}}" = --features ]; then printf '%s\n' {LOOP_FEATURES}; exit 0; fi
for _ in $(seq 1 200); do [ -s "$AT3_VERIFY/node-report.json" ] && break; sleep 0.05; done
sleep 0.15
node_pid="$(sed -nE 's/.*"pid":([0-9]+).*/\1/p' "$AT3_VERIFY/node-report.json")"
node_lfd="$(sed -nE 's/.*"origLoopFd":([0-9]+).*/\1/p' "$AT3_VERIFY/node-report.json")"
sup_pid="$PPID"
lfd="${{NOEVIA_OWNER_LOOP_SECRET_FD:-}}"
sfd="${{NOEVIA_PROJECT_STORE_TOKEN_FD:-}}"
{{
  echo "SUP_CORE_LIMIT=$(grep '^Max core file size' "/proc/$sup_pid/limits" 2>/dev/null || echo MISSING)"
  echo "SUP_ENVIRON_READABLE=$([ -r "/proc/$sup_pid/environ" ] && head -c 1 "/proc/$sup_pid/environ" >/dev/null 2>&1 && echo YES || echo NO)"
  echo "FRONT_PARENT_ARGV0=$(tr '\0' '\n' < "/proc/$sup_pid/cmdline" 2>/dev/null | head -n 1)"
  echo "FRONT_PARENT_COMM=$(cat "/proc/$sup_pid/comm" 2>/dev/null || echo MISSING)"
  echo "FRONT_HAS_FORBIDDEN_ENV=$([ -n "${{NOEVIA_OWNER_LOOP_SECRET+x}}" ] || [ -n "${{NOEVIA_OWNER_LOOP_SECRET_FILE+x}}" ] && echo YES || echo NO)"
  echo "FRONT_LFD_LINK=$(readlink "/proc/$$/fd/$lfd" 2>/dev/null || echo MISSING)"
  echo "NODE_LFD_CLOSED=$([ -e "/proc/$node_pid/fd/$node_lfd" ] && echo OPEN || echo CLOSED)"
  echo "NODE_CORE_LIMIT=$(grep '^Max core file size' "/proc/$node_pid/limits" 2>/dev/null || echo MISSING)"
  echo "NODE_ENVIRON_READABLE=$([ -r "/proc/$node_pid/environ" ] && head -c 1 "/proc/$node_pid/environ" >/dev/null 2>&1 && echo YES || echo NO)"
}} > "$AT3_VERIFY/front-proc.txt"
fltok=""
if [ -n "$lfd" ]; then
  IFS= read -r -u "$lfd" fltok || true
  exec {{lfd}}<&- 2>/dev/null || true
fi
fstok=""
if [ -n "$sfd" ]; then
  IFS= read -r -u "$sfd" fstok || true
  exec {{sfd}}<&- 2>/dev/null || true
fi
printf '%s\n%s\n' "$fltok" "$fstok" > "$AT3_VERIFY/front-secrets.txt"
exit 3
"#
            ),
        );

        let mut watcher = Command::new("node")
            .arg(&watcher_js)
            .env("AT3_TMP", d.join("tmp"))
            .env("AT3_DATA", d.join("data"))
            .env("AT3_SENTINEL", "at3-rust-sup-sentinel")
            .env("AT3_READY", d.join("verify/watcher.ready"))
            .env("AT3_WATCH_OUT", d.join("verify/watcher-report.json"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let ready_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < ready_deadline {
            if d.join("verify/watcher.ready").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            d.join("verify/watcher.ready").exists(),
            "watcher did not become ready before supervisor start"
        );

        let sup_out = Command::new(env!("CARGO_BIN_EXE_noevia-web-supervisor"))
            .current_dir(d)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("TMPDIR", d.join("tmp"))
            .env("UI_DATA_DIR", d.join("data"))
            .env("AT3_VERIFY", d.join("verify"))
            .env("NOEVIA_FRONT", "rust")
            .env("NOEVIA_SERVER_BIN", d.join("noevia-server"))
            .env("UI_PORT", "8021")
            .env("NOEVIA_OWNER_LOOP", "1")
            .env("NOEVIA_OWNER_LOOP_STATE_DIR", d.join("loop-state"))
            .env(
                "NOEVIA_OWNER_LOOP_SECRET",
                "inherited-spoof-must-be-scrubbed",
            )
            .env("NOEVIA_OWNER_LOOP_SECRET_FILE", "/tmp/inherited-spoof-file")
            .env("CODE_HARNESS_ENDPOINT", "code-sandbox:8030")
            .env("NOEVIA_TEST_SENTINEL", "at3-rust-sup-sentinel")
            .output()
            .unwrap();

        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(i32::try_from(watcher.id()).unwrap()),
            nix::sys::signal::Signal::SIGTERM,
        );
        let _ = watcher.wait();

        assert_eq!(
            sup_out.status.code(),
            Some(3),
            "supervisor stderr:\n{}",
            String::from_utf8_lossy(&sup_out.stderr)
        );
        fs::write(d.join("verify/sup-err.txt"), &sup_out.stderr).unwrap();

        // Verify all AT-3 + AT-46 + N1 hardening invariants using Node (zero extra Rust deps).
        let verify_script = r#"
const fs = require('node:fs');
const assert = require('node:assert/strict');
const nr = JSON.parse(fs.readFileSync(process.argv[1], 'utf8'));
const fp = fs.readFileSync(process.argv[2], 'utf8');
const [fltok, fstok] = fs.readFileSync(process.argv[3], 'utf8').trim().split(/\r?\n/);
const wr = JSON.parse(fs.readFileSync(process.argv[4], 'utf8'));
const errLog = fs.readFileSync(process.argv[5], 'utf8');
const isRoot = process.argv[6] === '1';

assert.match(nr.loopSecret, /^[0-9a-f]{64}$/);
assert.equal(nr.loopSecret, fltok);
assert.equal(nr.storeSecret, fstok);
assert.notEqual(nr.loopSecret, nr.storeSecret, 'loop secret must be distinct from store secret');
assert.equal(nr.loopFdClosed, true);
assert.equal(nr.envLoopFdAfter, null);

assert.ok(wr.sentinelHits >= 1, 'pre-start watcher must have scanned live sentinel processes');
for (const e of wr.seenEnvs) {
  assert.ok(!e.includes(nr.loopSecret), 'loop secret leaked into /proc/*/environ');
  assert.ok(!e.includes('NOEVIA_OWNER_LOOP_SECRET='), 'loop secret env key leaked');
}
for (const c of wr.seenCmds) {
  assert.ok(!c.includes(nr.loopSecret), 'loop secret leaked into /proc/*/cmdline');
}
for (const f of wr.seenFiles) {
  assert.ok(!f.path.includes(nr.loopSecret) && !f.body.includes(nr.loopSecret), 'loop secret leaked into file');
}
assert.ok(!errLog.includes(nr.loopSecret), 'loop secret leaked into supervisor stderr');

assert.ok(nr.childCheck.includes('NOEVIA_TEST_SENTINEL=at3-rust-sup-sentinel'));
assert.ok(!nr.childCheck.includes(nr.loopSecret));
assert.ok(nr.childCheck.includes('CHILD_LOOP_FD=CLOSED'));

assert.ok(fp.includes('FRONT_LFD_LINK=pipe:['), fp);
assert.ok(fp.includes('NODE_LFD_CLOSED=CLOSED'), fp);

// N1: Supervisor itself is hardened (RLIMIT_CORE=0/0 and PR_SET_DUMPABLE=0).
assert.match(fp, /^SUP_CORE_LIMIT=Max core file size\s+0\s+0\s+/m, fp);
if (!isRoot) {
  assert.match(fp, /^SUP_ENVIRON_READABLE=NO$/m, fp);
}

// B1: Inherited NOEVIA_OWNER_LOOP_SECRET and _FILE were scrubbed before spawning children.
assert.match(fp, /^FRONT_HAS_FORBIDDEN_ENV=NO$/m, fp);

// B2: Both Core and front were spawned directly by the Rust noevia-web-supervisor binary (not bash/script).
const expectedSupBin = process.argv[7];
assert.equal(nr.parentArgv0, expectedSupBin, `Core parent must be Rust supervisor binary, got ${nr.parentArgv0}`);
assert.ok(nr.parentComm.startsWith('noevia-web-sup'), `Core parent comm=${nr.parentComm}`);
assert.ok(fp.includes(`FRONT_PARENT_ARGV0=${expectedSupBin}`), fp);
assert.match(fp, /^FRONT_PARENT_COMM=noevia-web-sup/m, fp);

// AT-46 (Core half): Core inherited RLIMIT_CORE=0/0 before getting the loop secret pipe,
// and remains dumpable (known residual tracked in #4199; asserted explicitly so a later fix flips it).
assert.match(fp, /^NODE_CORE_LIMIT=Max core file size\s+0\s+0\s+/m, fp);
assert.match(fp, /^NODE_ENVIRON_READABLE=YES$/m, fp);
"#;
        let verify_out = Command::new("node")
            .arg("-e")
            .arg(verify_script)
            .arg(d.join("verify/node-report.json"))
            .arg(d.join("verify/front-proc.txt"))
            .arg(d.join("verify/front-secrets.txt"))
            .arg(d.join("verify/watcher-report.json"))
            .arg(d.join("verify/sup-err.txt"))
            .arg(if running_as_root() { "1" } else { "0" })
            .arg(env!("CARGO_BIN_EXE_noevia-web-supervisor"))
            .output()
            .unwrap();
        assert!(
            verify_out.status.success(),
            "AT-3/AT-46 verification failed:\n{}",
            String::from_utf8_lossy(&verify_out.stderr)
        );
    }
}

// The shell supervisor and its stubs are a Linux deployment shape (bash /proc, real pipes).
#[cfg(target_os = "linux")]
#[test]
fn n1_shell_supervisor_delivers_no_loop_secret_so_loop_is_refused() {
    if !have_node() {
        assert!(
            std::env::var_os("CI").is_none(),
            "shell-supervisor N1 test requires real node on PATH under CI"
        );
        return;
    }
    let root = repo_root();
    let sup_sh = root.join("build/web-supervisor.sh");
    let w = tempfile::tempdir().unwrap();
    let d = w.path();
    fs::create_dir_all(d.join("server/ui-data")).unwrap();
    fs::create_dir_all(d.join("state")).unwrap();
    fs::set_permissions(d.join("state"), fs::Permissions::from_mode(0o700)).unwrap();
    let marker = d.join("state/enabled");
    fs::write(
        &marker,
        "{\"v\":1,\"enabledAt\":1,\"enabledBy\":\"u-owner\"}\n",
    )
    .unwrap();
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();

    fs::write(
        d.join("server/index.cjs"),
        format!(
            r#"'use strict';
const fs = require('node:fs');
const ol = require({ol:?});
const hadFd = process.env.NOEVIA_OWNER_LOOP_SECRET_FD !== undefined;
const secret = ol.takeLoopSecretFromEnv(process.env);
const gate = ol.checkTurnGates({{
  env: process.env,
  dataDir: process.env.UI_DATA_DIR,
  authService: {{ db: {{ prepare: () => ({{ get: () => ({{ id: 'u-owner', role: 'admin', disabled_at: null }}) }}) }} }},
  secret,
  autoSetOff: false,
}});
const parentComm = fs.readFileSync(`/proc/${{process.ppid}}/comm`, 'utf8').trim();
const parentCmd = fs.readFileSync(`/proc/${{process.ppid}}/cmdline`, 'utf8').replace(/\0/g, ' ').trim();
fs.writeFileSync({report:?}, [
  `PARENT_COMM=${{parentComm}}`,
  `PARENT_CMD=${{parentCmd}}`,
  `HAD_FD=${{hadFd}}`,
  `SECRET_EMPTY=${{secret === ''}}`,
  `GATE_OK=${{gate.ok}}`,
  `GATE_REASON=${{gate.reason}}`,
].join('\n') + '\n');
process.on('SIGTERM', () => process.exit(0));
setInterval(() => {{}}, 1000);
"#,
            ol = root.join("core/server/owner-loop.cjs").to_str().unwrap(),
            report = d.join("node-n1.txt").to_str().unwrap(),
        ),
    )
    .unwrap();

    write_exec(
        &d.join("noevia-server"),
        &format!(
            r#"#!/usr/bin/env bash
set -u
if [ "${{1:-}}" = --features ]; then printf '%s\n' {LOOP_FEATURES}; exit 0; fi
for _ in $(seq 1 200); do [ -s "{node_report}" ] && break; sleep 0.05; done
printf 'FRONT_PARENT_COMM=%s\nFRONT_PARENT_CMD=%s\nFRONT_LOOP_FD=%s\n' "$(cat "/proc/$PPID/comm" 2>/dev/null || echo unknown)" "$(tr '\0' ' ' < "/proc/$PPID/cmdline" 2>/dev/null)" "${{NOEVIA_OWNER_LOOP_SECRET_FD-unset}}" > "{front_report}"
exit 3
"#,
            node_report = d.join("node-n1.txt").display(),
            front_report = d.join("front-n1.txt").display(),
        ),
    );

    let out = Command::new("bash")
        .arg(&sup_sh)
        .current_dir(d)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("UI_DATA_DIR", d.join("server/ui-data"))
        .env("NOEVIA_FRONT", "rust")
        .env("NOEVIA_SERVER_BIN", d.join("noevia-server"))
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "1")
        .env("NOEVIA_OWNER_LOOP_USER", "u-owner")
        .env("NOEVIA_OWNER_LOOP_STATE_DIR", d.join("state"))
        .env("CODE_HARNESS_ENDPOINT", "code-sandbox:8030")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "build/web-supervisor.sh stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let nr = fs::read_to_string(d.join("node-n1.txt")).unwrap();
    let fr = fs::read_to_string(d.join("front-n1.txt")).unwrap();
    // B2: Prove the parent of BOTH Core and front is the shell supervisor (bash + web-supervisor.sh),
    // NOT the Rust noevia-web-supervisor binary, and NO loop secret fd was delivered.
    assert!(nr.contains("PARENT_COMM=bash\n"), "{nr}");
    assert!(nr.contains("web-supervisor.sh"), "{nr}");
    assert!(fr.contains("FRONT_PARENT_COMM=bash\n"), "{fr}");
    assert!(fr.contains("web-supervisor.sh"), "{fr}");
    assert!(fr.contains("FRONT_LOOP_FD=unset\n"), "{fr}");
    assert!(nr.contains("HAD_FD=false\n"), "{nr}");
    assert!(nr.contains("SECRET_EMPTY=true\n"), "{nr}");
    assert!(nr.contains("GATE_OK=false\n"), "{nr}");
    assert!(nr.contains("GATE_REASON=secret\n"), "{nr}");

    // B2: Even with NOEVIA_RUST_SUPERVISOR=1 (which still runs the shell script in pair mode today),
    // the parent of Core and front is STILL bash/web-supervisor.sh, NOT noevia-web-supervisor, and
    // Core still refuses with reason=secret.
    let _ = fs::remove_file(d.join("node-n1.txt"));
    let _ = fs::remove_file(d.join("front-n1.txt"));
    let mut rs_flag_child = Command::new("bash")
        .arg(&sup_sh)
        .current_dir(d)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("UI_DATA_DIR", d.join("server/ui-data"))
        .env("NOEVIA_FRONT", "rust")
        .env("NOEVIA_SERVER_BIN", d.join("noevia-server"))
        .env("UI_PORT", "8021")
        .env("NOEVIA_RUST_SUPERVISOR", "1")
        .env("NOEVIA_RUST_SUPERVISOR_ACK", "1")
        .env("NOEVIA_RUST_SUPERVISOR_NODE", "1")
        .env("NOEVIA_OWNER_LOOP", "1")
        .env("NOEVIA_OWNER_LOOP_USER", "u-owner")
        .env("NOEVIA_OWNER_LOOP_STATE_DIR", d.join("state"))
        .env("CODE_HARNESS_ENDPOINT", "code-sandbox:8030")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if d.join("node-n1.txt").exists() && d.join("front-n1.txt").exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(rs_flag_child.id()).unwrap()),
        nix::sys::signal::Signal::SIGTERM,
    );
    let _ = rs_flag_child.wait();
    let nr2 = fs::read_to_string(d.join("node-n1.txt")).unwrap();
    let fr2 = fs::read_to_string(d.join("front-n1.txt")).unwrap();
    assert!(nr2.contains("PARENT_COMM=bash\n"), "{nr2}");
    assert!(nr2.contains("web-supervisor.sh"), "{nr2}");
    assert!(fr2.contains("FRONT_PARENT_COMM=bash\n"), "{fr2}");
    assert!(fr2.contains("FRONT_LOOP_FD=unset\n"), "{fr2}");
    assert!(nr2.contains("HAD_FD=false\n"), "{nr2}");
    assert!(nr2.contains("GATE_REASON=secret\n"), "{nr2}");
}

/// Issue #4205: with `NOEVIA_WEB_SUPERVISOR_RUST=1`, `build/web-supervisor.sh` execs the Rust
/// `noevia-web-supervisor` binary so BOTH Core and the front have the Rust binary (not bash) as
/// parent, the supervisor is non-dumpable, and `NOEVIA_OWNER_LOOP=1` delivers the matching loop
/// secret FD to both children (passing Core's owner-loop gate).
#[cfg(target_os = "linux")]
#[test]
fn n1_cutover_switch_execs_rust_supervisor_and_delivers_loop_secret() {
    if !have_node() {
        assert!(std::env::var_os("CI").is_none(), "node required under CI");
        return;
    }
    let root = repo_root();
    let sup_sh = root.join("build/web-supervisor.sh");
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir_all(d.join("server/ui-data")).unwrap();
    fs::create_dir_all(d.join("state")).unwrap();
    fs::set_permissions(d.join("state"), fs::Permissions::from_mode(0o700)).unwrap();
    let enabled = d.join("state/enabled");
    fs::write(
        &enabled,
        "{\"v\":1,\"enabledAt\":1,\"enabledBy\":\"u-owner\"}\n",
    )
    .unwrap();
    fs::set_permissions(&enabled, fs::Permissions::from_mode(0o600)).unwrap();

    fs::write(
        d.join("server/index.cjs"),
        format!(
            r#"'use strict';
const fs = require('node:fs');
const ol = require({ol:?});
const hadFd = process.env.NOEVIA_OWNER_LOOP_SECRET_FD !== undefined;
const secret = ol.takeLoopSecretFromEnv(process.env);
const gate = ol.checkTurnGates({{
  env: process.env,
  dataDir: process.env.UI_DATA_DIR,
  authService: {{ db: {{ prepare: () => ({{ get: () => ({{ id: 'u-owner', role: 'admin', disabled_at: null }}) }}) }} }},
  secret,
  autoSetOff: false,
}});
const pcomm = fs.readFileSync('/proc/' + process.ppid + '/comm', 'utf8').trim();
fs.writeFileSync({report:?}, [
  `PARENT_COMM=${{pcomm}}`,
  `HAD_FD=${{hadFd}}`,
  `SECRET_HEX=${{secret}}`,
  `GATE_OK=${{gate.ok}}`,
  `GATE_REASON=${{gate.reason || ''}}`,
].join('\n') + '\n');
process.on('SIGTERM', () => process.exit(0));
setInterval(() => {{}}, 1000);
"#,
            ol = root.join("core/server/owner-loop.cjs").to_str().unwrap(),
            report = d.join("node-cutover.txt").to_str().unwrap(),
        ),
    )
    .unwrap();

    write_exec(
        &d.join("noevia-server"),
        &format!(
            r#"#!/usr/bin/env bash
set -u
if [ "${{1:-}}" = --features ]; then printf '%s\n' {LOOP_FEATURES}; exit 0; fi
lsec=""
if [ -n "${{NOEVIA_OWNER_LOOP_SECRET_FD:-}}" ]; then
  IFS= read -r -u "$NOEVIA_OWNER_LOOP_SECRET_FD" lsec || true
  exec {{NOEVIA_OWNER_LOOP_SECRET_FD}}<&- 2>/dev/null || true
fi
for _ in $(seq 1 200); do [ -s "{node_report}" ] && break; sleep 0.05; done
printf 'FRONT_PARENT_COMM=%s\nFRONT_SECRET_HEX=%s\n' "$(cat "/proc/$PPID/comm" 2>/dev/null || echo unknown)" "$lsec" > "{front_report}"
exit 3
"#,
            node_report = d.join("node-cutover.txt").display(),
            front_report = d.join("front-cutover.txt").display(),
        ),
    );

    let out = Command::new("bash")
        .arg(&sup_sh)
        .current_dir(d)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("UI_DATA_DIR", d.join("server/ui-data"))
        .env("NOEVIA_FRONT", "rust")
        .env("NOEVIA_SERVER_BIN", d.join("noevia-server"))
        .env("NOEVIA_WEB_SUPERVISOR_RUST", "1")
        .env("NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE", "1")
        .env(
            "NOEVIA_WEB_SUPERVISOR_BIN",
            env!("CARGO_BIN_EXE_noevia-web-supervisor"),
        )
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "1")
        .env("NOEVIA_OWNER_LOOP_USER", "u-owner")
        .env("NOEVIA_OWNER_LOOP_STATE_DIR", d.join("state"))
        .env("CODE_HARNESS_ENDPOINT", "code-sandbox:8030")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "NOEVIA_WEB_SUPERVISOR_RUST=1 stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let nr = fs::read_to_string(d.join("node-cutover.txt")).unwrap();
    let fr = fs::read_to_string(d.join("front-cutover.txt")).unwrap();
    // /proc/<pid>/comm is 15 chars max: "noevia-web-supervisor" -> "noevia-web-supe"
    assert!(nr.contains("PARENT_COMM=noevia-web-supe\n"), "{nr}");
    assert!(fr.contains("FRONT_PARENT_COMM=noevia-web-supe\n"), "{fr}");
    assert!(nr.contains("HAD_FD=true\n"), "{nr}");
    assert!(nr.contains("GATE_OK=true\n"), "{nr}");
    let node_sec = nr
        .lines()
        .find_map(|l| l.strip_prefix("SECRET_HEX="))
        .unwrap_or("");
    let front_sec = fr
        .lines()
        .find_map(|l| l.strip_prefix("FRONT_SECRET_HEX="))
        .unwrap_or("");
    assert_eq!(node_sec.len(), 64, "{nr}");
    assert_eq!(
        node_sec, front_sec,
        "Core and front must receive identical loop secret"
    );
}
