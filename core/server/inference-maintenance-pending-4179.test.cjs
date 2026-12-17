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
