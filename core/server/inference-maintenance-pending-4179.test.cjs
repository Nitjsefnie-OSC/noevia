'use strict';
// noevia#4179: holdPending(), onHoldPending() and enterBackground(): background model work yields to maintenance.
const test = require('node:test'), assert = require('node:assert/strict');
const { createMaintenanceGate } = require('./inference-maintenance.cjs');

const clock = (start = 1000) => { let t = start; return { now: () => t, advance: (ms) => { t += ms; } }; };
const tick = () => new Promise((resolve) => setImmediate(resolve));

test('a gate nobody asks about behaves as before: no pending state, enter and hold unchanged', async () => {
  const gate = createMaintenanceGate();
  assert.equal(gate.holdPending(), false);
  const leave = gate.enter();
  assert.equal(gate.active(), 1);
  assert.throws(() => gate.hold('Tune'), (e) => e.status === 409 && e.chatActive === true);
  leave();
  const release = gate.hold('Tune');
  assert.throws(() => gate.enter(), /Tune/);
  release();
  gate.enter()();
});

test('a hold turned away for requests in flight makes maintenance pending for pendingMs', () => {
  const c = clock(), gate = createMaintenanceGate({ now: c.now, pendingMs: 5000 });
  const leave = gate.enter();
  assert.throws(() => gate.hold('Calibrate'), (e) => e.chatActive === true);
  assert.equal(gate.holdPending(), true);
  c.advance(4999);
  assert.equal(gate.holdPending(), true);
  c.advance(1);
  assert.equal(gate.holdPending(), false);
  leave();
});

test('holdLocal turned away for requests in flight is pending too', () => {
  const gate = createMaintenanceGate();
  const leave = gate.enter();
  assert.throws(() => gate.holdLocal('Lease'), (e) => e.chatActive === true);
  assert.equal(gate.holdPending(), true);
  leave();
});

test('a hold refused for another hold (not for requests) is not a demand', () => {
  const gate = createMaintenanceGate();
  const release = gate.hold('First');
  assert.throws(() => gate.hold('Second'), (e) => e.status === 409 && !e.chatActive);
  assert.equal(gate.holdPending(), false);
  release();
});

test('holdWhenIdle waiting is pending until it ends, by grant, timeout or cancel', async () => {
  const gate = createMaintenanceGate(), leave = gate.enter();
  const waiting = gate.holdWhenIdle('Tune', { timeoutMs: 1000 });
  await tick();
  assert.equal(gate.holdPending(), true);
  leave();
  const release = await waiting;
  assert.equal(gate.holdPending(), false);
  release();

  const busy = gate.enter();
  await assert.rejects(gate.holdWhenIdle('Tune', { timeoutMs: 5 }), (e) => e.idleTimeout === true);
  const stop = new AbortController(), cancelled = gate.holdWhenIdle('Tune', { signal: stop.signal });
  stop.abort();
  await assert.rejects(cancelled, (e) => e.cancelled === true);
  busy();
  await assert.rejects(gate.holdWhenIdle('Tune', { timeoutMs: -1 }), /Invalid idle wait timeout/);
  assert.equal(gate.holdPending(), false);
});

test('onHoldPending fires once per rising edge and can be unsubscribed; a throwing listener breaks nothing', () => {
  const c = clock(), gate = createMaintenanceGate({ now: c.now, pendingMs: 1000 });
  const calls = [];
  const off = gate.onHoldPending(() => calls.push('a'));
  gate.onHoldPending(() => { throw new Error('boom'); });
  const leave = gate.enter();
  assert.throws(() => gate.hold('x'));
  assert.throws(() => gate.hold('x'));
  assert.deepEqual(calls, ['a']);
  c.advance(1000);
  assert.throws(() => gate.hold('x'));
  assert.deepEqual(calls, ['a', 'a']);
  off();
  c.advance(1000);
  assert.throws(() => gate.hold('x'));
  assert.deepEqual(calls, ['a', 'a']);
  leave();
  assert.throws(() => gate.onHoldPending('nope'), TypeError);
});

