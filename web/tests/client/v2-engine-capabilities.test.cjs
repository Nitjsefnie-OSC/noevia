'use strict';
// Slice 13f (Models, AI & Engine parity): G17 Engine capabilities report backed by GET /api/models/capabilities.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function mountEngine(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(EngineSurface)))));
  await d.settle(150);
}

test('G17: Engine displays capabilities report from GET /api/models/capabilities', async () => {
  const handler = (rel) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/models/installed') return [{ name: 'Synth-27B', sizeGB: 17, loaded: true, labels: [] }];
    if (rel === '/api/auto-roles') return { roles: {} };
    if (rel === '/api/stats') return { up: true, tokensPerSecond: 40 };
    if (rel === '/api/models/machines') return { machines: [] };
    if (rel === '/api/models/capabilities') {
      return {
        kind: 'llamacpp', enabled: true, admin: true, routing: true,
        load: true, unload: true, download: true, deleteCached: true,
        runtimeOptions: false, hardware: false, presets: true, autotune: true, modelManagement: true,
      };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    await mountEngine(d);
    const card = await d.waitFor(() => d.q('[data-engine-capabilities]'), { what: 'capabilities report card', timeout: 2500 });
    const text = card.textContent || '';
    assert.match(text, /llama\.cpp/i);
    assert.match(text, /Auto-tune/i);
    assert.match(text, /Presets/i);
    assert.match(text, /Model management/i);
    assert.equal(card.querySelector('[data-cap="autotune"]')?.getAttribute('data-supported'), 'true');
    assert.equal(card.querySelector('[data-cap="modelManagement"]')?.getAttribute('data-supported'), 'true');
  });
});

test('G17: member sees capabilities with modelManagement=false; missing route hides card quietly', async () => {
  const memberHandler = (rel) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/models/installed') return [];
    if (rel === '/api/stats') return { up: true };
    if (rel === '/api/models/capabilities') {
      return {
        kind: 'llamacpp', enabled: true, admin: false, routing: true,
        load: true, unload: true, download: true, deleteCached: true,
        runtimeOptions: false, hardware: false, presets: false, autotune: false, modelManagement: false,
      };
    }
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/engine', handler: memberHandler }, async (d) => {
    await mountEngine(d);
    const card = await d.waitFor(() => d.q('[data-engine-capabilities]'), { what: 'member capabilities card', timeout: 2500 });
    assert.equal(card.querySelector('[data-cap="modelManagement"]')?.getAttribute('data-supported'), 'false');
  });

  // When /api/models/capabilities is absent, card stays hidden without error
  const noCapHandler = (rel) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/models/installed') return [];
    if (rel === '/api/stats') return { up: true };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/engine', handler: noCapHandler }, async (d) => {
    await mountEngine(d);
    await d.settle(150);
    assert.equal(d.q('[data-engine-capabilities]'), null, 'no card when route absent');
  });
});
