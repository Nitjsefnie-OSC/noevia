'use strict';
// Owner request (PB99): the top-left Noevia logo on the desktop rail and phone workspace bar is a real <a href>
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

test('desktop rail: top-left Noevia logo is a real <a href="#/agents"> link and clicking it navigates home from Chat, Diary and Settings', async () => {
  const handler = makeHandler({ agents: true });
  for (const startHash of ['#/chat', '#/diary', '#/settings']) {
    await withDom(server, { role: 'admin', hash: startHash, handler }, async (d) => {
      await mountShell(d);
      const link = await d.waitFor(() => {
        const el = d.q('nav[data-rail-mode] .side-head a.brand[data-brand-home]');
        return el && el.getAttribute('href') === '#/agents' ? el : null;
      }, { what: `desktop rail brand link settling to #/agents from ${startHash}` });
      assert.equal(link.tagName, 'A');
      assert.equal(link.getAttribute('href'), '#/agents', `${startHash}: links to Agents home`);
      assert.equal(link.getAttribute('aria-label'), 'Noevia home', `${startHash}: accessible label`);
      assert.ok(link.querySelector('svg.logo'), `${startHash}: contains NoeviaMark`);
      assert.match(link.textContent, /Noevia/);
      await d.click(link);
      await d.waitFor(
        () => d.w.location.hash === '#/agents' && d.q('nav[data-rail-mode]')?.getAttribute('data-rail-mode') === 'agents',
        { what: `hash -> #/agents and rail mode -> agents from ${startHash}` },
      );
      assert.equal(d.q('nav[data-rail-mode]').getAttribute('data-rail-mode'), 'agents', `${startHash}: rail switches to Agents home`);
    });
  }
});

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

test('WorkspaceBar: plain click from an embedded app still calls onPick, while middle-click and modifier-click leave the native link open', async () => {
  await withDom(server, {}, async (d) => {
    const { WorkspaceBar } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
    const picked = [];
    await d.mount(d.React.createElement(WorkspaceBar, {
      health: { noevia: true, hermes: true, n8n: false },
      active: 'hermes',
      onPick: (id) => picked.push(id),
      isMobile: true,
      homeHref: '#/agents',
      modeSwitch: d.React.createElement('div', { className: 'mode-switch' }),
    }));
    const link = d.q('a[data-workspace="noevia"]');
    assert.ok(link);
    assert.equal(link.getAttribute('href'), '#/agents');
    assert.equal(link.getAttribute('aria-label'), 'Noevia home');
    // Middle-click and Cmd-click must not be intercepted so opening in a new tab works natively.
    await d.act(async () => {
      const mid = new d.w.MouseEvent('click', { bubbles: true, cancelable: true, button: 1 });
      link.dispatchEvent(mid);
      assert.equal(mid.defaultPrevented, false, 'middle-click is not prevented');
      const cmd = new d.w.MouseEvent('click', { bubbles: true, cancelable: true, button: 0, metaKey: true });
      link.dispatchEvent(cmd);
      assert.equal(cmd.defaultPrevented, false, 'Cmd-click is not prevented');
    });
    assert.deepEqual(picked, [], 'modified/middle clicks do not trigger workspace switch');
    // Plain left-click while in Hermes returns to Noevia via onPick.
    await d.click(link);
    assert.deepEqual(picked, ['noevia']);
  });
});

test('when Agents is off for the account, the logo link targets Chat (default landing) instead of Agents', async () => {
  const handler = makeHandler({ agents: false });
  for (const startHash of ['#/diary', '#/settings']) {
    await withDom(server, { role: 'member', hash: startHash, handler }, async (d) => {
      await mountShell(d);
      const link = await d.waitFor(() => {
        const el = d.q('nav[data-rail-mode] .side-head a.brand[data-brand-home]');
        return el && el.getAttribute('href') === '#/chat' ? el : null;
      }, { what: `brand link settling to #/chat from ${startHash}` });
      await d.click(link);
      await d.waitFor(() => d.w.location.hash === '#/chat', { what: `hash -> #/chat from ${startHash}` });
    });
  }
});

test('focus ring styles and all 9 shell locales define shell.nav.homeLink', () => {
  const tokens = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8');
  assert.match(tokens, /\.brand\s*\{[^}]*text-decoration:\s*none/, '.brand removes default link underline');
  assert.match(tokens, /\.brand:focus-visible\s*\{[^}]*outline:\s*2px solid var\(--accent\)/, '.brand has a visible focus ring');
  const wb = fs.readFileSync(path.join(V2, 'shell', 'WorkspaceBar.tsx'), 'utf8');
  assert.match(wb, /focus-visible:ring-2 focus-visible:ring-ring/, 'WorkspaceBar logo link has a visible focus ring');

  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  for (const loc of locales) {
    const src = fs.readFileSync(path.join(V2, 'i18n', 'shell', `${loc}.ts`), 'utf8');
    const m = src.match(/"shell\.nav\.homeLink":\s*"([^"]+)"/);
    assert.ok(m && m[1].trim().length > 0, `${loc} defines shell.nav.homeLink`);
    if (loc === 'en-GB') assert.equal(m[1], 'Noevia home');
  }
});