test('enterBackground counts as busy, and its signal aborts when maintenance asks', () => {
  const gate = createMaintenanceGate();
  const bg = gate.enterBackground();
  assert.equal(gate.active(), 1);
  assert.equal(bg.signal.aborted, false);
  assert.throws(() => gate.hold('Tune'), (e) => e.chatActive === true);
  assert.equal(bg.signal.aborted, true);
  assert.equal(bg.signal.reason.code, 'maintenancePending');
  assert.equal(gate.active(), 1, 'the caller still has to leave');
  bg.leave();
  bg.leave();
  assert.equal(gate.active(), 0, 'leave is idempotent');
  gate.hold('Tune')();
});

test('enterBackground refuses while maintenance is pending, and with its own code while the gate is closed', async () => {
  const gate = createMaintenanceGate(), chat = gate.enter();
  assert.throws(() => gate.hold('x'));
  assert.throws(() => gate.enterBackground(), (e) => e.status === 503 && e.code === 'maintenancePending' && e.retryable === true);
  assert.equal(gate.active(), 1, 'a refusal counts nothing');
  chat();
  const closedGate = createMaintenanceGate(), release = closedGate.hold('Preset');
  assert.throws(() => closedGate.enterBackground(), (e) => e.status === 503 && e.code === 'inferenceMaintenance' && e.retryable === true && /Preset/.test(e.message));
  release();
});

test('the caller signal is passed on, a pre-aborted signal enters nothing, and leave detaches the listeners', () => {
  const gate = createMaintenanceGate();
  const own = new AbortController(), bg = gate.enterBackground({ signal: own.signal });
  own.abort(new Error('closed'));
  assert.equal(bg.signal.aborted, true);
  assert.equal(bg.signal.reason.message, 'closed');
  bg.leave();
  const done = new AbortController();
  done.abort();
  assert.throws(() => gate.enterBackground({ signal: done.signal }), (e) => e.cancelled === true);
  assert.equal(gate.active(), 0);

  const bg2 = gate.enterBackground();
  bg2.leave();
  const leave = gate.enter();
  assert.throws(() => gate.hold('x'));
  assert.equal(bg2.signal.aborted, false, 'a consumer that has left is not told');
  leave();
});

test('background work that yields does not starve maintenance: ask, abort, leave, hold', async () => {
  const gate = createMaintenanceGate();
  const bg = gate.enterBackground();
  const ended = new Promise((resolve) => bg.signal.addEventListener('abort', () => { bg.leave(); resolve(); }));
  assert.throws(() => gate.hold('Autotune'), (e) => e.chatActive === true);
  await ended;
  const release = gate.hold('Autotune');
  assert.throws(() => gate.enter(), /Autotune/);
  release();
});

test('a waiting holdWhenIdle also tells a background consumer in flight', async () => {
  const gate = createMaintenanceGate(), bg = gate.enterBackground();
  const waiting = gate.holdWhenIdle('Tune', { timeoutMs: 1000 });
  await tick();
  assert.equal(bg.signal.aborted, true);
  bg.leave();
  (await waiting)();
});

test('a recovery that closes the gate refuses a background entry', () => {
  const gate = createMaintenanceGate();
  const lift = gate.barrier('Recovering');
  assert.throws(() => gate.enterBackground(), (e) => e.code === 'inferenceMaintenance');
  lift();
  gate.enterBackground().leave();
});

// ---- r2 (review r1 of #4181) ----

test('a hold that is granted ends the demand: no false refusal after the release, and the next cycle has its edge', () => {
  const c = clock(), gate = createMaintenanceGate({ now: c.now, pendingMs: 15000 });
  const edges = [];
  gate.onHoldPending(() => edges.push(c.now()));
  const leave = gate.enter();
  assert.throws(() => gate.hold('Calibrate'), (e) => e.chatActive === true);
  assert.equal(gate.holdPending(), true);
  leave();
  const release = gate.hold('Calibrate');
  assert.equal(gate.holdPending(), false, 'the maintenance it asked for is running');
  release();
  assert.equal(gate.holdPending(), false, 'no false pending after the release');
  gate.enterBackground().leave();
  // A second cycle moments later still has its rising edge.
  c.advance(10);
  const again = gate.enter();
  assert.throws(() => gate.hold('Calibrate'));
  assert.equal(edges.length, 2);
  again();
});

test('a hold granted through holdLocal clears the demand too', () => {
  const gate = createMaintenanceGate(), leave = gate.enter();
  assert.throws(() => gate.holdLocal('Lease'));
  leave();
  const release = gate.holdLocal('Lease');
  assert.equal(gate.holdPending(), false);
  release();
  assert.equal(gate.holdPending(), false);
});

