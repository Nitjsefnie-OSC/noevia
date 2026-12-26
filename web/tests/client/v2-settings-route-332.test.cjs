'use strict';
// #332: opening `#/settings/members` sent `GET /api/chats/members/history`. The settings address is a command, not a place: its first segment is not a
// surface, so the address reads as chat home, and the second segment (`members`) was still handed out as the sub-route, which the chat view and the rail
// took for an open chat id. src/v2/shell/routes.ts now reads the surface, the sub-route and the deeper parts from one parse, and an address whose first
// segment is not a surface has no sub-route and no parts. jsdom through Vite SSR with a fetch stub, not a real browser (qa/v2-settings-consolidation.cjs is).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const load = (p) => server.ssrLoadModule(p);

// A chat whose id is a settings page name: before the fix it would be the one loaded and marked open.
const WS = { projects: [], freeChats: [{ id: 'c1', title: 'Live chat', updatedAt: 2, createdAt: 1 }, { id: 'members', title: 'Chat named like a page', updatedAt: 1, createdAt: 1 }] };
const handler = (rel, method) => {
  if (rel === '/api/workspace') return WS;
  if (/^\/api\/chats\/[^/]+\/history$/.test(rel) && method === 'GET') return { history: [{ role: 'user', content: 'hello there' }, { role: 'assistant', content: 'Loaded reply.' }], revision: 'r1' };
  if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
  return undefined;
};
/** Mail is a page only where the server offers it. */
const MAIL = { '/api/features': { flags: { mail: true } }, '/api/mail/accounts': { accounts: [] } };
const historyCalls = (d) => d.requests.filter((r) => /^\/api\/chats\/[^/]+\/history(\?|$)/.test(r.url)).map((r) => r.url);

async function shell(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.settle(300);
}

test('routes: an address whose first segment is not a surface reads as chat home with no sub-route and no parts', async () => {
  const routes = await load('/src/v2/shell/routes.ts');
  assert.equal(typeof routes.parseHash, 'function', 'routes.ts reads every address through one parse');
  const { parseHash, SURFACES } = routes;
  const { SETTINGS_PAGES } = await load('/src/v2/lib/entry-routes.ts');
  const slugs = Object.keys(SETTINGS_PAGES);
  assert.ok(slugs.length >= 10 && slugs.includes('members'), 'the settings pages come from the code');
  // Settings is a surface now: its pages are the sub-route, so `#/settings/<page>` keeps its page segment.
  for (const slug of slugs) assert.deepEqual(parseHash(`#/settings/${slug}`), { head: 'settings', known: true, surface: 'settings', rest: [slug] }, slug);
  assert.deepEqual(parseHash('#/settings'), { head: 'settings', known: true, surface: 'settings', rest: [] });
  for (const hash of ['#/archived', '#/vault/x/y', '#/vault/settings/members']) {
    const p = parseHash(hash);
    assert.equal(p.surface, 'chat', hash);
    assert.equal(p.known, false, hash);
    assert.deepEqual(p.rest, [], `${hash} has no sub-route`);
  }
  // Real surfaces keep their deeper segments.
  assert.deepEqual(parseHash('#/chat/c1'), { head: 'chat', known: true, surface: 'chat', rest: ['c1'] });
  assert.deepEqual(parseHash('#chat/c1'), { head: 'chat', known: true, surface: 'chat', rest: ['c1'] });
  assert.deepEqual(parseHash('#/spaces/s1/p2'), { head: 'spaces', known: true, surface: 'spaces', rest: ['s1', 'p2'] });
  assert.deepEqual(parseHash('#/agents/tasks'), { head: 'agents', known: true, surface: 'agents', rest: ['tasks'] });
  for (const s of SURFACES) assert.equal(parseHash(`#/${s}`).surface, s);
  assert.deepEqual(parseHash(''), { head: '', known: false, surface: 'chat', rest: [] });
});

