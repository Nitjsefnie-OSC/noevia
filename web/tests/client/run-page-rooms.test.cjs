'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { parseArgs, orderRooms, countOutput, runRooms } = require('../../scripts/run-page-rooms.cjs');

const RUNNER = path.resolve(__dirname, '../../scripts/run-page-rooms.cjs');

function makeTempQa(scripts) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-run-rooms-test-'));
  for (const [name, code] of Object.entries(scripts)) {
    fs.writeFileSync(path.join(dir, `${name}.cjs`), code, 'utf8');
  }
  return dir;
}

test('parseArgs validates flags, defaults, and room names', () => {
  const p = parseArgs(['--jobs=6', '--timeout', '120', 'qa/v2-code-tab.cjs', 'v2-waiting', 'v2-code-tab'], {});
  assert.equal(p.jobs, 6);
  assert.equal(p.timeoutS, 120);
  assert.deepEqual(p.rooms, ['v2-code-tab', 'v2-waiting']);
  assert.throws(() => parseArgs(['--jobs=0', 'v2-a'], {}), /PAGE_ROOMS_JOBS|--jobs/);
  assert.throws(() => parseArgs(['--qa-dir'], {}), /--qa-dir requires/);
  assert.throws(() => parseArgs(['../escape'], {}), /invalid room name/);
});

test('orderRooms places heavy rooms first while preserving relative order', () => {
  const out = orderRooms(['v2-small-a', 'v2-code-tab', 'v2-small-b', 'v2-novie-tab']);
  assert.deepEqual(out, ['v2-novie-tab', 'v2-code-tab', 'v2-small-a', 'v2-small-b']);
});

test('countOutput counts PASS/ok and FAIL/not ok lines like release checks', () => {
  const c = countOutput('PASS: one\n  ok 2 - two\nFAIL: bad\n  not ok 3 - worse\nplain\n');
  assert.equal(c.pass, 2);
  assert.equal(c.fail, 2);
  assert.equal(c.diags.length, 2);
});

test('runs rooms side by side with distinct QA_PORT values and faster than serial', async () => {
  const portFile = path.join(os.tmpdir(), `noevia-ports-${process.pid}-${Date.now()}.txt`);
  const script = `
const fs = require('node:fs');
fs.appendFileSync(${JSON.stringify(portFile)}, process.env.QA_PORT + '\\n');
setTimeout(() => {
  console.log('PASS: check 1');
  console.log('PASS: check 2');
}, 250);
`;
  const qaDir = makeTempQa({ 'v2-r1': script, 'v2-r2': script, 'v2-r3': script, 'v2-r4': script });
  try {
    const lines = [];
    const parallel = await runRooms({
      rooms: ['v2-r1', 'v2-r2', 'v2-r3', 'v2-r4'],
      jobs: 4,
      timeoutS: 30,
      qaDir,
      keepShots: false,
      log: (l) => lines.push(l),
    });
    assert.equal(parallel.ok, true);
    assert.equal(parallel.totalPass, 8);
    assert.equal(parallel.totalFail, 0);

    const ports = fs.readFileSync(portFile, 'utf8').trim().split('\n');
    assert.equal(ports.length, 4);
    assert.equal(new Set(ports).size, 4, `expected 4 unique ports, got ${ports.join(',')}`);

    // Output lines match release-prep/web-run.sh check regex.
    const matched = lines.filter((l) => /^v2-[a-z0-9-]+ rc=0 pass [1-9][0-9]* fail 0$/.test(l));
    assert.equal(matched.length, 4);
    assert.ok(lines.includes('rooms 4'));

    // Way back: --jobs=1 runs serially and still passes identically.
    const serial = await runRooms({
      rooms: ['v2-r1', 'v2-r2', 'v2-r3', 'v2-r4'],
      jobs: 1,
      timeoutS: 30,
      qaDir,
      keepShots: false,
      log: () => {},
    });
    assert.equal(serial.ok, true);
    assert.equal(serial.totalPass, 8);
    assert.ok(serial.totalDurationS >= 0.9, `expected serial >=0.9s, got ${serial.totalDurationS}s`);
    assert.ok(
      parallel.totalDurationS < serial.totalDurationS * 0.75,
      `expected parallel (${parallel.totalDurationS.toFixed(2)}s) < 75% of serial (${serial.totalDurationS.toFixed(2)}s)`
    );
  } finally {
    fs.rmSync(qaDir, { recursive: true, force: true });
    fs.rmSync(portFile, { force: true });
  }
});

