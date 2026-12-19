'use strict';
// C31: a server with no model installed says why a first reply cannot start, once and plainly, with the way forward for an
// administrator. jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const handlerFor = (models, status = 200) => (rel) => {
  if (rel === '/api/workspace') return { projects: [], freeChats: [] };
  if (rel === '/api/models/installed') return status === 200 ? models : json({ error: 'Stub: HTTP 500 /api/models/installed' }, status);
  if (rel === '/api/features') return { flags: {} };
  return undefined;
};
async function screen(d) {
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
}

test('no model installed: the home says so; an administrator gets a way to Engine, a member is told to ask', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: handlerFor([]) }, async (d) => {
    await screen(d);
    assert.match(d.text(), /No model is installed on this server yet, so replies cannot start\./);
    await d.click(d.byText('button', 'Open Models to add one'));
    assert.equal(d.w.location.hash, '#/engine');
  });
  await withDom(server, { role: 'member', hash: '#/chat', handler: handlerFor([]) }, async (d) => {
    await screen(d);
    assert.match(d.text(), /No model is installed on this server yet/);
    assert.match(d.text(), /Ask an administrator to add one\./);
    assert.equal(d.byText('button', 'Open Models to add one'), undefined);
  });
});

test('a model is installed, or the list cannot be read: nothing is said and the home works', async () => {
  for (const handler of [handlerFor([{ name: 'synth', sizeGB: 1, loaded: true, labels: [], maxContext: 8192, suggested: false }]), handlerFor([], 500)]) {
    await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
      await screen(d);
      assert.doesNotMatch(d.text(), /No model is installed/);
      assert.ok(d.q('textarea[aria-label="Message"]'));
    });
  }
});
