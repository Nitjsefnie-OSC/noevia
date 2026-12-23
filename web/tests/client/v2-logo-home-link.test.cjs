'use strict';
// Owner request (PB99): the top-left Noevia logo (now the phone's More sheet; a computer has no logo, its slim menu's first entry is home) is a real <a href>
// link to the app's default landing (Agents home, or Chat when Agents is off), with localized "Noevia home"
// aria-label and a visible focus ring. jsdom through Vite SSR with a fetch stub; synthetic data only.
if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const now = Date.now();

function makeHandler({ agents = true, workspaces = false } = {}) {
  return (rel) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', title: 'Synthetic chat', updatedAt: now, createdAt: 1 }] };
    if (rel === '/api/features') return { flags: { agents, ...(workspaces ? { workspaceHermes: true } : {}) }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return agents ? { needsYou: 0, unread: 0, running: 0, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } } : undefined;
    if (rel.startsWith('/api/agents/runs')) return { runs: [] };
    if (rel.startsWith('/api/agents/settings')) return { paused: false, fullAuto: false, dailyTokenCap: 0, usedToday: 0, runTokenCap: 0, maxRunSecs: 0 };
    if (rel.startsWith('/api/agents/feed')) return { items: [], next: null };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel.startsWith('/api/diary')) return { entries: [], enabled: true };
    if (rel === '/app/hermes/' && workspaces) {
      return new Response('<!doctype html><title>Hermes</title>', { status: 200, headers: { 'content-type': 'text/html', 'x-noevia-workspace': 'hermes' } });
    }
    return undefined;
  };
}

async function mountShell(d, { mobile = false } = {}) {
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
  if (mobile) {
    d.w.matchMedia = (q) => ({ matches: q === '(max-width: 767px)', addEventListener() {}, removeEventListener() {} });
  }
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const h = d.React.createElement;
  await d.mount(h(UnfinishedProvider, null, h(WorkspaceProvider, null, h(ActiveTasksProvider, null, h(AgentsAvailabilityProvider, null, h(AppShell))))));
  await d.settle(200);
}

test('phone: the Noevia logo link (the first row of More, with the apps) is a real <a href="#/agents"> link and clicking it navigates home from Chat, Diary and Settings', async () => {
  const handler = makeHandler({ agents: true, workspaces: true });
  for (const startHash of ['#/chat', '#/diary', '#/settings']) {
    await withDom(server, { role: 'admin', hash: startHash, handler }, async (d) => {
      await mountShell(d, { mobile: true });
      assert.equal(d.q('nav[data-rail-mode]'), null, `${startHash}: desktop rail is absent on phone`);
      // L38 PR 4: a phone has no workspace row at the top; the Noevia logo link is the first row of More, with the apps.
      await d.click(await d.waitFor(() => d.q('button[data-phone-tab="more"]'), { what: 'the More tab' }));
      const link = await d.waitFor(() => {
        const el = d.q('[data-more-sheet] a[data-workspace="noevia"][data-brand-home]');
        return el && el.getAttribute('href') === '#/agents' ? el : null;
      }, { what: `phone Noevia logo link settling to #/agents from ${startHash}` });
      assert.equal(link.tagName, 'A');
      assert.equal(link.getAttribute('href'), '#/agents', `${startHash}: links to Agents home`);
      assert.equal(link.getAttribute('aria-label'), 'Noevia home', `${startHash}: accessible label`);
      assert.ok(link.querySelector('svg.workspace-mark'), `${startHash}: contains NoeviaMark`);
      await d.click(link);
      await d.waitFor(() => d.w.location.hash === '#/agents', { what: `phone hash -> #/agents from ${startHash}` });
    });
  }
});

test('all 9 shell locales define shell.nav.homeLink', () => {

  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  for (const loc of locales) {
    const src = fs.readFileSync(path.join(V2, 'i18n', 'shell', `${loc}.ts`), 'utf8');
    const m = src.match(/"shell\.nav\.homeLink":\s*"([^"]+)"/);
    assert.ok(m && m[1].trim().length > 0, `${loc} defines shell.nav.homeLink`);
    if (loc === 'en-GB') assert.equal(m[1], 'Noevia home');
  }
});