test('catches planted FAIL line even if script exits 0, and catches 0-PASS script', () => {
  const qaDir = makeTempQa({
    'v2-good': `console.log('PASS: ok');`,
    'v2-bad': `console.log('PASS: first'); console.log('FAIL: planted fault'); process.exit(0);`,
    'v2-empty': `console.log('nothing checked'); process.exit(0);`,
  });
  try {
    const rBad = spawnSync(process.execPath, [RUNNER, '--jobs=2', '--qa-dir', qaDir, 'v2-good', 'v2-bad'], { encoding: 'utf8' });
    assert.equal(rBad.status, 1, `expected exit 1 on planted FAIL, stdout=${rBad.stdout}`);
    assert.match(rBad.stdout, /v2-bad rc=1 pass 1 fail 1/);
    assert.match(rBad.stdout, /FAIL: planted fault/);

    const rEmpty = spawnSync(process.execPath, [RUNNER, '--jobs=2', '--qa-dir', qaDir, 'v2-good', 'v2-empty'], { encoding: 'utf8' });
    assert.equal(rEmpty.status, 1, `expected exit 1 on 0-pass room, stdout=${rEmpty.stdout}`);
    assert.match(rEmpty.stdout, /v2-empty rc=1 pass 0 fail 0/);
  } finally {
    fs.rmSync(qaDir, { recursive: true, force: true });
  }
});

test('catches FAIL line buried in >600 KB of noisy output on exit 0', () => {
  const qaDir = makeTempQa({
    'v2-noisy': `
const pad = 'x'.repeat(200) + '\\n';
for (let i = 0; i < 1500; i++) process.stdout.write(pad);
console.log('PASS: before');
console.log('FAIL: buried middle failure');
for (let i = 0; i < 1600; i++) process.stdout.write(pad);
process.exitCode = 0;
`,
  });
  try {
    const r = spawnSync(process.execPath, [RUNNER, '--jobs=1', '--qa-dir', qaDir, 'v2-noisy'], { encoding: 'utf8' });
    assert.equal(r.status, 1, `expected exit 1 on buried FAIL, stdout=${r.stdout}`);
    assert.match(r.stdout, /v2-noisy rc=1 pass 1 fail 1/);
    assert.match(r.stdout, /FAIL: buried middle failure/);
  } finally {
    fs.rmSync(qaDir, { recursive: true, force: true });
  }
});

test('timeout kills hung room AND reaps its spawned child process group', () => {
  const pidFile = path.join(os.tmpdir(), `noevia-grandchild-${process.pid}-${Date.now()}.pid`);
  const qaDir = makeTempQa({
    'v2-hang': `
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore' });
fs.writeFileSync(${JSON.stringify(pidFile)}, String(child.pid));
setInterval(() => {}, 1000);
`,
  });
  try {
    const r = spawnSync(process.execPath, [RUNNER, '--jobs=1', '--timeout=5', '--qa-dir', qaDir, 'v2-hang'], { encoding: 'utf8' });
    assert.equal(r.status, 1, `expected timeout failure, stdout=${r.stdout}`);
    assert.match(r.stdout, /v2-hang rc=124 pass 0 fail 0/);
    const grandchildPid = Number(fs.readFileSync(pidFile, 'utf8').trim());
    assert.ok(grandchildPid > 0);
    // Killed is not yet cleared away: the system may still know the number for a moment.
    let alive = true;
    for (const end = Date.now() + 2000; alive && Date.now() < end;) { try { process.kill(grandchildPid, 0); spawnSync(process.execPath, ['-e', '0']); } catch { alive = false; } }
    assert.equal(alive, false, `grandchild process ${grandchildPid} leaked after timeout`);
  } finally {
    try {
      const pid = Number(fs.readFileSync(pidFile, 'utf8').trim());
      if (pid > 0) process.kill(pid, 'SIGKILL');
    } catch { /* ignore */ }
    fs.rmSync(qaDir, { recursive: true, force: true });
    fs.rmSync(pidFile, { force: true });
  }
});
