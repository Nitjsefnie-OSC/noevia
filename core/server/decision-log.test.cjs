'use strict';
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { createDecisionLog, summarize } = require('./decision-log.cjs');

test('appends text-free lines, rotates at the bound, and never throws', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-dlog-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const log = createDecisionLog({ dir, maxBytes: 300, now: () => new Date('2026-09-22T08:00:00Z'), echo: null });
  for (let i = 0; i < 10; i++) log('route', { selected: 'smart', options: 3, margin: 0.3, ms: 500, fellBack: null });
  const current = fs.readFileSync(path.join(dir, 'system-one-decisions.jsonl'), 'utf8').trim().split('\n');
  assert.ok(fs.existsSync(path.join(dir, 'system-one-decisions.jsonl.1')), 'rotated');
  assert.ok(fs.statSync(path.join(dir, 'system-one-decisions.jsonl')).size <= 300);
  assert.deepEqual(JSON.parse(current[0]), { at: '2026-09-22T08:00:00.000Z', kind: 'route', selected: 'smart', options: 3, margin: 0.3, ms: 500, fellBack: null });
  assert.equal(fs.statSync(path.join(dir, 'system-one-decisions.jsonl')).mode & 0o777, 0o600);
  createDecisionLog({ dir: path.join(dir, 'missing', 'deeper'), echo: null })('route', {}); // unwritable: silently skipped
});

test('summary counts selections, fallbacks and margin buckets', () => {
  const s = summarize([
    JSON.stringify({ kind: 'route', selected: 'fast', margin: 0.02, fellBack: null }),
    JSON.stringify({ kind: 'route', selected: 'legacy', margin: null, fellBack: 'deadline' }),
    JSON.stringify({ kind: 'route', selected: 'code', margin: 0.5, fellBack: null }),
    JSON.stringify({ kind: 'supervise', action: 'verify', fellBack: null }), 'not json']);
  assert.deepEqual(s.route.selected, { fast: 1, legacy: 1, code: 1 });
  assert.deepEqual(s.route.fellBack, { deadline: 1 });
  assert.deepEqual(s.route.margin, { '<0.05': 1, '0.05-0.2': 0, '>=0.2': 1 });
  assert.deepEqual(s.supervise, { n: 1, action: { verify: 1 }, fellBack: {}, cause: {} });
});

// #3102: the front (noevia-server) and Core append to and rotate the same file. Writers in separate
// processes, released together right at the cap: exactly one rotation, the backup keeps every line it had,
// every record kept once as a whole line, no lock left behind.
const WORKER = `
const { createDecisionLog } = require(process.argv[1]);
const [dir, id, n, maxBytes, startAt] = process.argv.slice(2);
const log = createDecisionLog({ dir, maxBytes: Number(maxBytes), echo: null, lockWaitMs: 5000 });
while (Date.now() < Number(startAt)) { /* start together */ }
for (let i = 0; i < Number(n); i++) log('route', { w: Number(id), i, pad: 'x'.repeat(40) });
`;
const { spawn } = require('node:child_process');
const MODULE = path.join(__dirname, 'decision-log.cjs');
const LOG = 'system-one-decisions.jsonl';
const FILL = JSON.stringify({ kind: 'fill' }) + '\n';

function readRecords(dir) {
  const file = path.join(dir, LOG);
  const read = (f) => { try { return fs.readFileSync(f, 'utf8'); } catch { return ''; } };
  return { backup: read(`${file}.1`), current: read(file) };
}

function runAll(script, argsOf, n) {
  return Promise.all(Array.from({ length: n }, (_, id) => new Promise((resolve, reject) => {
    const c = spawn(process.execPath, ['-e', script, MODULE, ...argsOf(id)], { stdio: 'inherit' });
    c.on('error', reject); c.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`worker ${id} exited ${code}`))));
  })));
}

function staleLock(file, ageMs) {
  fs.writeFileSync(file, 'a writer that died', { mode: 0o600 });
  const at = (Date.now() - ageMs) / 1000; fs.utimesSync(file, at, at);
}

