//! Owner-account loop Option (c) C1 supervisor tests (AT-3, AT-46, AT-47).
//!
//! Verifies:
//! 1. Switch validation, paired `owner-loop-cap-ed25519-v1` + `takeLoopVerifyKeyFromEnv` check,
//!    and unconditional Code spawn mode refusal under `noevia-web-supervisor` (AT-3).
//! 2. Pre-start secret watcher + AT-46 (Core half flipped to "refused": Core holds ONLY the public
//!    verifying key, ZERO bytes of the signing seed in /proc/<core_pid>/{environ,cmdline,fd,maps,mem},
//!    and refuses forged/replayed/tampered requests built from Core's readable state).
//! 3. Shell-supervisor refusal (AT-47): starting via `build/web-supervisor.sh` with `NOEVIA_OWNER_LOOP=1`
//!    scrubs all 9 `NOEVIA_OWNER_LOOP_*` env vars and delivers NO verify-key pipe, so Core refuses
//!    with `reason: "secret"`.
//! 4. Cutover switch (`NOEVIA_WEB_SUPERVISOR_RUST=1`) execs the Rust supervisor and delivers
//!    distinct `NOEVIA_OWNER_LOOP_VERIFY_KEY_FD` (Core) and `NOEVIA_OWNER_LOOP_SIGNING_KEY_FD` (front).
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
const LOOP_FEATURES: &str = "code-net-guard rust-auth client-address-header rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store store-token-fd owner-loop-cap-ed25519-v1";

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
    fs::create_dir_all(d.join("server")).unwrap();
    fs::write(
        d.join("server/owner-loop.cjs"),
        "module.exports = { takeLoopVerifyKeyFromEnv };\n",
    )
    .unwrap();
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
echo "{name} STOKENV=${{NOEVIA_PROJECT_STORE_TOKEN-unset}} STOKVAL=$stok LSIGN=${{NOEVIA_OWNER_LOOP_SIGNING_KEY-unset}} LSIGNFD=${{NOEVIA_OWNER_LOOP_SIGNING_KEY_FD-unset}} LVER=${{NOEVIA_OWNER_LOOP_VERIFY_KEY-unset}} LVERFD=${{NOEVIA_OWNER_LOOP_VERIFY_KEY_FD-unset}} LSEC=${{NOEVIA_OWNER_LOOP_SECRET-unset}} LSECFD=${{NOEVIA_OWNER_LOOP_SECRET_FD-unset}}" >> "{log}"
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
    // 1. Invalid NOEVIA_OWNER_LOOP value -> exit 2.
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

    // 2. NOEVIA_OWNER_LOOP=1 without owner-loop-cap-ed25519-v1 -> exit 2, "update the paired image".
    let w = stub_work();
    let out = rust_sup(w.path())
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "1")
        .env("STUB_FEATURES", BASE_FEATURES)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("owner-loop-cap-ed25519-v1"), "{err}");
    assert!(err.contains("update the paired image"), "{err}");
    assert!(!w.path().join("log").exists());

    // 2b. NOEVIA_OWNER_LOOP=1 with new front feature but old Core owner-loop.cjs -> exit 2.
    let w = stub_work();
    fs::write(
        w.path().join("server/owner-loop.cjs"),
        "module.exports = { takeLoopSecretFromEnv };\n",
    )
    .unwrap();
    let out = rust_sup(w.path())
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "1")
        .env("NOEVIA_OWNER_LOOP_STATE_DIR", w.path().join("loop-state"))
        .env("CODE_HARNESS_ENDPOINT", "code-sandbox:8030")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("takeLoopVerifyKeyFromEnv"), "{err}");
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

    // 4. Default-off (NOEVIA_OWNER_LOOP=0) scrubs all 9 inherited loop key/secret env vars & passes no fd.
    let w = stub_work();
    fs::write(w.path().join("die-front"), "").unwrap();
    let out = rust_sup(w.path())
        .env("UI_PORT", "8021")
        .env("NOEVIA_OWNER_LOOP", "0")
        .env("NOEVIA_OWNER_LOOP_SIGNING_KEY", "spoof-sign")
        .env("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD", "91")
        .env("NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE", "/tmp/spoof-sign")
        .env("NOEVIA_OWNER_LOOP_VERIFY_KEY", "spoof-ver")
        .env("NOEVIA_OWNER_LOOP_VERIFY_KEY_FD", "92")
        .env("NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE", "/tmp/spoof-ver")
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
        logged.contains(
            "LSIGN=unset LSIGNFD=unset LVER=unset LVERFD=unset LSEC=unset LSECFD=unset\n"
        ),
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
        fs::create_dir_all(d.join("loop-state")).unwrap();
        fs::set_permissions(d.join("loop-state"), fs::Permissions::from_mode(0o700)).unwrap();
        let marker = d.join("loop-state/enabled");
        fs::write(
            &marker,
            "{\"v\":1,\"enabledAt\":1,\"enabledBy\":\"u-owner\"}\n",
        )
        .unwrap();
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
        fs::create_dir_all(d.join("verify")).unwrap();
        fs::write(
            d.join("server/owner-loop.cjs"),
            "module.exports = { takeLoopVerifyKeyFromEnv };\n",
        )
        .unwrap();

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

        let memscan_js = d.join("memscan.cjs");
        fs::write(
            &memscan_js,
            r#"'use strict';
const fs = require('node:fs');
const pid = process.argv[2];
const outFile = process.argv[3];
const seedHex = fs.readFileSync(0, 'utf8').trim();
const seedBin = Buffer.from(seedHex, 'hex');
const scanned = [];
const hits = [];
for (const entry of ['environ', 'cmdline', 'maps']) {
  const p = `/proc/${pid}/${entry}`;
  try {
    const buf = fs.readFileSync(p);
    scanned.push(entry);
    if (buf.includes(seedHex) || buf.includes(seedBin)) hits.push(entry);
  } catch {}
}
try {
  const fds = fs.readdirSync(`/proc/${pid}/fd`);
  scanned.push('fd');
  for (const f of fds) {
    try {
      const l = fs.readlinkSync(`/proc/${pid}/fd/${f}`);
      if (l.includes(seedHex)) hits.push(`fd/${f}`);
    } catch {}
  }
} catch {}
try {
  const maps = fs.readFileSync(`/proc/${pid}/maps`, 'utf8').split('\n');
  const memFd = fs.openSync(`/proc/${pid}/mem`, 'r');
  scanned.push('mem');
  let bytesRead = 0;
  for (const line of maps) {
    const m = /^([0-9a-f]+)-([0-9a-f]+) r/.exec(line);
    if (!m || line.includes('[vvar]')) continue;
    const start = BigInt('0x' + m[1]);
    const end = BigInt('0x' + m[2]);
    let pos = start;
    while (pos < end && bytesRead < 128 * 1024 * 1024) {
      const chunkLen = Number(end - pos > 1048576n ? 1048576n : end - pos);
      const buf = Buffer.alloc(chunkLen);
      try {
        const n = fs.readSync(memFd, buf, 0, chunkLen, pos);
        if (n <= 0) break;
        bytesRead += n;
        const view = buf.subarray(0, n);
        if (view.includes(seedHex) || view.includes(seedBin)) hits.push(`mem:${pos.toString(16)}`);
        pos += BigInt(n);
      } catch { break; }
    }
  }
  fs.closeSync(memFd);
} catch {}
fs.writeFileSync(outFile, JSON.stringify({ scanned, hits }));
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
const origVerifyFd = process.env.NOEVIA_OWNER_LOOP_VERIFY_KEY_FD;
const hadSigningFd = process.env.NOEVIA_OWNER_LOOP_SIGNING_KEY_FD !== undefined;
const hadLegacyFd = process.env.NOEVIA_OWNER_LOOP_SECRET_FD !== undefined;
const startId = process.env.NOEVIA_START_ID || '';
const storeSecret = psc.takeTokenFromEnv(process.env);
const verifyKeyObj = ol.takeLoopVerifyKeyFromEnv(process.env);
const verifySpki = verifyKeyObj ? verifyKeyObj.export({{ format: 'der', type: 'spki' }}) : Buffer.alloc(0);
const verifyKeyHex = verifySpki.length >= 32 ? verifySpki.subarray(verifySpki.length - 32).toString('hex') : '';
let verifyFdClosed = false;
try {{ fs.fstatSync(Number(origVerifyFd)); }} catch (e) {{ verifyFdClosed = e && e.code === 'EBADF'; }}
const childCheck = cp.execFileSync('/usr/bin/env', ['bash', '-c', [
  'tr "\\0" "\\n" < "/proc/$PPID/environ"',
  'if [ -e "/proc/self/fd/$1" ]; then echo "CHILD_VERIFY_FD=OPEN"; else echo "CHILD_VERIFY_FD=CLOSED"; fi',
].join('\n'), '_', String(origVerifyFd)], {{ encoding: 'utf8' }});
const parentArgv0 = fs.readFileSync(`/proc/${{process.ppid}}/cmdline`, 'utf8').split('\0')[0] || '';
const parentComm = fs.readFileSync(`/proc/${{process.ppid}}/comm`, 'utf8').trim();
fs.writeFileSync(path.join(process.env.AT3_VERIFY, 'node-report.json'), JSON.stringify({{
  pid: process.pid,
  parentArgv0,
  parentComm,
  origVerifyFd: Number(origVerifyFd),
  hadSigningFd,
  hadLegacyFd,
  startId,
  storeSecret,
  verifyKeyHex,
  verifyFdClosed,
  envVerifyFdAfter: process.env.NOEVIA_OWNER_LOOP_VERIFY_KEY_FD ?? null,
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
node_vfd="$(sed -nE 's/.*"origVerifyFd":([0-9]+).*/\1/p' "$AT3_VERIFY/node-report.json")"
sup_pid="$PPID"
skfd="${{NOEVIA_OWNER_LOOP_SIGNING_KEY_FD:-}}"
sfd="${{NOEVIA_PROJECT_STORE_TOKEN_FD:-}}"
flsign=""
if [ -n "$skfd" ]; then
  IFS= read -r -u "$skfd" flsign || true
  exec {{skfd}}<&- 2>/dev/null || true
fi
fstok=""
if [ -n "$sfd" ]; then
  IFS= read -r -u "$sfd" fstok || true
  exec {{sfd}}<&- 2>/dev/null || true
fi
{{
  echo "SUP_CORE_LIMIT=$(grep '^Max core file size' "/proc/$sup_pid/limits" 2>/dev/null || echo MISSING)"
  echo "SUP_ENVIRON_READABLE=$([ -r "/proc/$sup_pid/environ" ] && head -c 1 "/proc/$sup_pid/environ" >/dev/null 2>&1 && echo YES || echo NO)"
  echo "FRONT_PARENT_ARGV0=$(tr '\0' '\n' < "/proc/$sup_pid/cmdline" 2>/dev/null | head -n 1)"
  echo "FRONT_PARENT_COMM=$(cat "/proc/$sup_pid/comm" 2>/dev/null || echo MISSING)"
  echo "FRONT_HAS_FORBIDDEN_ENV=$([ -n "${{NOEVIA_OWNER_LOOP_SIGNING_KEY+x}}" ] || [ -n "${{NOEVIA_OWNER_LOOP_VERIFY_KEY_FD+x}}" ] || [ -n "${{NOEVIA_OWNER_LOOP_SECRET+x}}" ] || [ -n "${{NOEVIA_OWNER_LOOP_SECRET_FD+x}}" ] && echo YES || echo NO)"
  echo "NODE_VFD_CLOSED=$([ -e "/proc/$node_pid/fd/$node_vfd" ] && echo OPEN || echo CLOSED)"
  echo "NODE_CORE_LIMIT=$(grep '^Max core file size' "/proc/$node_pid/limits" 2>/dev/null || echo MISSING)"
  echo "NODE_ENVIRON_READABLE=$([ -r "/proc/$node_pid/environ" ] && head -c 1 "/proc/$node_pid/environ" >/dev/null 2>&1 && echo YES || echo NO)"
}} > "$AT3_VERIFY/front-proc.txt"
printf '%s' "$flsign" | node "{memscan}" "$node_pid" "$AT3_VERIFY/core-mem-scan.json"
printf '%s\n%s\n' "$flsign" "$fstok" > "$AT3_VERIFY/front-secrets.txt"
exit 3
"#,
                memscan = memscan_js.display(),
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
        assert!(d.join("verify/watcher.ready").exists());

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
                "NOEVIA_OWNER_LOOP_SIGNING_KEY",
                "inherited-spoof-must-be-scrubbed",
            )
            .env(
                "NOEVIA_OWNER_LOOP_SECRET",
                "inherited-legacy-must-be-scrubbed",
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

        let verify_script = r#"
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const crypto = require('node:crypto');
const assert = require('node:assert/strict');
const nr = JSON.parse(fs.readFileSync(process.argv[1], 'utf8'));
const fp = fs.readFileSync(process.argv[2], 'utf8');
const [flSigningHex, fstok] = fs.readFileSync(process.argv[3], 'utf8').trim().split(/\r?\n/);
const wr = JSON.parse(fs.readFileSync(process.argv[4], 'utf8'));
const errLog = fs.readFileSync(process.argv[5], 'utf8');
const isRoot = process.argv[6] === '1';
const expectedSupBin = process.argv[7];
const memScan = JSON.parse(fs.readFileSync(process.argv[8], 'utf8'));
const olPath = process.argv[9];
const stateDir = process.argv[10];
const dataDir = process.argv[11];

assert.match(flSigningHex, /^[0-9a-f]{64}$/);
assert.match(nr.verifyKeyHex, /^[0-9a-f]{64}$/);
assert.notEqual(nr.verifyKeyHex, flSigningHex, 'Core verify key must NOT equal signing seed');
assert.equal(nr.hadSigningFd, false, 'Core must never receive NOEVIA_OWNER_LOOP_SIGNING_KEY_FD');
assert.equal(nr.hadLegacyFd, false, 'Core must never receive NOEVIA_OWNER_LOOP_SECRET_FD');
assert.equal(nr.storeSecret, fstok);
assert.equal(nr.verifyFdClosed, true);
assert.equal(nr.envVerifyFdAfter, null);

// Verify verifyKeyHex === ed25519_pubkey(flSigningHex).
const pkcs8 = Buffer.concat([
  Buffer.from('302e020100300506032b657004220420', 'hex'),
  Buffer.from(flSigningHex, 'hex'),
]);
const privKey = crypto.createPrivateKey({ key: pkcs8, format: 'der', type: 'pkcs8' });
const pubKey = crypto.createPublicKey(privKey);
const spki = pubKey.export({ format: 'der', type: 'spki' });
assert.equal(spki.subarray(spki.length - 32).toString('hex'), nr.verifyKeyHex);

// Pre-start watcher never saw signing seed or env key.
assert.ok(wr.sentinelHits >= 1);
for (const e of wr.seenEnvs) {
  assert.ok(!e.includes(flSigningHex), 'signing seed leaked into /proc/*/environ');
  assert.ok(!e.includes('NOEVIA_OWNER_LOOP_SIGNING_KEY='), 'signing key env var leaked');
  assert.ok(!e.includes('NOEVIA_OWNER_LOOP_SECRET='), 'legacy secret env var leaked');
}
for (const c of wr.seenCmds) assert.ok(!c.includes(flSigningHex));
for (const f of wr.seenFiles) assert.ok(!f.path.includes(flSigningHex) && !f.body.includes(flSigningHex));
assert.ok(!errLog.includes(flSigningHex));

assert.ok(nr.childCheck.includes('NOEVIA_TEST_SENTINEL=at3-rust-sup-sentinel'));
assert.ok(!nr.childCheck.includes(flSigningHex));
assert.ok(nr.childCheck.includes('CHILD_VERIFY_FD=CLOSED'));

// AT-46 Core memory/proc scan: ZERO bytes of signing seed anywhere in Core's readable state.
assert.deepEqual(memScan.hits, [], `signing seed found in Core /proc: ${JSON.stringify(memScan)}`);
assert.ok(memScan.scanned.includes('environ'), `expected environ scan: ${JSON.stringify(memScan)}`);

// N1: Supervisor itself is hardened (RLIMIT_CORE=0/0 and PR_SET_DUMPABLE=0).
assert.match(fp, /^SUP_CORE_LIMIT=Max core file size\s+0\s+0\s+/m, fp);
if (!isRoot) {
  assert.match(fp, /^SUP_ENVIRON_READABLE=NO$/m, fp);
}
assert.match(fp, /^FRONT_HAS_FORBIDDEN_ENV=NO$/m, fp);
assert.match(fp, /^NODE_VFD_CLOSED=CLOSED$/m, fp);
assert.equal(nr.parentArgv0, expectedSupBin);
assert.ok(nr.parentComm.startsWith('noevia-web-sup'));
assert.ok(fp.includes(`FRONT_PARENT_ARGV0=${expectedSupBin}`), fp);
assert.match(fp, /^FRONT_PARENT_COMM=noevia-web-sup/m, fp);

// Honest kernel note: Core inherits RLIMIT_CORE=0/0; PR_SET_DUMPABLE remains 1 on Node,
// which is safe because Core holds ZERO signing-secret bytes.
assert.match(fp, /^NODE_CORE_LIMIT=Max core file size\s+0\s+0\s+/m, fp);
assert.match(fp, /^NODE_ENVIRON_READABLE=YES$/m, fp);

// AT-46 end-to-end refusal check: every turn forged from Core's readable state (pk, startId,
// observed valid cap, tampered body, expired window, wrong startId) is refused!
(async () => {
  const ol = require(olPath);
  const handler = ol.createOwnerLoopRoute({
    verifyKey: pubKey,
    startId: nr.startId,
    env: {
      NOEVIA_OWNER_LOOP: '1',
      NOEVIA_OWNER_LOOP_USER: 'u-owner',
      NOEVIA_OWNER_LOOP_STATE_DIR: stateDir,
      CODE_HARNESS_ENDPOINT: 'code-sandbox:8030',
    },
    dataDir,
    authService: { db: { prepare: () => ({ get: () => ({ id: 'u-owner', role: 'admin', disabled_at: null }) }) } },
  });
  const srv = http.createServer(async (req, res) => { await handler(req, res); });
  await new Promise((r) => srv.listen(0, '127.0.0.1', r));
  const { port } = srv.address();
  const post = (headers, bodyStr) => new Promise((resolve, reject) => {
    const req = http.request({
      host: '127.0.0.1', port, method: 'POST', path: ol.PATH,
      headers: { Host: `127.0.0.1:${port}`, 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(bodyStr), ...headers },
    }, (res) => {
      let d = '';
      res.on('data', (c) => d += c);
      res.on('end', () => resolve({ status: res.statusCode, json: JSON.parse(d) }));
    });
    req.on('error', reject);
    req.end(bodyStr);
  });
  const bodyStr = JSON.stringify({ v: 1, run: 'at46-1', phase: 'private', prompt: 'hi', model: 'm1' });
  const now = Date.now();
  const makeCap = (sid, bStr, iat = now, exp = now + 30000) => {
    const jti = crypto.randomBytes(16).toString('hex');
    const sha = crypto.createHash('sha256').update(bStr).digest('hex');
    const msg = Buffer.from([ol.CAP_DOMAIN, sid, 'POST', ol.PATH, iat, exp, jti, sha].join('\n'));
    return `v1.${iat}.${exp}.${jti}.${sha}.${crypto.sign(null, msg, privKey).toString('hex')}`;
  };
  assert.equal((await post({ [ol.CAP_HEADER]: nr.verifyKeyHex }, bodyStr)).status, 404);
  assert.equal((await post({ [ol.CAP_HEADER]: makeCap(nr.startId, bodyStr, now - 40000, now - 1000) }, bodyStr)).status, 404);
  assert.equal((await post({ [ol.CAP_HEADER]: makeCap('f'.repeat(32), bodyStr) }, bodyStr)).status, 404);
  const validCap = makeCap(nr.startId, bodyStr);
  assert.equal((await post({ [ol.CAP_HEADER]: validCap }, bodyStr)).status, 501);
  const rep = await post({ [ol.CAP_HEADER]: validCap }, bodyStr);
  assert.equal(rep.status, 403);
  assert.equal(rep.json.reason, 'secret');
  assert.equal(ol.checkStickyOff(stateDir).reason, 'secret');
  fs.unlinkSync(path.join(stateDir, 'off'));
  const tam = await post({ [ol.CAP_HEADER]: makeCap(nr.startId, bodyStr) }, bodyStr.replace('hi', 'hj'));
  assert.equal(tam.status, 403);
  assert.equal(tam.json.reason, 'secret');
  assert.equal(ol.checkStickyOff(stateDir).reason, 'secret');
  srv.close();
})().catch((e) => { console.error(e); process.exit(1); });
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
            .arg(d.join("verify/core-mem-scan.json"))
            .arg(root.join("core/server/owner-loop.cjs"))
            .arg(d.join("loop-state"))
            .arg(d.join("data"))
            .output()
            .unwrap();
        assert!(
            verify_out.status.success(),
            "AT-3/AT-46 verification failed:\n{}",
            String::from_utf8_lossy(&verify_out.stderr)
        );
    }
}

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
        d.join("server/owner-loop.cjs"),
        "module.exports = { takeLoopVerifyKeyFromEnv };\n",
    )
    .unwrap();

    fs::write(
        d.join("server/index.cjs"),
        format!(
            r#"'use strict';
const fs = require('node:fs');
const ol = require({ol:?});
const hadVerifyFd = process.env.NOEVIA_OWNER_LOOP_VERIFY_KEY_FD !== undefined;
const hadSigningFd = process.env.NOEVIA_OWNER_LOOP_SIGNING_KEY_FD !== undefined;
const hadLegacyFd = process.env.NOEVIA_OWNER_LOOP_SECRET_FD !== undefined;
const verifyKey = ol.takeLoopVerifyKeyFromEnv(process.env);
const gate = ol.checkTurnGates({{
  env: process.env,
  dataDir: process.env.UI_DATA_DIR,
  authService: {{ db: {{ prepare: () => ({{ get: () => ({{ id: 'u-owner', role: 'admin', disabled_at: null }}) }}) }} }},
  verifyKey,
  autoSetOff: false,
}});
const parentComm = fs.readFileSync(`/proc/${{process.ppid}}/comm`, 'utf8').trim();
const parentCmd = fs.readFileSync(`/proc/${{process.ppid}}/cmdline`, 'utf8').replace(/\0/g, ' ').trim();
fs.writeFileSync({report:?}, [
  `PARENT_COMM=${{parentComm}}`,
  `PARENT_CMD=${{parentCmd}}`,
  `HAD_ANY_FD=${{hadVerifyFd || hadSigningFd || hadLegacyFd}}`,
  `KEY_NULL=${{verifyKey === null}}`,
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
printf 'FRONT_PARENT_COMM=%s\nFRONT_PARENT_CMD=%s\nFRONT_SIGN_FD=%s\nFRONT_VER_FD=%s\nFRONT_SEC_FD=%s\n' \
  "$(cat "/proc/$PPID/comm" 2>/dev/null || echo unknown)" \
  "$(tr '\0' ' ' < "/proc/$PPID/cmdline" 2>/dev/null)" \
  "${{NOEVIA_OWNER_LOOP_SIGNING_KEY_FD-unset}}" \
  "${{NOEVIA_OWNER_LOOP_VERIFY_KEY_FD-unset}}" \
  "${{NOEVIA_OWNER_LOOP_SECRET_FD-unset}}" > "{front_report}"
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
        .env("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD", "91")
        .env("NOEVIA_OWNER_LOOP_VERIFY_KEY_FD", "92")
        .env("NOEVIA_OWNER_LOOP_SECRET_FD", "93")
        .env("CODE_HARNESS_ENDPOINT", "code-sandbox:8030")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let nr = fs::read_to_string(d.join("node-n1.txt")).unwrap();
    let fr = fs::read_to_string(d.join("front-n1.txt")).unwrap();
    assert!(nr.contains("PARENT_COMM=bash\n"), "{nr}");
    assert!(nr.contains("web-supervisor.sh"), "{nr}");
    assert!(fr.contains("FRONT_PARENT_COMM=bash\n"), "{fr}");
    assert!(fr.contains("FRONT_SIGN_FD=unset\n"), "{fr}");
    assert!(fr.contains("FRONT_VER_FD=unset\n"), "{fr}");
    assert!(fr.contains("FRONT_SEC_FD=unset\n"), "{fr}");
    assert!(nr.contains("HAD_ANY_FD=false\n"), "{nr}");
    assert!(nr.contains("KEY_NULL=true\n"), "{nr}");
    assert!(nr.contains("GATE_OK=false\n"), "{nr}");
    assert!(nr.contains("GATE_REASON=secret\n"), "{nr}");
}

#[cfg(target_os = "linux")]
#[test]
fn n1_cutover_switch_execs_rust_supervisor_and_delivers_loop_keypair() {
    if !have_node() {
        assert!(
            std::env::var_os("CI").is_none(),
            "cutover N1 test requires real node on PATH under CI"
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
    let enabled = d.join("state/enabled");
    fs::write(
        &enabled,
        "{\"v\":1,\"enabledAt\":1,\"enabledBy\":\"u-owner\"}\n",
    )
    .unwrap();
    fs::set_permissions(&enabled, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(
        d.join("server/owner-loop.cjs"),
        "module.exports = { takeLoopVerifyKeyFromEnv };\n",
    )
    .unwrap();

    fs::write(
        d.join("server/index.cjs"),
        format!(
            r#"'use strict';
const fs = require('node:fs');
const ol = require({ol:?});
const hadVerifyFd = process.env.NOEVIA_OWNER_LOOP_VERIFY_KEY_FD !== undefined;
const hadSigningFd = process.env.NOEVIA_OWNER_LOOP_SIGNING_KEY_FD !== undefined;
const hadLegacyFd = process.env.NOEVIA_OWNER_LOOP_SECRET_FD !== undefined;
const verifyKey = ol.takeLoopVerifyKeyFromEnv(process.env);
const spki = verifyKey ? verifyKey.export({{ format: 'der', type: 'spki' }}) : Buffer.alloc(0);
const verifyHex = spki.length >= 32 ? spki.subarray(spki.length - 32).toString('hex') : '';
const gate = ol.checkTurnGates({{
  env: process.env,
  dataDir: process.env.UI_DATA_DIR,
  authService: {{ db: {{ prepare: () => ({{ get: () => ({{ id: 'u-owner', role: 'admin', disabled_at: null }}) }}) }} }},
  verifyKey,
  autoSetOff: false,
}});
const pcomm = fs.readFileSync('/proc/' + process.ppid + '/comm', 'utf8').trim();
fs.writeFileSync({report:?}, [
  `PARENT_COMM=${{pcomm}}`,
  `HAD_VERIFY_FD=${{hadVerifyFd}}`,
  `HAD_SIGNING_FD=${{hadSigningFd}}`,
  `HAD_LEGACY_FD=${{hadLegacyFd}}`,
  `VERIFY_HEX=${{verifyHex}}`,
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
lseed=""
if [ -n "${{NOEVIA_OWNER_LOOP_SIGNING_KEY_FD:-}}" ]; then
  IFS= read -r -u "$NOEVIA_OWNER_LOOP_SIGNING_KEY_FD" lseed || true
  exec {{NOEVIA_OWNER_LOOP_SIGNING_KEY_FD}}<&- 2>/dev/null || true
fi
for _ in $(seq 1 200); do [ -s "{node_report}" ] && break; sleep 0.05; done
printf 'FRONT_PARENT_COMM=%s\nFRONT_SEED_HEX=%s\nFRONT_HAD_VER_FD=%s\nFRONT_HAD_SEC_FD=%s\n' \
  "$(cat "/proc/$PPID/comm" 2>/dev/null || echo unknown)" \
  "$lseed" \
  "${{NOEVIA_OWNER_LOOP_VERIFY_KEY_FD-unset}}" \
  "${{NOEVIA_OWNER_LOOP_SECRET_FD-unset}}" > "{front_report}"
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
        "stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let nr = fs::read_to_string(d.join("node-cutover.txt")).unwrap();
    let fr = fs::read_to_string(d.join("front-cutover.txt")).unwrap();
    assert!(nr.contains("PARENT_COMM=noevia-web-supe\n"), "{nr}");
    assert!(fr.contains("FRONT_PARENT_COMM=noevia-web-supe\n"), "{fr}");
    assert!(nr.contains("HAD_VERIFY_FD=true\n"), "{nr}");
    assert!(nr.contains("HAD_SIGNING_FD=false\n"), "{nr}");
    assert!(nr.contains("HAD_LEGACY_FD=false\n"), "{nr}");
    assert!(nr.contains("GATE_OK=true\n"), "{nr}");
    assert!(fr.contains("FRONT_HAD_VER_FD=unset\n"), "{fr}");
    assert!(fr.contains("FRONT_HAD_SEC_FD=unset\n"), "{fr}");

    let node_ver = nr
        .lines()
        .find_map(|l| l.strip_prefix("VERIFY_HEX="))
        .unwrap_or("");
    let front_seed = fr
        .lines()
        .find_map(|l| l.strip_prefix("FRONT_SEED_HEX="))
        .unwrap_or("");
    assert_eq!(node_ver.len(), 64, "{nr}");
    assert_eq!(front_seed.len(), 64, "{fr}");
    assert_ne!(
        node_ver, front_seed,
        "Core and front must receive asymmetric keys"
    );

    let check_match = Command::new("node")
        .arg("-e")
        .arg(
            r#"
const crypto = require('node:crypto');
const assert = require('node:assert/strict');
const [seedHex, pubHex] = process.argv.slice(1);
const priv = crypto.createPrivateKey({
  key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), Buffer.from(seedHex, 'hex')]),
  format: 'der', type: 'pkcs8',
});
const spki = crypto.createPublicKey(priv).export({ format: 'der', type: 'spki' });
assert.equal(spki.subarray(spki.length - 32).toString('hex'), pubHex);
"#,
        )
        .arg(front_seed)
        .arg(node_ver)
        .output()
        .unwrap();
    assert!(
        check_match.status.success(),
        "pubkey mismatch: {}",
        String::from_utf8_lossy(&check_match.stderr)
    );
}
