'use strict';
// #4160: Node turn recorder keeps the trimmed text and "stopped repeating" note on repetition_loop.
const test = require('node:test');
const assert = require('node:assert/strict');
const { createTurnRecord } = require('./chat-interrupted-turn.cjs');

const NOTE = 'Stopped early because the model started repeating itself. Try again or choose another model.';

test('#4160: createTurnRecord keeps trimmedContent and stopped-repeating note on repetition_loop', () => {
  const unit = 'The quick brown fox jumps over the lazy dog. ';
  const rec = createTurnRecord({ now: () => 1794571200000 });
  rec.observe({ type: 'delta', text: 'Summary:\n' + unit.repeat(96) });
  rec.observe({
    type: 'error',
    code: 'repetition_loop',
    text: NOTE,
    trimmedContent: 'Summary:\nThe quick brown fox jumps over the lazy dog.',
  });
  const entry = rec.assistantEntry();
  assert.ok(entry, 'repetition-cut entry is kept');
  assert.equal(entry.content, 'Summary:\nThe quick brown fox jumps over the lazy dog.');
  assert.equal(entry.error, true);
  assert.equal(entry.failure, NOTE);
  assert.ok(entry.content.split('The quick brown fox jumps over the lazy dog.').length - 1 <= 2);
});
