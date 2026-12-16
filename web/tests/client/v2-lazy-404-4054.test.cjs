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

test('Accounts & AI asks for the coding agents only when their section is opened', async () => {
  await withDom(server, { hash: '#/settings/accounts-ai', handler }, async (d) => {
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

test('the Agents home asks for the coding agents only when a picker is opened', async () => {
  await withDom(server, { hash: '#/agents', handler }, async (d) => {
    await ready(d);
    const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
    const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
    const h = d.React.createElement;
    await d.mount(h(AreasProvider, null, h(UnfinishedProvider, null, h(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, h(ActiveTasksProvider, null, h(AgentsSurface))))));
    await d.settle(400);
    assert.equal(asked(d), 0);
    const opener = d.q('[data-draft-provider]') ?? d.q('[data-bare-plus]');
    assert.ok(opener, 'the home has a composer with a picker');
    await d.click(opener);
    await d.settle(200);
    assert.equal(asked(d), 1);
  });
});

test('#/settings/tokens lands on Service tokens', async () => {
  await withDom(server, { hash: '#/settings/tokens', handler }, async (d) => {
    await mountSettings(d);
    assert.equal(d.w.location.hash, '#/settings/accounts-ai#service-tokens');
    assert.equal(d.q('[data-section-toggle="service-tokens"]').getAttribute('aria-expanded'), 'true');
  });
});

test('no Settings page shows the same heading twice', async () => {
  for (const group of ['chat-assistant', 'agents-automation', 'appearance', 'privacy-data', 'system']) {
    await withDom(server, { hash: `#/settings/${group}`, handler }, async (d) => {
      await mountSettings(d);
      const headings = d.qa('[data-settings-page] .sbody h1, [data-settings-page] .sbody h2, [data-settings-page] .sbody h3').map((n) => n.textContent.trim()).filter(Boolean);
      assert.ok(headings.length > 0, group);
      assert.deepEqual(headings.filter((x, i) => headings.indexOf(x) !== i), [], `${group}: ${headings.join(' | ')}`);
    });
  }
});
