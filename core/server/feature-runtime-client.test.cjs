// Historical Node registry fixture; runtime clients are covered by native-machines-client tests.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const Database = require('better-sqlite3');
const { createRustAuthGuard } = require('./rust-auth.cjs');
const { createStore } = require('./feature-setting-source.cjs');
const { createDecisionSettings } = require('./decision-settings.cjs');
const { createInferenceMachines } = require('../tests/reference/inference-machines.node.cjs');
const { createContextCollector, createFeatureRuntime } = require('./feature-runtime.cjs');
const { createClient } = require('./project-store-client.cjs');
const START = '1'.repeat(32), INC = '2'.repeat(32), NEXT = '3'.repeat(32);
const facts = () => ({ env: Array(26).fill(null), restart: [false, true], browser: 'playwright', code: false, trustProxy: true });
function deferred() { let resolve; const promise = new Promise(r => { resolve = r; }); return { promise, resolve }; }
function fixture(t, behavior = () => {}) {
  const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-feature-client-'));
  const db = new Database(path.join(directory, 'synthetic.sqlite'));
  db.pragma('journal_mode=WAL');
  db.exec('CREATE TABLE settings(key TEXT PRIMARY KEY,value)');
  const nativeActor = new Database(path.join(directory, 'synthetic.sqlite'));
  db.prepare('INSERT INTO settings VALUES(?,?)').run('native:feature-runtime:incarnation', INC);
  const replaceEpoch = value => nativeActor.prepare("UPDATE settings SET value=? WHERE key='native:feature-runtime:incarnation'").run(value);
  createRustAuthGuard().install(db);
  t.after(() => { if (nativeActor.open) nativeActor.close(); if (db.open) db.close(); fs.rmSync(directory, { recursive: true }); });
  const store = createStore(db), env = {};
  const inferenceMachines = createInferenceMachines({ store, env, log: () => {} });
  const decisionSettings = createDecisionSettings({ store, env, machineUrl: () => inferenceMachines.urlFor('decision') });
  const collector = createContextCollector({ db, store, inferenceMachines, decisionSettings, env });
  let time = 0, id = 1, tick, intervals = 0;
  const calls = [], originalFacts = facts();
  const storeClient = { async featureContext(wire, options) {
    const payload = JSON.parse(wire); calls.push({ wire, payload, options });
    const replacement = await behavior(payload, { setTime: n => { time = n; }, replaceEpoch, calls });
    if (replacement !== undefined) return replacement;
    if (payload.op === 'hello') return JSON.stringify({ op: payload.op, request: payload.request, start: START, incarnation: INC });
    return JSON.stringify({ op: payload.op, request: payload.request, start: START, incarnation: payload.incarnation,
      boot: payload.boot, session: payload.session, sequence: payload.sequence,
      status: payload.op === 'release' ? 'released' : 'ready', ...(payload.op === 'release' ? {} : { leaseMs: 15000 }) });
  } };
  const runtime = createFeatureRuntime({ db, storeClient, collector, bootFacts: originalFacts, start: START,
    now: () => time, newId: () => `00000000-0000-4000-8000-${String(id++).padStart(12, '0')}`,
    setIntervalImpl: (fn, interval) => { assert.equal(interval, 5000); tick = fn; intervals++; return { unref() {} }; },
    clearIntervalImpl: () => { tick = null; },
  });
  // #2190: decision:configuration is the Rust front's to write; the native actor stands in for it.
  const rustDecision = value => nativeActor.prepare('INSERT OR REPLACE INTO settings(key,value) VALUES(?,?)').run('decision:configuration', value);
  return { db, store, rustDecision, runtime, originalFacts, calls, replaceEpoch, setTime(n) { time = n; }, tick() { tick?.(); }, intervals() { return intervals; } };
}
test('register retry reuses immutable identity/body and EARLIEST send anchor', async t => {
  let attempts = 0;
  const f = fixture(t, (p, api) => {
    if (p.op === 'register' && ++attempts === 1) { api.setTime(2000); throw Error('synthetic lost committed reply'); }
  });
  assert.throws(() => f.runtime.read(() => true), { code: 'FEATURE_RUNTIME_CONTEXT_UNAVAILABLE' });
  await f.runtime.ready();
  const registrations = f.calls.filter(c => c.payload.op === 'register');
  assert.equal(registrations.length, 2);
  assert.equal(registrations[0].wire, registrations[1].wire);
  assert.equal(registrations[1].options.timeoutMs, 500);
  f.setTime(14999); assert.equal(f.runtime.read(() => true), true);
  f.setTime(15000); assert.throws(() => f.runtime.read(() => true), { status: 503 });
});
test('same Node boot/construction facts survive native restart but session and incarnation change', async t => {
  let native = INC;
  const f = fixture(t, p => {
    if (p.op === 'hello') return JSON.stringify({ op: p.op, request: p.request, start: START, incarnation: native });
  });
  await f.runtime.ready();
  f.originalFacts.restart[1] = false; // caller mutation cannot change captured actual construction facts.
  native = NEXT; f.replaceEpoch(NEXT);
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
  await f.runtime.ready();
  const registered = f.calls.filter(c => c.payload.op === 'register').map(c => c.payload);
  assert.equal(registered[0].boot, registered[1].boot);
  assert.notEqual(registered[0].session, registered[1].session);
  assert.notEqual(registered[0].incarnation, registered[1].incarnation);
  assert.deepEqual(registered[0].facts, registered[1].facts);
});
test('changed source refuses ordinary reads until a fresh acknowledged owner renewal', async t => {
  const f = fixture(t); await f.runtime.ready();
  f.rustDecision(JSON.stringify({ url: 'http://192.168.1.20:8040', timeoutMs: 1500 }));
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
  await f.runtime.renew();
  assert.equal(f.runtime.read(() => true), true);
  assert.equal(f.calls.at(-1).payload.snapshot.availability.chatFraming, null);
});
test('renew retry never reanchors and a reply after prior local expiry never resurrects', async t => {
  let count = 0;
  const f = fixture(t, (p, api) => {
    if (p.op === 'renew' && ++count === 1) { api.setTime(7000); throw Error('synthetic lost renewal'); }
  });
  await f.runtime.ready(); f.setTime(5000); await f.runtime.renew();
  const renewed = f.calls.filter(c => c.payload.op === 'renew');
  assert.equal(renewed[0].wire, renewed[1].wire);
  f.setTime(20000); assert.throws(() => f.runtime.read(() => true), { status: 503 });
  const late = fixture(t, (p, api) => { if (p.op === 'renew') api.setTime(15000); });
  await late.runtime.ready(); late.setTime(14000);
  await assert.rejects(late.runtime.renew(), { status: 503 });
  assert.throws(() => late.runtime.read(() => true), { status: 503 });
});
test('release revokes BEFORE awaiting pending renewal; late replies cannot install authority', async t => {
  const arrived = deferred(), finish = deferred();
  const f = fixture(t, async p => { if (p.op === 'renew') { arrived.resolve(); await finish.promise; } });
  await f.runtime.ready(); const renewal = f.runtime.renew();
  await arrived.promise;
  const released = f.runtime.release();
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
  finish.resolve();
  await assert.rejects(renewal, { status: 503 });
  await released;
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
  assert.equal(f.calls.at(-1).payload.op, 'release');
});
test('release before queued registration begins causes zero RPCs and cannot start maintenance', async t => {
  const f = fixture(t);
  const registration = f.runtime.ready(); const release = f.runtime.release();
  await assert.rejects(registration, { status: 503 }); await release;
  assert.equal(f.calls.length, 0); assert.equal(f.intervals(), 0);
});
test('lost release reply retries the same scoped identity without restoring local reads', async t => {
  let count = 0;
  const f = fixture(t, p => { if (p.op === 'release' && ++count === 1) throw Error('lost release'); });
  await f.runtime.ready(); await f.runtime.release();
  const releases = f.calls.filter(c => c.payload.op === 'release');
  assert.equal(releases[0].wire, releases[1].wire);
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
});
test('duplicate/unknown/cross-start/cross-session reply fields and bad epoch cannot acknowledge', async t => {
  for (const change of [
    p => `{"op":"bad",${JSON.stringify(p).slice(1)}`,
    p => JSON.stringify({ ...p, extra: true }),
    p => JSON.stringify({ ...p, start: '4'.repeat(32) }),
    p => JSON.stringify({ ...p, session: '00000000-0000-4000-8000-999999999999' }),
  ]) {
    const f = fixture(t, p => {
      if (p.op !== 'register') return undefined;
      return change({ op: p.op, request: p.request, start: p.start, incarnation: p.incarnation,
        boot: p.boot, session: p.session, sequence: p.sequence, status: 'ready', leaseMs: 15000 });
    });
    await assert.rejects(f.runtime.ready(), { status: 503 });
    assert.throws(() => f.runtime.read(() => true), { status: 503 });
  }
  const f = fixture(t); await f.runtime.ready(); f.replaceEpoch(INC + '\0' + 'x'.repeat(2 * 1024 * 1024));
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
});
test('monotonic regression/NaN and async read callbacks confer no authority', async t => {
  for (const fault of [NaN, -1]) {
    const f = fixture(t); await f.runtime.ready(); f.setTime(fault);
    assert.throws(() => f.runtime.read(() => true), { status: 503 });
    f.setTime(1); await assert.rejects(f.runtime.ready(), { status: 503 });
  }
  const f = fixture(t); await f.runtime.ready();
  assert.throws(() => f.runtime.read(() => Promise.resolve(true)), { status: 503 });
});
test('private store transport caps request/reply, requires no-store and bounds hanging fetch/body', async () => {
  const token = 'synthetic-store-token-'.padEnd(64, 'x');
  const calls = [];
  const client = createClient({ port: 12345, token, fetchImpl: async (url, init) => {
    calls.push({ url, init }); return new Response('{"ok":true}', { headers: { 'cache-control': 'no-store' } });
  } });
  assert.equal(await client.featureContext('{}'), '{"ok":true}');
  assert.equal(calls[0].url, 'http://127.0.0.1:12345/v1/features/context');
  assert.equal(calls[0].init.headers['x-noevia-store-token'], token);
  await assert.rejects(client.featureContext('x'.repeat(32769)), { status: 503 });
  for (const fetchImpl of [
    async () => new Response('x'.repeat(2049), { headers: { 'cache-control': 'no-store' } }),
    async () => new Response('{}'),
    async () => new Promise(() => {}),
    async () => new Response(new ReadableStream({ pull() { return new Promise(() => {}); } }), { headers: { 'cache-control': 'no-store' } }),
  ]) await assert.rejects(createClient({ port: 12345, token, fetchImpl }).featureContext('{}', { timeoutMs: 20 }), { status: 503 });
});

