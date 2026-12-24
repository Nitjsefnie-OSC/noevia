'use strict';
// Pages taken out of Agents: an old bookmark of one opens Agents, never an empty page.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GONE = ['#/workflows', '#/agents/workflows', '#/agents/missions', '#/agents/missions/disk-report', `#/agents/missions/disk-report/${'a'.repeat(40)}`];
const KEPT = ['', '#/agents', '#/agents/tasks', '#/agents/tasks/workflows', '#/agents/channels/missions', '#/agents/access', '#/projects/workflows', '#/chat/missions', '#/workspace/n8n'];

test('every old address of a page that is gone is rewritten to Agents, and no other address is', async () => {
  await withDom(server, { hash: '#/chat', handler: () => undefined }, async (d) => {
    const { goneHash, redirectModelsHash } = await d.ssr('/src/v2/shell/routes.ts');
    for (const hash of GONE) {
      assert.equal(goneHash(hash), '#/agents', hash);
      d.w.location.hash = hash;
      redirectModelsHash();
      assert.equal(d.w.location.hash, '#/agents', `${hash} in the address bar`);
    }
    for (const hash of KEPT) assert.equal(goneHash(hash), null, hash);
  });
});

test('the page the shell still names sends whoever reaches it to Agents', async () => {
  await withDom(server, { hash: '#/chat', handler: () => undefined }, async (d) => {
    const { NativeWorkflowsPage } = await d.ssr('/src/v2/surfaces/NativeWorkflows.tsx');
    await d.mount(d.React.createElement(NativeWorkflowsPage));
    await d.waitFor(() => d.w.location.hash === '#/agents', { what: 'Agents' });
  });
});