async function raceAtTheCap(t, { stale = false } = {}) {
  const { LOCK_STALE_MS } = require('./decision-log.cjs');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-dlog-race-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const workers = 8, each = 60;
  const lineBytes = Buffer.byteLength(JSON.stringify({ at: new Date().toISOString(), kind: 'route', w: 0, i: 10, pad: 'x'.repeat(40) }) + '\n');
  const maxBytes = Math.ceil(workers * each * lineBytes * 1.25); // every record fits the file after the one rotation
  // Pre-filled to just under the cap, so the first writes of every process race the rotation.
  const fills = Math.floor((maxBytes - 2 * lineBytes) / FILL.length);
  fs.writeFileSync(path.join(dir, LOG), FILL.repeat(fills), { mode: 0o600 });
  if (stale) staleLock(path.join(dir, `${LOG}.lock`), LOCK_STALE_MS + 5000); // every writer races to reclaim it
  const startAt = Date.now() + 400;
  await runAll(WORKER, (id) => [dir, String(id), String(each), String(maxBytes), String(startAt)], workers);
  const { backup, current } = readRecords(dir);
  assert.ok(backup.startsWith(FILL.repeat(fills)), 'rotated once; the backup kept every line it had');
  assert.ok(Buffer.byteLength(backup) <= maxBytes && Buffer.byteLength(current) <= maxBytes, 'each file within the cap');
  const seen = new Map();
  let kept = 0;
  for (const raw of (backup + current).split('\n').filter(Boolean)) {
    const e = JSON.parse(raw); // a torn or interleaved line would throw here
    if (e.kind === 'fill') { kept++; continue; }
    const key = `${e.w}:${e.i}`; seen.set(key, (seen.get(key) || 0) + 1);
  }
  assert.equal(kept, fills, 'no second rotation replaced the backup');
  for (let w = 0; w < workers; w++) for (let i = 0; i < each; i++) assert.equal(seen.get(`${w}:${i}`), 1, `record ${w}:${i} kept once`);
  assert.equal(seen.size, workers * each);
  assert.ok(!fs.existsSync(path.join(dir, `${LOG}.lock`)) && !fs.existsSync(path.join(dir, `${LOG}.lock.reap`)), 'locks released');
}

test('concurrent writers in several processes rotate once at the cap and keep every record (#3102)', (t) => raceAtTheCap(t));
test('writers racing to reclaim a stale lock still rotate once and keep every record (#3102)', (t) => raceAtTheCap(t, { stale: true }));

// Strict mutual exclusion while several processes reclaim the same stale lock at once: every holder's
// "in" is followed by its own "out" before anyone else's "in".
const HOLDER = `
const fs = require('node:fs');
const { takeLock, releaseLock } = require(process.argv[1]);
const [lock, trace, id, rounds, startAt] = process.argv.slice(2);
while (Date.now() < Number(startAt)) { /* start together */ }
for (let r = 0; r < Number(rounds); r++) {
  const held = takeLock(lock, { wait: 10000 });
  if (!held) { fs.appendFileSync(trace, 'miss ' + id + '\\n'); continue; }
  fs.appendFileSync(trace, 'in ' + id + '\\n');
  const until = Date.now() + 2; while (Date.now() < until) { /* hold it */ }
  fs.appendFileSync(trace, 'out ' + id + '\\n');
  releaseLock(held, { wait: 10000 });
}
`;

test('reclaiming a stale lock is mutually exclusive across processes (#3102 B1)', async (t) => {
  const { LOCK_STALE_MS } = require('./decision-log.cjs');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-dlog-reap-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const lock = path.join(dir, `${LOG}.lock`), workers = 6, rounds = 5;
  for (let round = 0; round < 4; round++) {
    const trace = path.join(dir, `trace-${round}`);
    staleLock(lock, LOCK_STALE_MS + 5000);
    if (round % 2) staleLock(`${lock}.reap`, LOCK_STALE_MS + 5000); // a reaper that died too
    const startAt = Date.now() + 300;
    await runAll(HOLDER, (id) => [lock, trace, String(id), String(rounds), String(startAt)], workers);
    const lines = fs.readFileSync(trace, 'utf8').trim().split('\n');
    assert.equal(lines.length, 2 * workers * rounds, `round ${round}: every take succeeded`);
    for (let i = 0; i < lines.length; i += 2) {
      const [inn, out] = [lines[i].split(' '), lines[i + 1].split(' ')];
      assert.deepEqual([inn[0], out[0], out[1]], ['in', 'out', inn[1]], `round ${round}: overlap at ${i}: ${lines.slice(i, i + 3)}`);
    }
    assert.ok(!fs.existsSync(lock) && !fs.existsSync(`${lock}.reap`), `round ${round}: released`);
  }
});

