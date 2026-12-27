'use strict';
// Pages taken out of Agents: an old bookmark of one opens the Agents tab (Novie, where it is hers), never an empty page.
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

/** The whole app, opened at `hash`. `flags`: the server's switches; `agents`: whether /api/agents answers for this account. `phone`: a narrow screen. */
async function open(hash, { flags, agents, phone = false }, fn) {
  const soon = new Date(Date.now() + 300000).toISOString();
  const handler = (p) => {
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/features') return { flags, features: [] };
    if (agents && p.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: 1, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'x', status: 'idle', last: null } };
    if (agents && p.startsWith('/api/agents/runs')) return { runs: [] };
    if (agents && p.startsWith('/api/agents/feed')) return { items: [], next: null };
    if (agents && p === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 0, usedToday: 0, runTokenCap: 0, maxRunSecs: 0 };
    if (agents && p === '/api/channels') return { channels: [] };
    if (p.startsWith('/api/code/active')) return { tasks: [], total: 0 };
    if (p === '/api/novie-tab/status') return { unlocked: true, until: soon, novie: 'awake', wakes: null, runs: [], approval: null };
    if (p.startsWith('/api/novie-tab/history')) return { messages: [{ message: 'm1', at: soon, who: 'novie', text: 'Hi there.', cut: false, pictures: 0 }], older: null };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash, handler }, async (d) => {
    d.w.matchMedia = (q) => ({ matches: q === '(prefers-reduced-motion: reduce)' || (phone && q === '(max-width: 767px)'), addEventListener() {}, removeEventListener() {} });
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const streams = await d.ssr('/src/v2/data/streaming-state.ts');
    streams.clearChatStreams();
    const load = async (file, name) => (await d.ssr(`/src/v2/${file}`))[name];
    const E = d.React.createElement;
    const around = [await load('lib/unfinished.tsx', 'UnfinishedProvider'), await load('data/workspace.tsx', 'WorkspaceProvider'), await load('data/active-tasks.tsx', 'ActiveTasksProvider'), await load('data/agents-availability.tsx', 'AgentsAvailabilityProvider')];
    await d.mount(around.reduceRight((child, P) => E(P, null, child), E(await load('shell/AppShell.tsx', 'AppShell'))));
    try { await fn(d); } finally { streams.clearChatStreams(); }
  });
}
const OLD = ['#/workflows', '#/agents/workflows', '#/agents/missions/disk-report'];

test('where the tab is Novie, an old address opens her page', async () => {
  for (const hash of OLD) {
    await open(hash, { flags: { agents: true, novieTab: true }, agents: true }, async (d) => {
      await d.waitFor(() => d.q('[data-novie-tab="open"]'), { what: `her page for ${hash}` });
      assert.equal(d.w.location.hash, '#/agents');
      assert.match(d.text(), /Hi there\./);
    });
  }
});

test('where Agents is off, an old address says so and leads to Chat, and is not an empty page', async () => {
  for (const hash of OLD) {
    await open(hash, { flags: {}, agents: false }, async (d) => {
      await d.waitFor(() => d.q('[data-agents-off] button'), { what: `the plain panel for ${hash}` });
      assert.equal(d.w.location.hash, '#/agents');
      await d.click(d.q('[data-agents-off] button'));
      await d.waitFor(() => d.w.location.hash === '#/chat', { what: 'Chat' });
    });
  }
});

test('the menu has no row for the old pages, also when an older server still sends their switch', async () => {
  await open('#/agents', { flags: { agents: true, nativeWorkflows: true }, agents: true, phone: true }, async (d) => {
    await d.waitFor(() => d.q('main [data-menu-button]'), { what: 'the menu button' });
    await d.click(d.q('main [data-menu-button]'));
    await d.waitFor(() => /Tasks/.test(d.q('[data-phone-menu] [data-rail-list]')?.textContent ?? ''), { what: 'the menu of Agents' });
    assert.doesNotMatch(d.q('[data-phone-menu]').textContent, /workflow|mission/i);
  });
});

test('nobody is offered a switch for the workflows or the missions: neither has a page', async () => {
  const { FEATURE_HOMES } = await server.ssrLoadModule('/src/v2/lib/feature-places.ts');
  const catalogue = require('../../../rs/contracts/features/catalog.json').features.map((f) => f.id);
  for (const id of ['nativeWorkflows', 'agentMissions']) {
    assert.ok(!(id in FEATURE_HOMES), `${id} has no place in Settings`);
    assert.ok(!catalogue.includes(id), `${id} is not in the server's list of switches`);
  }
});
