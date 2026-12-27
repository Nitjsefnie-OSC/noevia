'use strict';
// A reply from one of the person's sign-ins keeps who wrote it when its page goes away mid-reply.
const test = require('node:test');
const assert = require('node:assert/strict');
const { createTurnRecord } = require('./chat-interrupted-turn.cjs');

const claude = (extra) => ({ kind: 'account', label: 'Claude', provider: 'claude-cli', ...extra });

test('the kept reply names the account, then the model once it is known', () => {
  const record = createTurnRecord();
  record.observe({ type: 'meta', model: 'opus', answeredBy: claude() });
  record.observe({ type: 'delta', text: 'Half an ans' });
  assert.deepEqual(record.partialEntry().answeredBy, claude());
  record.observe({ type: 'answered_by', answeredBy: claude({ model: 'claude-opus-5-5' }) });
  assert.deepEqual(record.partialEntry().answeredBy, claude({ model: 'claude-opus-5-5' }));
  assert.deepEqual(record.assistantEntry().answeredBy, claude({ model: 'claude-opus-5-5' }));
});

test('a reply of the home model carries no account', () => {
  const record = createTurnRecord();
  record.observe({ type: 'meta', model: 'm' });
  record.observe({ type: 'answered_by', answeredBy: { kind: 'local', label: 'This server' } });
  record.observe({ type: 'delta', text: 'Hi' });
  assert.equal('answeredBy' in record.assistantEntry(), false);
});