test("a holder stalled past the stale age never removes its successor's lock (#3102 B1)", (t) => {
  const { takeLock, releaseLock, LOCK_STALE_MS } = require('./decision-log.cjs');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-dlog-stall-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const lock = path.join(dir, `${LOG}.lock`);
  const first = takeLock(lock);
  assert.ok(first);
  const at = (Date.now() - LOCK_STALE_MS - 1000) / 1000; fs.utimesSync(lock, at, at); // it stalls
  const second = takeLock(lock);
  assert.ok(second, 'the stale lock was reclaimed');
  assert.notEqual(second.id, first.id);
  releaseLock(first); // the stalled holder wakes and gives back what it no longer holds
  assert.equal(fs.readFileSync(lock, 'utf8'), second.id, "the successor's lock is untouched");
  assert.equal(takeLock(lock, { wait: 20 }), null, 'and still excludes others');
  releaseLock(second);
  assert.ok(!fs.existsSync(lock) && !fs.existsSync(`${lock}.reap`));
});

test('a held lock blocks the rotation but never the line; a stale lock is broken (#3102)', (t) => {
  const { LOCK_STALE_MS } = require('./decision-log.cjs');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-dlog-lock-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const file = path.join(dir, 'system-one-decisions.jsonl'), lock = `${file}.lock`;
  fs.writeFileSync(file, 'y'.repeat(290) + '\n');
  fs.writeFileSync(lock, '1'); // another live writer holds it
  createDecisionLog({ dir, maxBytes: 300, echo: null, lockWaitMs: 20 })('route', { selected: 'fast' });
  assert.ok(!fs.existsSync(`${file}.1`), 'no rotation without the lock');
  assert.match(fs.readFileSync(file, 'utf8'), /"selected":"fast"/, 'the line is still kept');
  assert.ok(fs.existsSync(lock), "another writer's lock is left alone");
  const old = (Date.now() - LOCK_STALE_MS - 1000) / 1000; fs.utimesSync(lock, old, old); // its writer died
  createDecisionLog({ dir, maxBytes: 300, echo: null, lockWaitMs: 20 })('route', { selected: 'smart' });
  assert.ok(fs.existsSync(`${file}.1`), 'rotated once the stale lock was broken');
  assert.match(fs.readFileSync(file, 'utf8'), /"selected":"smart"/);
  assert.ok(!fs.existsSync(lock) && !fs.existsSync(`${lock}.reap`), 'released');
});

test('#2776: the rotation bound counts the bytes a line writes, not its UTF-16 length', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-dlog-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const file = path.join(dir, 'system-one-decisions.jsonl');
  const at = new Date('2026-09-22T08:00:00Z');
  const sample = JSON.stringify({ at: at.toISOString(), kind: 'route', cause: '\u00e9'.repeat(45) }) + '\n';
  assert.ok(Buffer.byteLength(sample) > sample.length, 'the line is longer in bytes than in UTF-16 units');
  // Two lines fit; a third passes the length test (2 bytes + 1 length) but not the byte bound.
  const maxBytes = 2 * Buffer.byteLength(sample) + sample.length;
  const log = createDecisionLog({ dir, maxBytes, now: () => at, echo: null });
  for (let i = 0; i < 6; i++) {
    log('route', { cause: '\u00e9'.repeat(45) });
    assert.ok(fs.statSync(file).size <= maxBytes, `the file is ${fs.statSync(file).size} bytes after record ${i + 1}, over the ${maxBytes} bound`);
  }
  assert.ok(fs.existsSync(`${file}.1`), 'rotated');
});

test('#2777: a line that holds JSON null is skipped by summarize, like a line that is not JSON', () => {
  const s = summarize(['null', JSON.stringify({ kind: 'route', selected: 'fast', margin: 0.5, fellBack: null }), '5', '"x"']);
  assert.equal(s.route.n, 1);
  assert.deepEqual(s.route.selected, { fast: 1 });
});

test('L38 F8: summarize counts the per-turn chat-path entries by path and reason, and nothing else of them', () => {
  const s = summarize([
    JSON.stringify({ kind: 'chat-path', path: 'rust' }), JSON.stringify({ kind: 'chat-path', path: 'node', diary: false, compact: false }),
    JSON.stringify({ kind: 'chat-path', path: 'deferred', reason: 'catalogue' }), JSON.stringify({ kind: 'chat-path', path: 'deferred', reason: 'catalogue' }),
  ]);
  assert.deepEqual(s.chatPath, { n: 4, path: { rust: 1, node: 1, deferred: 2 }, reason: { catalogue: 2 } });
});
