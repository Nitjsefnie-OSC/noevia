#!/usr/bin/env node
// Run browser QA page rooms side by side with bounded concurrency, machine-wide collision-free port blocks,
// per-room timeouts, and strict process-group reaping so a failing or hung room never leaves orphan processes.
//
// Usage:
//   node scripts/run-page-rooms.cjs [--jobs N] [--timeout S] [--qa-dir DIR] [--keep-shots] [--] <room...>
//
// Output stays drop-in compatible with release-prep checks:
//   <room> rc=<rc> pass <p> fail <f> [duration_s=<s>]
//   rooms <N>
//   PAGE_ROOMS_TOTAL rooms=<ran>/<expected> pass=<p> fail=<f> failed_rooms=<nf> jobs=<j> duration_s=<s>
//
// Way back: pass --jobs 1 (or PAGE_ROOMS_JOBS=1) to run serially one room at a time.
'use strict';

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takeBlock } = require('../qa/ports.cjs');

const WEB_ROOT = path.resolve(__dirname, '..');
const ROOM_NAME_RE = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const PASS_RE = /^\s*(PASS|ok)\b/;
const FAIL_RE = /^\s*(FAIL|not ok)\b/;
const DIAG_RE = /^\s*(FAIL\b|not ok\b)|Error/;

// Heaviest rooms start first when running side by side so the longest room does not stick out at the tail.
const HEAVY_ORDER = [
  'v2-novie-tab',
  'v2-code-tab',
  'v2-overlays-l47',
  'v2-connect-gmail',
  'v2-waiting',
  'v2-diary-talk',
  'v2-novie-home',
  'v2-approval-card',
  'v2-low-view',
  'v2-phone-send-tap',
  'v2-appearance-page',
];

function parsePositiveInt(raw, name, min, max) {
  const n = Number(raw);
  if (!Number.isInteger(n) || n < min || n > max) {
    throw new Error(`${name} must be an integer between ${min} and ${max} (got "${raw}")`);
  }
  return n;
}

function normalizeRoomName(raw) {
  const cleaned = String(raw || '').trim().replace(/^qa\//, '').replace(/\.cjs$/, '');
  if (!ROOM_NAME_RE.test(cleaned)) {
    throw new Error(`invalid room name "${raw}"`);
  }
  return cleaned;
}

function parseArgs(argv, env = process.env) {
  let jobs = parsePositiveInt(env.PAGE_ROOMS_JOBS || '4', 'PAGE_ROOMS_JOBS', 1, 12);
  let timeoutS = parsePositiveInt(env.PAGE_ROOMS_TIMEOUT_S || '900', 'PAGE_ROOMS_TIMEOUT_S', 5, 3600);
  let qaDir = path.join(WEB_ROOT, 'qa');
  let keepShots = false;
  const rooms = [];
  let restOnly = false;

  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (!restOnly && a === '--') { restOnly = true; continue; }
    if (!restOnly && a === '--jobs') { jobs = parsePositiveInt(argv[++i], '--jobs', 1, 12); continue; }
    if (!restOnly && a.startsWith('--jobs=')) { jobs = parsePositiveInt(a.slice(7), '--jobs', 1, 12); continue; }
    if (!restOnly && a === '--timeout') { timeoutS = parsePositiveInt(argv[++i], '--timeout', 5, 3600); continue; }
    if (!restOnly && a.startsWith('--timeout=')) { timeoutS = parsePositiveInt(a.slice(10), '--timeout', 5, 3600); continue; }
    if (!restOnly && a === '--qa-dir') {
      const val = argv[++i];
      if (!val || val.startsWith('-')) throw new Error('--qa-dir requires a directory path');
      qaDir = path.resolve(val);
      continue;
    }
    if (!restOnly && a.startsWith('--qa-dir=')) {
      const val = a.slice(9);
      if (!val) throw new Error('--qa-dir requires a directory path');
      qaDir = path.resolve(val);
      continue;
    }
    if (!restOnly && a === '--keep-shots') { keepShots = true; continue; }
    if (!restOnly && (a === '-h' || a === '--help')) {
      return { help: true, jobs, timeoutS, qaDir, keepShots, rooms: [] };
    }
    if (!restOnly && a.startsWith('-')) throw new Error(`unknown option "${a}"`);
    rooms.push(normalizeRoomName(a));
  }

  const deduped = [...new Set(rooms)];
  return { help: false, jobs, timeoutS, qaDir, keepShots, rooms: deduped };
}

