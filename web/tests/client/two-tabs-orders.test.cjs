'use strict';
// One chat open in two tabs, every order of actions (two-tabs-play.cjs): a new chat. One start state a file: a whole file has 120 seconds, also on a busy machine.
const test = require('node:test');
const assert = require('node:assert/strict');
const { check } = require('./two-tabs-orders.cjs');
const { everyOrder } = require('./two-tabs-play.cjs');

everyOrder([
  ['the page saves its replies', {}],
]);

test('the check itself sees a lost, a doubled and a misplaced message', async () => {
  const q = (content, more) => ({ role: 'user', content, ...more }), a = (content) => ({ role: 'assistant', content });
  const written = [{ text: 'one', answers: ['x'] }, { text: 'two', answers: ['y'] }];
  assert.deepEqual(check(written, [q('one'), a('x'), q('two'), a('y')]), []);
  assert.deepEqual(check(written, [q('one'), a('x'), q('two', { answers: [{ content: 'y' }], answer: 0 }), a('y')]), []);
  for (const list of [[q('one'), a('x')], [q('one'), a('x'), q('two'), a('y'), q('two')], [q('one'), a('y'), q('two'), a('x')], [q('one'), q('two'), a('y')], [q('one'), a('x'), a('y'), q('two')]]) assert.notDeepEqual(check(written, list), []);
});