test('actual loopback HTTP uses the existing capability and times out an unterminated reply', async t => {
  const http = require('node:http');
  const token = 'synthetic-feature-token-'.padEnd(64, 'x');
  const observed = [];
  const server = http.createServer((req, res) => {
    observed.push({ url: req.url, token: req.headers['x-noevia-store-token'] });
    req.resume();
    res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' });
    if (observed.length === 1) res.end('{"ok":true}');
    else res.write('{'); // actual TCP headers/body arrive but end never does.
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => { server.closeAllConnections(); return new Promise(resolve => server.close(resolve)); });
  const client = createClient({ port: server.address().port, token });
  assert.equal(await client.featureContext('{}'), '{"ok":true}');
  await assert.rejects(client.featureContext('{}', { timeoutMs: 80 }), { status: 503 });
  assert.deepEqual(observed, Array(2).fill({ url: '/v1/features/context', token }));
});

test('1024-session budget retains real boot identity and refuses another recovery instead of reuse', async t => {
  const f = fixture(t);
  for (let index = 0; index < 1024; index++) { await f.runtime.ready(); await f.runtime.release(); }
  const registered = f.calls.filter(c => c.payload.op === 'register').map(c => c.payload);
  assert.equal(new Set(registered.map(p => p.boot)).size, 1);
  assert.equal(new Set(registered.map(p => p.session)).size, 1024);
  await assert.rejects(f.runtime.ready(), { status: 503 });
  assert.equal(f.calls.filter(c => c.payload.op === 'register').length, 1024);
});
test('sparse or malformed boot facts cannot be serialized into invented construction values', () => {
  for (const bootFacts of [{ ...facts(), env: Array(26) }, { ...facts(), restart: Array(2) },
    { ...facts(), browser: 'private unknown reason' }, { ...facts(), extra: true }]) {
    assert.throws(() => createFeatureRuntime({ db: null, storeClient: { featureContext() {} },
      collector: null, bootFacts, start: START }), { status: 503 });
  }
});

test('a known register ACK with concurrently changed source stays unreadable and renews SAME session', async t => {
  let changed = false;
  const f = fixture(t, p => {
    if (p.op === 'register' && !changed) {
      changed = true;
      f.rustDecision(JSON.stringify({ url: 'http://192.168.1.20:8040', timeoutMs: 1500 }));
    }
  });
  await assert.rejects(f.runtime.ready(), { status: 503 });
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
  const registration = f.calls.find(c => c.payload.op === 'register').payload;
  await f.runtime.ready();
  assert.equal(f.calls.filter(c => c.payload.op === 'register').length, 1);
  assert.equal(f.calls.at(-1).payload.op, 'renew');
  assert.equal(f.calls.at(-1).payload.session, registration.session);
  assert.equal(f.runtime.read(() => true), true);
});
test('a known renew ACK overtaken by a source change recovers by next sequence without restarting session', async t => {
  let changed = false;
  const f = fixture(t, p => {
    if (p.op === 'renew' && !changed) {
      changed = true;
      f.rustDecision(JSON.stringify({ url: 'http://192.168.1.21:8040', timeoutMs: 1500 }));
    }
  });
  await f.runtime.ready();
  await assert.rejects(f.runtime.renew(), { status: 503 });
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
  await f.runtime.ready();
  const renewals = f.calls.filter(c => c.payload.op === 'renew').map(c => c.payload);
  assert.deepEqual(renewals.map(p => p.sequence), [1, 2]);
  assert.equal(renewals[0].session, renewals[1].session);
  assert.equal(f.calls.filter(c => c.payload.op === 'register').length, 1);
  assert.equal(f.runtime.read(() => true), true);
});


test('an actual SQLite read outage returns deterministic unavailable instead of a cached live answer', async t => {
  const f = fixture(t); await f.runtime.ready();
  assert.equal(f.runtime.read(() => true), true);
  f.db.close();
  assert.throws(() => f.runtime.read(() => true), { status: 503, code: 'FEATURE_RUNTIME_CONTEXT_UNAVAILABLE' });
});


test('refused reads while register ACK is deferred do not retire the pending generation', async t => {
  const arrived = deferred(), finish = deferred();
  const f = fixture(t, async p => { if (p.op === 'register') { arrived.resolve(); await finish.promise; } });
  const registration = f.runtime.ready();
  await arrived.promise;
  for (let i = 0; i < 3; i++) assert.throws(() => f.runtime.read(() => true), { status: 503 });
  finish.resolve();
  await registration;
  assert.equal(f.runtime.read(() => true), true);
  await f.runtime.release();
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
});

test('refused reads cannot rescue an old-epoch register ACK', async t => {
  const arrived = deferred(), finish = deferred();
  const f = fixture(t, async (p, api) => {
    if (p.op === 'register') { arrived.resolve(); await finish.promise; api.replaceEpoch(NEXT); }
  });
  const registration = f.runtime.ready();
  await arrived.promise;
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
  finish.resolve();
  await assert.rejects(registration, { status: 503 });
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
});

test('#3099: ready() immediately renews after decision settings change without waiting for the 5 s timer', async t => {
  const f = fixture(t); await f.runtime.ready();
  f.rustDecision(JSON.stringify({ url: 'http://192.168.1.20:8040', timeoutMs: 1500 }));
  // Ordinary read without ready() still refuses until renewal.
  assert.throws(() => f.runtime.read(() => true), { status: 503 });
  // Calling ready() (as index.cjs readyFeatures() does per request) immediately renews in place.
  assert.equal(await f.runtime.ready(), true);
  assert.equal(f.runtime.read(() => true), true);
  assert.equal(f.calls.at(-1).payload.op, 'renew');
  assert.equal(f.calls.at(-1).payload.snapshot.availability.chatFraming, null);
});

// noevia#2892: one lost answer inside the app must not cost a session that is still alive.
test('#2892: a renewal without an answer keeps the live session readable, and the next tick renews the SAME one', async t => {
  let lost = 2;
  const f = fixture(t, p => { if (p.op === 'renew' && lost > 0) { lost--; throw Error('synthetic lost reply'); } });
  await f.runtime.ready(); f.setTime(5000);
  await assert.rejects(f.runtime.renew(), { status: 503 });
  assert.equal(f.runtime.read(() => true), true, 'the lease runs until 15 s');
  f.setTime(10000); await f.runtime.renew();
  const renewals = f.calls.filter(c => c.payload.op === 'renew');
  assert.equal(new Set(renewals.map(c => c.wire)).size, 1, 'the same request again: the front may have taken it already');
  assert.equal(f.calls.filter(c => c.payload.op === 'register').length, 1, 'no new session is spent');
  f.setTime(19999); assert.equal(f.runtime.read(() => true), true, 'counted from the FIRST send at 5 s');
  f.setTime(20000); assert.throws(() => f.runtime.read(() => true), { status: 503 });
});

test('#2892: a session whose renewals stay without an answer still ends with its lease', async t => {
  let lost = true;
  const f = fixture(t, p => { if (p.op === 'renew' && lost) throw Error('synthetic outage'); });
  await f.runtime.ready();
  for (const at of [5000, 10000, 14999]) { f.setTime(at); await assert.rejects(f.runtime.renew(), { status: 503 }); assert.equal(f.runtime.read(() => true), true); }
  f.setTime(15000); assert.throws(() => f.runtime.read(() => true), { status: 503 });
  lost = false; await f.runtime.ready();
  assert.equal(f.calls.filter(c => c.payload.op === 'register').length, 2, 'only now a new session');
  assert.equal(f.runtime.read(() => true), true);
});

// The front's rule (feature_context/lifecycle.rs renew): the next sequence, or the last request once more.
function frontSequence() {
  let sequence = 0, last = null, loseReplies = 0;
  return {
    lose(n) { loseReplies = n; },
    answer(p, wire) {
      if (p.op !== 'renew') return;
      if (p.sequence === sequence ? wire !== last : p.sequence !== sequence + 1) throw Error('synthetic refusal');
      sequence = p.sequence; last = wire;
      if (loseReplies > 0) { loseReplies--; throw Error('synthetic lost reply'); }
    },
  };
}
for (const taken of [true, false]) {
  test(`#2892: settings changed after a lost renewal (${taken ? 'the front had taken it' : 'it never arrived'}): the session goes on`, async t => {
    const front = frontSequence(); let drop = taken ? 0 : 2;
    const f = fixture(t, (p, api) => {
      if (p.op === 'renew' && drop > 0) { drop--; throw Error('synthetic lost request'); }
      front.answer(p, api.calls.at(-1).wire);
    });
    await f.runtime.ready(); f.setTime(5000);
    if (taken) front.lose(2);
    await assert.rejects(f.runtime.renew(), { status: 503 });
    f.rustDecision(JSON.stringify({ url: 'http://127.0.0.1:8040', timeoutMs: 1500 }));
    f.setTime(6000);
    assert.equal(await f.runtime.ready(), true);
    assert.equal(f.runtime.read(() => true), true);
    assert.equal(f.calls.filter(c => c.payload.op === 'register').length, 1);
    f.setTime(10000); await f.runtime.renew();
    assert.equal(f.runtime.read(() => true), true, 'the count agrees again');
  });
}

test('#2410: many requests during a lost renewal are all answered', async t => {
  let lost = 2, held = false;
  const f = fixture(t, async p => {
    // As the front: no registration while a session is current.
    if (p.op === 'register') { if (held) throw Error('synthetic refusal'); held = true; }
    if (p.op === 'renew' && lost > 0) { lost--; await new Promise(setImmediate); throw Error('synthetic lost reply'); }
  });
  await f.runtime.ready(); f.setTime(5000); f.tick();
  const answers = [];
  for (let i = 0; i < 40; i++) { answers.push(f.runtime.ready().then(() => f.runtime.read(() => true))); if (i % 8 === 0) await new Promise(setImmediate); }
  assert.deepEqual([...new Set(await Promise.all(answers))], [true]);
});

test('#2410: settings that change while a renewal is on its way are renewed for everybody who asked', async t => {
  const front = frontSequence(), arrived = deferred(), finish = deferred(); let first = true;
  const f = fixture(t, async (p, api) => {
    if (p.op === 'renew' && first) { first = false; arrived.resolve(); await finish.promise; }
    front.answer(p, api.calls.at(-1).wire);
  });
  await f.runtime.ready(); f.setTime(5000); f.tick(); await arrived.promise;
  f.rustDecision(JSON.stringify({ url: 'http://127.0.0.1:8040', timeoutMs: 1500 }));
  const answers = Array.from({ length: 20 }, () => f.runtime.ready().then(() => f.runtime.read(() => true)));
  finish.resolve();
  assert.deepEqual([...new Set(await Promise.all(answers))], [true]);
  assert.equal(f.calls.filter(c => c.payload.op === 'renew').length, 2, 'one more renewal, not one each');
  assert.equal(f.calls.filter(c => c.payload.op === 'register').length, 1);
});

test('#2410: a lease that ends while its renewal is on its way is followed by a new session at once', async t => {
  let held = null; const arrived = deferred(), finish = deferred();
  const f = fixture(t, async p => {
    // As the front: one current session, until it is released.
    if (p.op === 'register') { if (held) throw Error('synthetic refusal'); held = p.session; }
    if (p.op === 'release' && held === p.session) held = null;
    if (p.op === 'renew') { arrived.resolve(); await finish.promise; }
  });
  await f.runtime.ready(); f.setTime(14900); f.tick(); await arrived.promise;
  f.setTime(15000);
  const answers = Array.from({ length: 5 }, () => f.runtime.ready().then(() => f.runtime.read(() => true)));
  finish.resolve();
  assert.deepEqual([...new Set(await Promise.all(answers))], [true]);
  assert.deepEqual(f.calls.map(c => c.payload.op), ['hello', 'register', 'renew', 'hello', 'release', 'register']);
});

test('#2410: who waits for a renewal does not start a session again after the release', async t => {
  const arrived = deferred(), finish = deferred();
  const f = fixture(t, async p => { if (p.op === 'renew') { arrived.resolve(); await finish.promise; } });
  await f.runtime.ready(); f.setTime(5000); f.tick(); await arrived.promise;
  f.rustDecision(JSON.stringify({ url: 'http://127.0.0.1:8040', timeoutMs: 1500 }));
  const waiting = f.runtime.ready(), released = f.runtime.release();
  finish.resolve();
  await assert.rejects(waiting, { status: 503 }); await released;
  assert.equal(f.calls.filter(c => c.payload.op === 'register').length, 1);
});

test('#2892: a slow refusal leaves no time for the next sequence, and only eight unanswered ones are remembered', async t => {
  let slow = false, time = 0;
  const f = fixture(t, (p, api) => { if (p.op === 'renew') { if (slow) api.setTime(time += 1300); throw Error('synthetic refusal'); } });
  await f.runtime.ready();
  await assert.rejects(f.runtime.renew(), { status: 503 });
  const sent = () => f.calls.filter(c => c.payload.op === 'renew'), before = sent().length;
  slow = true;
  await assert.rejects(f.runtime.renew(), { status: 503 });
  assert.deepEqual([...new Set(sent().slice(before).map(c => c.payload.sequence))], [1], 'the second could be the next one, but the time is used up');
  slow = false;
  for (let i = 0; i < 12; i++) await assert.rejects(f.runtime.renew(), { status: 503 });
  assert.equal(Math.max(...sent().map(c => c.payload.sequence)), 9, 'eight remembered, and the one after them');
});

test('#2275: a start without the front says why, in fixed words', async t => {
  const { startupFault } = require('./startup-fault.cjs');
  const http = require('node:http');
  const line = async (port, token = 'x'.repeat(32)) => {
    const client = createClient({ port, token });
    const f = fixture(t, () => client.featureContext('{}', { timeoutMs: 200 }));
    return startupFault('feature runtime', await f.runtime.ready().then(() => null, e => e));
  };
  let answer = res => { res.writeHead(409); res.end(); };
  const server = http.createServer((_req, res) => answer(res)).listen(0, '127.0.0.1');
  t.after(() => { server.closeAllConnections(); server.close(); });
  await new Promise(resolve => server.once('listening', resolve));
  const { port } = server.address();
  assert.match(await line(port), / why=hello status 409 /);
  answer = () => {};
  assert.match(await line(port), / why=hello no answer in time /);
  server.closeAllConnections(); await new Promise(resolve => server.close(resolve));
  assert.match(await line(port), / why=hello ECONNREFUSED /);
  assert.match(await line(0), / why=hello front port or token missing /);
});
