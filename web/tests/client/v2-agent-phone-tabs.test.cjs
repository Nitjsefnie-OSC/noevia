'use strict';
// Agent mode on a phone (redesign 1G): the bottom bar leads with Tasks and Activity (plus Workflows and Hermes while they answer),
// and Chat and Diary, the classic bar's tabs, are one tap away under More. Classic mode keeps the classic bar.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const handler = (rel) => {
  if (rel === '/api/workspace') return { chats: [], projects: [], folders: [] };
  if (rel === '/api/features') return { flags: { agents: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/agents/feed')) return { items: [], next: null };
  if (rel.startsWith('/api/agents/runs')) return { runs: [] };
  if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 0, usedToday: 0, runTokenCap: 0, maxRunSecs: 0 };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  return undefined;
};

async function phoneShell(d) {
  // A phone-sized window: only the phone breakpoint matches.
  d.w.matchMedia = (q) => ({ matches: q === '(max-width: 767px)', addEventListener() {}, removeEventListener() {} });
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.settle(300);
}

const bar = (d) => d.q('nav.h-tabbar, nav[class*="h-tabbar"]');
const tabNames = (d) => [...bar(d).querySelectorAll('button')].map((b) => b.textContent.trim());

test('phone, Agent mode: the bar shows Tasks and More (no Activity tab); Tasks opens the task list and is then the current tab', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await phoneShell(d);
    await d.waitFor(() => bar(d) && d.q('[data-agent-tab="tasks"]'), { what: 'agent tabs' });
    assert.deepEqual(tabNames(d), ['Tasks', 'More'], 'no Workflows or Hermes while their apps do not answer');
    assert.equal(d.q('[data-agent-tab="tasks"]').getAttribute('aria-current'), null, 'the home page is not the Tasks list');
    await d.click(d.q('[data-agent-tab="tasks"]'));
    await d.settle(80);
    assert.equal(d.w.location.hash, '#/agents/tasks', 'the Tasks tab opens the task list');
    assert.equal(d.q('[data-agent-tab="tasks"]').getAttribute('aria-current'), 'page');
    assert.equal(d.q('[data-agent-tab="activity"]'), null, 'Activity tab deduped from phone bar');
  });
});

test('phone, Agent mode: More holds Chat and Diary under Classic, and they open their pages', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await phoneShell(d);
    await d.waitFor(() => d.q('[data-agent-tab="tasks"]'), { what: 'agent tabs' });
    await d.click(d.byText('nav button', 'More'));
    await d.waitFor(() => d.q('[data-more-page="chat"]'), { what: 'Classic group in More' });
    assert.ok(d.q('[data-more-page="diary"]'), 'Diary is reachable');
    assert.equal(d.q('[data-more-page="agents"]'), null);
    await d.click(d.q('[data-more-page="diary"]'));
    await d.settle(100);
    assert.equal(d.w.location.hash, '#/diary');
  });
});

test('phone, Agent mode: More offers Machines, which opens Engine and keeps the Agent bar; in Classic the same row is Models', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await phoneShell(d);
    await d.waitFor(() => d.q('[data-agent-tab="tasks"]'), { what: 'agent tabs' });
    await d.click(d.byText('nav button', 'More'));
    await d.waitFor(() => d.q('[data-more-engine]'), { what: 'Machines in More' });
    assert.match(d.q('[data-more-engine]').textContent, /Models|Engine/);
    await d.click(d.q('[data-more-engine]'));
    await d.waitFor(() => d.w.location.hash === '#/engine', { what: 'Engine opened' });
    await d.settle(100);
    assert.ok(d.q('[data-agent-tab="tasks"]'), 'the Agent bar stays');
    assert.ok(d.q('[data-mode="classic"]'), 'persistent Chat/Agents mode switch visible on phone');
  });
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phoneShell(d);
    await d.waitFor(() => bar(d), { what: 'tab bar' });
    await d.click(d.byText('nav button', 'More'));
    await d.waitFor(() => d.q('[data-more-engine]'), { what: 'Models in More' });
    assert.match(d.q('[data-more-engine]').textContent, /Models/);
    await d.click(d.q('[data-more-engine]'));
    await d.waitFor(() => d.w.location.hash === '#/engine', { what: 'Engine opened' });
    await d.settle(100);
    assert.equal(d.q('[data-agent-tab]'), null, 'Models from Classic stays Classic');
  });
});

test('phone, Classic mode: the classic bar is unchanged and More has no Classic group', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await phoneShell(d);
    await d.waitFor(() => bar(d), { what: 'tab bar' });
    assert.equal(d.q('[data-agent-tab]'), null);
    assert.ok(tabNames(d).includes('Chat') && tabNames(d).includes('Agents'), `classic tabs: ${tabNames(d).join(', ')}`);
    await d.click(d.byText('nav button', 'More'));
    await d.settle(150);
    assert.equal(d.q('[data-more-page]'), null);
  });
});
