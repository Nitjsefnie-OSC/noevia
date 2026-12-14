'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('PR C: /api/channels GET/POST/DELETE contract', async () => {
  const channels = [];
  const handler = (rel, method, body) => {
    if (rel === '/api/channels' && method === 'POST') {
      const ch = { id: 'ch_1', name: body.name, createdAt: 1700000000000 };
      channels.push(ch);
      return { channel: ch };
    }
    if (rel === '/api/channels') return { channels };
    if (rel === '/api/channels/ch_1' && method === 'DELETE') {
      channels.length = 0;
      return { deleted: true };
    }
    return {};
  };
  await withDom(server, { hash: '#/agents', handler }, async () => {
    const cRes = await globalThis.fetch('/api/channels', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ name: 'ops' }),
    });
    assert.equal(cRes.status, 200);
    const lRes = await globalThis.fetch('/api/channels');
    assert.equal((await lRes.json()).channels.length, 1);
    const dRes = await globalThis.fetch('/api/channels/ch_1', { method: 'DELETE' });
    assert.equal(dRes.status, 200);
    const lRes2 = await globalThis.fetch('/api/channels');
    assert.equal((await lRes2.json()).channels.length, 0);
  });
});
