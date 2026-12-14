'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const handler = (rel) => {
  if (rel.startsWith('/api/agents/outputs')) return { outputs: [{ id: 'o1', kind: 'briefing', title: 'Morning brief', createdAt: 1700000000000 }] };
  if (rel.startsWith('/api/agents/briefing/schedule')) return { schedule: { enabled: true, hour: 8, minute: 0, timezone: 'UTC' } };
  return {};
};

test('PR B: /api/agents/outputs and /api/agents/briefing/schedule contract', async () => {
  await withDom(server, { hash: '#/agents', handler }, async () => {
    const outRes = await globalThis.fetch('/api/agents/outputs');
    assert.equal(outRes.status, 200);
    const outData = await outRes.json();
    assert.equal(outData.outputs.length, 1);

    const schRes = await globalThis.fetch('/api/agents/briefing/schedule');
    assert.equal(schRes.status, 200);
    const schData = await schRes.json();
    assert.equal(schData.schedule.hour, 8);
  });
});
