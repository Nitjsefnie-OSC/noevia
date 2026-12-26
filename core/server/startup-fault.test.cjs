'use strict';
// noevia#2275: a start that fails says at which step and with which code, in fixed words only.
const test = require('node:test'), assert = require('node:assert/strict');
const net = require('node:net'), path = require('node:path');
const { startupFault, createSteps, because, reasonOf, knownCode, listening } = require('./startup-fault.cjs');

const OTHER = 'synthetic-text-71c';
test('names the step, the chain of codes and the place in our own code', () => {
  const cause = Object.assign(new TypeError(`fetch failed ${OTHER}`), { cause: Object.assign(new Error(OTHER), { code: 'ECONNREFUSED' }) });
  const err = Object.assign(new Error(`busy ${OTHER}`), { code: 'PROJECTS_BUSY', status: 503, cause });
  assert.match(startupFault('auto-roles pairing', err), /^step=auto-roles pairing cause=PROJECTS_BUSY<TypeError<ECONNREFUSED status=503 at=startup-fault\.test\.cjs:\d+$/);
  assert.match(startupFault('listen', new RangeError()), /^step=listen cause=RangeError at=startup-fault\.test\.cjs:\d+$/);
});

test('a reason is told when our own code gave it, word for word from the list', () => {
  assert.match(startupFault('feature runtime', because(new Error('x'), 'hello', 'status', 503)), / why=hello status 503 at=/);
  assert.match(startupFault('feature runtime', because(new Error('x'), 'hello', 'ECONNREFUSED')), / why=hello ECONNREFUSED at=/);
  assert.deepEqual(reasonOf(because(new Error('x'), OTHER, 'hello there', 7, 5030, null, { toString: () => 'hello' })), []);
  for (const why of ['hello', OTHER, 'no answer', { toString: () => 'hello' }]) assert.doesNotMatch(startupFault('feature runtime', Object.assign(new Error('x'), { why })), /why=/, 'a property of that name is not a reason');
  assert.equal(knownCode('ECONNREFUSED'), 'ECONNREFUSED');
  for (const code of [OTHER, 'SYNTHETIC_TEXT_71C', 7, null, undefined]) assert.equal(knownCode(code), null);
});

test('nothing else an error carries gets into the line', () => {
  class SyntheticText71c extends Error {}
  const early = new Error(`${OTHER}\n    at x (${path.join(__dirname, 'index.cjs')}:71717:1)`);
  void early.stack; early.message = '';
  const shorter = new Error(`y\n${OTHER}\n    at x (${path.join(__dirname, 'index.cjs')}:71717:1)`);
  void shorter.stack; shorter.message = 'y\n';
  const nasty = [
    early, shorter, new SyntheticText71c('x'),
    Object.assign(new Error(`${OTHER}\n    at x (${OTHER}.cjs:1:1)`), { code: 'SYNTHETIC_TEXT_71C', status: OTHER }),
    Object.assign(new Error('x'), { status: 71717, code: 'ERR_SYNTHETIC_TEXT_71C' }),
    Object.assign(new Error('x'), { stack: `Error: x\n    at y (${path.join(__dirname, 'synthetic-text-71c.cjs')}:1:1)` }),
    Object.assign(new Error('x'), { name: `Bad ${OTHER}`, stack: OTHER }),
    OTHER, null, undefined, 7, { code: { [OTHER]: 1 } },
    new Proxy({}, { get() { throw new Error(OTHER); } }),
  ];
  for (const err of nasty) {
    const line = startupFault('listen', err);
    assert.match(line, /^step=listen cause=\w+/);
    assert.ok(!/synthetic.?text|71717/i.test(line) && !line.includes('\n'), line);
  }
  const loop = new Error('x'); loop.cause = loop;
  assert.ok(startupFault('listen', loop).length < 300);
});

test('a port that cannot be opened is a failed step, with its code', async (t) => {
  const first = net.createServer().listen(0, '127.0.0.1');
  t.after(() => first.close());
  await listening(first);
  await listening(first);
  const steps = createSteps('readiness');
  steps.now('listen');
  const second = net.createServer();
  second.listen(first.address().port, '127.0.0.1');
  const err = await listening(second).then(() => null, (e) => e);
  const line = steps.fault(err);
  assert.match(line, /^step=listen cause=EADDRINUSE/);
  assert.ok(!line.includes(String(first.address().port)) && !line.includes('127.0.0.1'), line);
  assert.equal(second.listenerCount('listening') + first.listenerCount('error'), 0);
});