test('a hold granted through the gate (remote) clears the demand', async () => {
  const remote = {
    holdMaintenance: async () => ({ token: 't1', idleTtlMs: 60000 }),
    releaseMaintenance: async () => true, renewMaintenance: async () => true,
  };
  const gate = createMaintenanceGate({ remote });
  const leave = gate.enter();
  assert.throws(() => gate.holdLocal('x'));
  leave();
  assert.equal(gate.holdPending(), true);
  const release = await gate.hold('Calibrate');
  assert.equal(gate.holdPending(), false);
  release();
});

test('enterBackground during a hold answers inferenceMaintenance, not maintenancePending', () => {
  const gate = createMaintenanceGate(), leave = gate.enter();
  assert.throws(() => gate.hold('Tune'));
  leave();
  const release = gate.hold('Tune');
  assert.throws(() => gate.enterBackground(), (e) => e.code === 'inferenceMaintenance' && /Tune/.test(e.message));
  release();
  gate.enterBackground().leave();
});

test('a clock that goes backwards neither sticks pending nor resurrects it without an edge', () => {
  const c = clock(100000), gate = createMaintenanceGate({ now: c.now, pendingMs: 1000 });
  const edges = [];
  gate.onHoldPending(() => edges.push(1));
  const leave = gate.enter();
  assert.throws(() => gate.hold('x'));
  assert.equal(gate.holdPending(), true);
  c.advance(-50000);
  assert.equal(gate.holdPending(), false, 'a negative age ends the demand');
  c.advance(50000);
  assert.equal(gate.holdPending(), false, 'and it does not come back by itself');
  assert.throws(() => gate.hold('x'));
  assert.equal(edges.length, 2, 'a new demand is a new edge');
  leave();
});

test('holdWhenIdle validates before it tells anyone: invalid timeout, bad options and a pre-aborted signal ask nothing', async () => {
  const gate = createMaintenanceGate(), bg = gate.enterBackground();
  await assert.rejects(gate.holdWhenIdle('x', { timeoutMs: -1 }), /Invalid idle wait timeout/);
  await assert.rejects(gate.holdWhenIdle('x', { timeoutMs: NaN }), /Invalid idle wait timeout/);
  const done = new AbortController();
  done.abort();
  await assert.rejects(gate.holdWhenIdle('x', { signal: done.signal }), (e) => e.cancelled === true);
  assert.equal(bg.signal.aborted, false);
  assert.equal(gate.holdPending(), false);
  bg.leave();
});

test('holdWhenIdle that is granted at once (idle, no gate) tells nobody and leaves no pending state', async () => {
  const gate = createMaintenanceGate(), seen = [];
  gate.onHoldPending(() => seen.push(1));
  const release = await gate.holdWhenIdle('Tune');
  assert.deepEqual(seen, []);
  assert.equal(gate.holdPending(), false);
  release();
  const release2 = await gate.holdWhenIdle('Tune', null);
  release2();
});

test('a background consumer is told once, however often maintenance asks', () => {
  const gate = createMaintenanceGate(), bg = gate.enterBackground();
  let aborts = 0;
  bg.signal.addEventListener('abort', () => { aborts++; });
  assert.throws(() => gate.hold('x'));
  assert.throws(() => gate.hold('x'));
  assert.throws(() => gate.holdLocal('x'));
  assert.equal(aborts, 1);
  bg.leave();
});

test('a listener that unsubscribes another during a notification stops that one being called', () => {
  const gate = createMaintenanceGate(), calls = [];
  let offB = () => {};
  gate.onHoldPending(() => { calls.push('a'); offB(); });
  offB = gate.onHoldPending(() => calls.push('b'));
  const leave = gate.enter();
  assert.throws(() => gate.hold('x'));
  assert.deepEqual(calls, ['a']);
  leave();
});

test('a malformed signal enters nothing and leaves nothing behind', () => {
  const gate = createMaintenanceGate();
  assert.throws(() => gate.enterBackground({ signal: {} }), TypeError);
  assert.throws(() => gate.enterBackground({ signal: 'nope' }), TypeError);
  const throwing = { aborted: false, addEventListener() { throw new Error('boom'); }, removeEventListener() {} };
  assert.throws(() => gate.enterBackground({ signal: throwing }), /boom/);
  assert.equal(gate.active(), 0, 'the gate is not left counted busy');
  gate.hold('x')();
});