test('routes: currentRoute and the hooks agree with parseHash in a page (settings pages are a sub-route; unknown addresses have none)', async () => {
  await withDom(server, { hash: '#/settings/members' }, async (d) => {
    const r = await d.ssr('/src/v2/shell/routes.ts');
    assert.deepEqual(r.currentRoute(), { surface: 'settings', sub: 'members' });
    let seen = null;
    const Probe = () => { const sub = r.useSubroute(); const parts = r.useHashParts(); const surface = r.useSurface(); seen = { surface, sub, parts }; return null; };
    await d.mount(d.React.createElement(Probe));
    assert.deepEqual(seen, { surface: 'settings', sub: 'members', parts: ['members'] });
    d.w.location.hash = '#/archived';
    await d.settle(30);
    assert.deepEqual(seen, { surface: 'chat', sub: '', parts: [] });
    d.w.location.hash = '#/vault/x';
    await d.settle(30);
    assert.deepEqual(seen, { surface: 'chat', sub: '', parts: [] });
    d.w.location.hash = '#/chat/c1';
    await d.settle(30);
    assert.deepEqual(seen, { surface: 'chat', sub: 'c1', parts: ['c1'] });
    assert.deepEqual(r.currentRoute(), { surface: 'chat', sub: 'c1' });
    d.w.location.hash = '#/spaces/s%201/p2';
    await d.settle(30);
    assert.deepEqual(seen, { surface: 'spaces', sub: 's%201', parts: ['s 1', 'p2'] });
  });
});

test('through the shell: opening every #/settings/<page> opens that Settings page and sends no chat history request', async () => {
  const { SETTINGS_PAGES } = await load('/src/v2/lib/entry-routes.ts');
  const { resolveSettingsPage } = await load('/src/v2/lib/settings-search.ts');
  const sent = {}; // every page is opened before the verdict, so a failure lists them all
  for (const slug of Object.keys(SETTINGS_PAGES)) {
    const expectedHash = resolveSettingsPage(slug, true).canonical ?? `#/settings/${slug}`;
    await withDom(server, { role: 'admin', hash: `#/settings/${slug}`, handler: (rel, method) => (slug === 'mail' && MAIL[rel]) || handler(rel, method) }, async (d) => {
      await shell(d);
      await d.waitFor(() => d.q('nav[aria-label="Settings pages"] [aria-current="page"]'), { what: `the open Settings page for ${slug}` });
      assert.ok(d.q('[data-settings-page]'), `Settings is open for ${slug}`);
      await d.settle(200);
      assert.equal(d.w.location.hash, expectedHash, `${slug}: opens its own page`);
      assert.ok(d.requests.some((r) => r.url === '/api/workspace'), `${slug}: the shell did load (the history check is not vacuous)`);
      const calls = historyCalls(d);
      if (calls.length) sent[slug] = calls;
    });
  }
  assert.deepEqual(sent, {}, 'no #/settings/<page> sends a /api/chats/*/history request');
});

test('through the shell: #/archived and an unknown address send no chat history request', async () => {
  await withDom(server, { role: 'member', hash: '#/archived', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => d.w.location.hash === '#/chat' && d.requests.some((r) => r.url === '/api/workspace'), { what: 'the archived command to run' });
    await d.settle(200);
    assert.deepEqual(historyCalls(d), [], '#/archived sent no /api/chats/*/history request');
  });
  await withDom(server, { role: 'member', hash: '#/vault/members', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => d.w.location.hash === '#/chat' && d.requests.some((r) => r.url === '/api/workspace'), { what: 'the unknown address to go to chat home' });
    await d.settle(200);
    assert.deepEqual(historyCalls(d), [], '#/vault/members sent no /api/chats/*/history request');
  });
});

test('positive control: a real chat address #/chat/<id> still loads that chat and only that chat', async () => {
  await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => /Loaded reply\./.test(d.text()), { what: 'the chat c1 transcript' });
    assert.deepEqual([...new Set(historyCalls(d))], ['/api/chats/c1/history']);
    assert.equal(d.w.location.hash, '#/chat/c1');
  });
});