function orderRooms(rooms) {
  const rank = new Map(HEAVY_ORDER.map((name, idx) => [name, idx]));
  return rooms
    .map((name, idx) => ({ name, idx, prio: rank.has(name) ? rank.get(name) : HEAVY_ORDER.length + idx }))
    .sort((a, b) => a.prio - b.prio)
    .map((x) => x.name);
}

function countOutput(text) {
  let pass = 0;
  let fail = 0;
  const diags = [];
  for (const line of String(text || '').split('\n')) {
    if (PASS_RE.test(line)) pass++;
    if (FAIL_RE.test(line)) fail++;
    if (diags.length < 8 && DIAG_RE.test(line)) diags.push(line.slice(0, 240));
  }
  return { pass, fail, diags };
}

function reapGroup(pid) {
  if (!pid || pid <= 0) return;
  try { process.kill(-pid, 'SIGKILL'); } catch { /* already gone */ }
}

async function runRooms(opts) {
  const { rooms, jobs, timeoutS, qaDir, keepShots, webRoot = WEB_ROOT, env = process.env, log = console.log } = opts;
  if (!rooms.length) throw new Error('at least one room name is required');

  for (const r of rooms) {
    const p = path.join(qaDir, `${r}.cjs`);
    if (!fs.existsSync(p)) throw new Error(`room script not found: ${p}`);
  }

  const workRoot = fs.mkdtempSync(path.join(env.TMPDIR || os.tmpdir(), 'noevia-page-rooms-'));
  const livePids = new Set();
  const heldBlocks = new Set();

  const cleanupAll = () => {
    for (const pid of livePids) reapGroup(pid);
    livePids.clear();
    for (const b of heldBlocks) { try { b.release(); } catch { /* ignore */ } }
    heldBlocks.clear();
    if (!keepShots) {
      try { fs.rmSync(workRoot, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }); } catch { /* ignore */ }
    }
  };

  const onSig = (code) => () => { cleanupAll(); process.exit(code); };
  const sigHandlers = [['SIGTERM', 143], ['SIGINT', 130], ['SIGHUP', 129]].map(([sig, code]) => {
    const fn = onSig(code);
    process.on(sig, fn);
    return [sig, fn];
  });
  process.on('exit', cleanupAll);

  const runOne = (room) => new Promise((resolve) => {
    const scriptPath = path.join(qaDir, `${room}.cjs`);
    const roomDir = path.join(workRoot, room);
    const shotsDir = path.join(roomDir, 'shots');
    const tmpDir = path.join(roomDir, 'tmp');
    fs.mkdirSync(shotsDir, { recursive: true });
    fs.mkdirSync(tmpDir, { recursive: true });

    let block;
    try {
      block = takeBlock();
      heldBlocks.add(block);
    } catch (e) {
      resolve({
        room, rc: 1, pass: 0, fail: 1, ok: false, timedOut: false,
        durationS: 0, diags: [`Error: port block allocation failed: ${e.message}`],
      });
      return;
    }

    const t0 = Date.now();
    const child = spawn(process.execPath, [scriptPath], {
      cwd: webRoot,
      detached: true,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: {
        ...env,
        QA_PORT: String(block.first),
        QA_SHOTS: shotsDir,
        QA_SCREENSHOTS: shotsDir,
        QA_SCREENSHOT: shotsDir,
        QA_OUT: shotsDir,
        TMPDIR: tmpDir,
      },
    });
    if (child.pid) livePids.add(child.pid);

    // Count PASS/FAIL and diagnostics incrementally as chunks stream in so noisy output can never
    // drop a FAIL / not ok line via buffer truncation.
    let passCount = 0;
    let failCount = 0;
    const diags = [];
    const processLine = (line) => {
      if (PASS_RE.test(line)) passCount++;
      if (FAIL_RE.test(line)) failCount++;
      if (diags.length < 8 && DIAG_RE.test(line)) diags.push(line.slice(0, 240));
    };
    const makeLineAccumulator = () => {
      let partial = '';
      return {
        push(chunk) {
          const text = partial + String(chunk);
          const parts = text.split('\n');
          partial = parts.pop();
          for (const line of parts) processLine(line);
        },
        flush() {
          if (partial) { processLine(partial); partial = ''; }
        },
      };
    };
    const outAcc = makeLineAccumulator();
    const errAcc = makeLineAccumulator();
    child.stdout.on('data', (c) => outAcc.push(c));
    child.stderr.on('data', (c) => errAcc.push(c));

    let timedOut = false;
    let settled = false;
    const timer = setTimeout(() => {
      timedOut = true;
      reapGroup(child.pid);
    }, timeoutS * 1000);

    const finish = (code, signal) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      reapGroup(child.pid);
      outAcc.flush();
      errAcc.flush();
      if (child.pid) livePids.delete(child.pid);
      try { block.release(); } catch { /* ignore */ }
      heldBlocks.delete(block);

      const durationS = (Date.now() - t0) / 1000;
      const pass = passCount;
      const fail = failCount;
      let rc;
      if (timedOut) rc = 124;
      else if (signal) rc = 128;
      else rc = typeof code === 'number' ? code : 1;

      if (timedOut) diags.unshift(`Error: ${room} timed out after ${timeoutS}s`);
      else if (signal) diags.unshift(`Error: ${room} killed by signal ${signal}`);
      else if (rc === 0 && pass === 0) diags.unshift(`Error: ${room} exited 0 with 0 PASS lines`);

      const ok = rc === 0 && pass > 0 && fail === 0;
      if (!ok && rc === 0) rc = 1;

      if (ok && !keepShots) {
        try { fs.rmSync(roomDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }); } catch { /* ignore */ }
      }
      resolve({ room, rc, pass, fail, ok, timedOut, durationS, diags });
    };

    child.on('error', (err) => {
      errAcc.push(`\nError: spawn failed: ${err.message}\n`);
      finish(1, null);
    });
    child.on('close', finish);
  });

  const tStart = Date.now();
  const queue = orderRooms(rooms);
  const results = [];
  const workerCount = Math.min(jobs, queue.length);

  try {
    await Promise.all(Array.from({ length: workerCount }, async () => {
      while (queue.length > 0) {
        const room = queue.shift();
        const r = await runOne(room);
        results.push(r);
        // Format matches web-run.sh check: `^v2-[a-z0-9-]+ rc=0 pass [1-9][0-9]* fail 0$`
        log(`${r.room} rc=${r.rc} pass ${r.pass} fail ${r.fail}`);
        if (!r.ok) {
          for (const d of r.diags.slice(0, 8)) log(d);
        }
      }
    }));
  } finally {
    process.removeListener('exit', cleanupAll);
    for (const [sig, fn] of sigHandlers) process.removeListener(sig, fn);
    cleanupAll();
  }

  const totalDurationS = (Date.now() - tStart) / 1000;
  const totalPass = results.reduce((s, r) => s + r.pass, 0);
  const totalFail = results.reduce((s, r) => s + r.fail, 0);
  const failedRooms = results.filter((r) => !r.ok);
  const allAccounted = results.length === rooms.length;

  if (keepShots) log(`PAGE_ROOMS_SHOTS dir=${workRoot}`);
  log(`rooms ${results.length}`);
  log(
    `PAGE_ROOMS_TOTAL rooms=${results.length}/${rooms.length} pass=${totalPass} fail=${totalFail} ` +
    `failed_rooms=${failedRooms.length} jobs=${workerCount} duration_s=${totalDurationS.toFixed(2)}`
  );

  return {
    ok: allAccounted && failedRooms.length === 0,
    results,
    totalPass,
    totalFail,
    failedRooms,
    totalDurationS,
    workerCount,
  };
}

if (require.main === module) {
  (async () => {
    let parsed;
    try {
      parsed = parseArgs(process.argv.slice(2), process.env);
    } catch (e) {
      console.error(`run-page-rooms: ${e.message}`);
      process.exit(2);
    }
    if (parsed.help) {
      console.log('Usage: node scripts/run-page-rooms.cjs [--jobs N] [--timeout S] [--qa-dir DIR] [--keep-shots] [--] <room...>');
      process.exit(0);
    }
    try {
      const summary = await runRooms(parsed);
      process.exit(summary.ok ? 0 : 1);
    } catch (e) {
      console.error(`run-page-rooms: ${e.message}`);
      process.exit(2);
    }
  })();
}

module.exports = { parseArgs, orderRooms, countOutput, runRooms };
