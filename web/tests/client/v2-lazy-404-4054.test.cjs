'use strict';
// #4054: a page asks for the coding-agent list only when a list is about to be shown, #/settings/tokens lands on Service tokens,
// and a Settings page never shows one heading twice.
if (!globalThis.DOMRect) {
  globalThis.DOMRect = class {
    constructor(x = 0, y = 0, w = 0, h = 0) {
      this.x = x; this.y = y; this.width = w; this.height = h;
      this.top = y; this.left = x; this.right = x + w; this.bottom = y + h;
    }
  };
}
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openSettingsNav } = require('./settings-nav-helper.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const HARNESS = { id: 'h1', label: 'Coder', available: true, signedIn: true, localEndpoint: false, authModes: ['cli_login'], reason: null };

const handler = (rel) => {
  if (rel === '/api/features') return { flags: { agents: true, codeHarness: true, aiPane: true, aiProviders: true } };
  if (rel === '/api/code/harnesses') return { harnesses: [HARNESS] };
  return json({}, 404);
};

const asked = (d) => d.requests.filter((r) => r.url.startsWith('/api/code/harnesses')).length;

async function ready(d) {
  if (!globalThis.window.DOMRect) globalThis.window.DOMRect = globalThis.DOMRect;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  d.w.localStorage.clear();
}

async function mountSettings(d) {
  await ready(d);
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(Host));
  await d.settle(250);
}

const phone = (d) => { d.w.matchMedia = (q) => ({ matches: /max-width:\s*767px/.test(q), media: q, addEventListener() {}, removeEventListener() {} }); };

test('a wide screen asks for the coding agents on the Providers page, where the list is shown, and on no other page', async () => {
  await withDom(server, { hash: '#/settings/general', handler }, async (d) => {
    await mountSettings(d);
    assert.equal(asked(d), 0);
    await openSettingsNav(d, 'providers');
    await d.waitFor(() => asked(d) === 1, { what: 'the list asked for once' });
  });
});

test('on a phone, Accounts & AI asks for the coding agents only when their section is opened', async () => {
  await withDom(server, { hash: '#/settings/accounts-ai', handler }, async (d) => {
    phone(d);
    await mountSettings(d);
    assert.equal(asked(d), 0);
    await d.click(d.q('[data-section-toggle="agent-providers"]'));
    await d.settle(200);
    assert.equal(asked(d), 1);
    await d.click(d.q('[data-section-toggle="agent-providers"]'));
    await d.settle(100);
    assert.ok(d.q('[data-section-toggle="agent-providers"]').textContent.includes('1'), 'the closed section keeps the count it learned');
  });
});

/** The Agents home draws its composer only for a server with agent routes. */
const agentsHandler = (rel) => {
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: Date.now() } };
  if (rel.startsWith('/api/agents/feed')) return { items: [], next: null };
  if (rel.startsWith('/api/agents/runs')) return { runs: [] };
  if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
  return handler(rel);
};

test('the Agents home asks for the coding agents only when a picker is opened', async () => {
  await withDom(server, { hash: '#/agents', handler: agentsHandler }, async (d) => {
    await ready(d);
    globalThis.ResizeObserver ??= class { observe() {} unobserve() {} disconnect() {} };
    d.w.ResizeObserver ??= globalThis.ResizeObserver;
    const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
    const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
    const h = d.React.createElement;
    await d.mount(h(AreasProvider, null, h(UnfinishedProvider, null, h(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, h(ActiveTasksProvider, null, h(AgentsSurface))))));
    const opener = await d.waitFor(() => d.q('[data-bare-plus]'), { what: 'the composer + menu' });
    await d.settle(200);
    assert.equal(asked(d), 0);
    await d.click(opener);
    await d.settle(200);
    assert.equal(asked(d), 1);
  });
});

test('#/settings/tokens lands on Service tokens', async () => {
  await withDom(server, { hash: '#/settings/tokens', handler }, async (d) => {
    await mountSettings(d);
    assert.equal(d.w.location.hash, '#/settings/service-tokens');
    assert.equal(d.q('[data-settings-page-btn="service-tokens"]').getAttribute('aria-current'), 'page');
  });
  await withDom(server, { hash: '#/settings/tokens', handler }, async (d) => {
    phone(d);
    await mountSettings(d);
    assert.equal(d.w.location.hash, '#/settings/accounts-ai#service-tokens');
    assert.equal(d.q('[data-section-toggle="service-tokens"]').getAttribute('aria-expanded'), 'true');
  });
});

test('no Settings page shows the same heading twice', async () => {
  for (const group of ['chat-assistant', 'agents-automation', 'appearance', 'privacy-data', 'system']) {
    await withDom(server, { hash: `#/settings/${group}`, handler }, async (d) => {
      phone(d);
      await mountSettings(d);
      // The shortcut list under Keybindings is grouped by the area it works in ("Chat"), which may name a page too.
      const headings = d.qa('[data-settings-page] .sbody h1, [data-settings-page] .sbody h2, [data-settings-page] .sbody h3')
        .filter((n) => !(n.tagName === 'H3' && n.closest('[data-settings-section="keybindings"]')))
        .map((n) => n.textContent.trim()).filter(Boolean);
      assert.ok(headings.length > 0, group);
      assert.deepEqual(headings.filter((x, i) => headings.indexOf(x) !== i), [], `${group}: ${headings.join(' | ')}`);
    });
  }
});
