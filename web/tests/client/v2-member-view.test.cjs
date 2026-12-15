'use strict';
// What a MEMBER (not an administrator) sees on Models & connections (the old Engine page): the models read only, their own cloud accounts
// and services, their usage; no server addresses. Rendered in jsdom through Vite's SSR pipeline with a fetch stub (v2-dom-harness.cjs).
// Changed on purpose (2026-12-01 redesign): the page is "Models & connections" with three main sections (Models, Get a model,
// Connections) and the secondary areas (Auto-tune, Memory & idle, Usage) as quieter links; AI services moved here from Settings.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const MODELS = [
  { name: 'synth-test', sizeGB: 4.1, maxContext: 32768, loaded: true, failed: false, labels: ['chatFast'] },
  { name: 'gone-model', sizeGB: null, maxContext: null, loaded: false, failed: true, missingFile: true, labels: [] },
];
const routes = {
  '/api/models/installed': MODELS, '/api/models': MODELS, '/api/stats': { up: true },
  '/api/integrations/storage': { kind: 'nextcloud', baseUrl: 'http://internal-nextcloud:8080', corpusRoot: '/Diary' },
  '/api/providers/chatgpt': { state: 'not-connected' },
  '/api/providers': { providers: [{ id: 'p1', label: 'Cloud model', baseUrl: 'http://llama:8080/v1', defaultModel: 'm1' }] },
  '/api/routing-mode': { enabled: true, mode: 'local' },
  '/api/connectors': [],
};
const handler = (rel) => {
  for (const [prefix, body] of Object.entries(routes).sort((a, b) => b[0].length - a[0].length)) if (rel === prefix || rel.startsWith(`${prefix}?`) || rel.startsWith(`${prefix}/`)) return body;
  return undefined;
};
// The main sections are page navigation (buttons with aria-current), not tabs: no role="tab" whose aria-controls names a missing panel.
const tabs = (d) => d.qa('nav [data-section]').map((t) => t.textContent.trim());
const moreLinks = (d) => d.qa('nav [data-more]').map((b) => b.textContent.trim());
async function page(d) {
  const { invalidateModelReads } = await d.ssr('/src/shared/model-reads.ts');
  invalidateModelReads();
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  await d.mount(d.React.createElement(EngineSurface));
  await d.settle(120);
}

test('a member sees a read-only Models page: Models and Connections, Usage as a quieter link, a plain note, no change controls', async () => {
  await withDom(server, { role: 'member', hash: '#/engine', handler }, async (d) => {
    await page(d);
    assert.equal(d.q('[data-engine-pill-tabs]'), null, 'unified page has no 8-tab bar');
    assert.ok(d.q('[data-engine-section="models"]'), 'Models visible');
    assert.ok(d.q('[data-engine-section="connections"]'), 'Connections visible');
    assert.ok(d.q('[data-engine-toggle="usage"]'), 'Usage disclosure reachable');
    assert.equal(d.q('[data-engine-toggle="get"]'), null, 'Get a model hidden for member');
    assert.equal(d.q('[data-engine-toggle="autotune"]'), null, 'Auto-tune hidden for member');
    assert.equal(d.q('[data-engine-toggle="memory"]'), null, 'Memory & idle hidden for member');
    assert.match(d.text(), /Models & connections/);
    assert.match(d.text(), /Only an administrator can add or change them\./);
    assert.doesNotMatch(d.text(), /Local engine|classic Models page/);
    // A row opens to its details, read only.
    await d.click(d.q('[data-model="synth-test"] button'));
    assert.match(d.q('[data-model="synth-test"]').textContent, /32K/);
    assert.equal(d.q('button[aria-label^="Unload"]'), null);
    assert.equal(d.q('button[aria-label^="Delete"]'), null);
    assert.equal(d.byText('button', 'Set role'), undefined);
    // The not-found group is there, folded, and offers no clean-up to a member.
    assert.match(d.text(), /Not found by the app/);
    await d.click(d.q('button[aria-controls="v2-models-notFound-list"]'));
    assert.match(d.text(), /gone-model/);
    assert.equal(d.byText('button', 'from the list'), undefined);
  });
});

test('an administrator gets Models, Get a model and Connections, and Auto-tune, Memory & idle and Usage as secondary links', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    await page(d);
    assert.equal(d.q('[data-engine-pill-tabs]'), null, 'unified page has no 8-tab bar');
    assert.ok(d.q('[data-engine-section="models"]'));
    assert.ok(d.q('[data-engine-section="connections"]'));
    assert.ok(d.q('[data-engine-toggle="get"]'));
    assert.ok(d.q('[data-engine-toggle="ai"]'));
    assert.ok(d.q('[data-engine-toggle="autotune"]'));
    assert.ok(d.q('[data-engine-toggle="memory"]'));
    assert.ok(d.q('[data-engine-toggle="usage"]'));
    assert.match(d.text(), /Models & connections/);
    assert.doesNotMatch(d.text(), /Local engine/);
  });
});

test('a member does not send the admin-only requests, and a member deep link to an admin area falls back to Models', async () => {
  for (const hash of ['#/engine', '#/engine/machines', '#/engine/autotune', '#/engine/downloads', '#/engine/memory']) {
    await withDom(server, { role: 'member', hash, handler }, async (d) => {
      await page(d);
      const urls = d.requests.map((r) => r.url);
      assert.equal(urls.some((u) => /^\/api\/(model-manager|models\/(machines|autotune|inference-budget|idle-unload)|auto-roles)/.test(u)), false, `${hash}: ${urls.join(' ')}`);
      assert.ok(d.q('[data-engine-section="models"]'), hash);
      assert.equal(d.q('[data-engine-get-panel]'), null, `${hash}: admin Get panel never opens for member`);
    });
  }
});

for (const [role, shows] of [['member', false], ['admin', true]]) {
  test(`Connections: a ${role} sees the service row; its server address is ${shows ? 'shown' : 'hidden'} (#3480)`, async () => {
    await withDom(server, { role, hash: '#/engine/connections', handler }, async (d) => {
      await page(d);
      assert.match(d.text(), /Cloud model/, 'the provider row itself shows');
      assert.equal(/llama:8080/.test(d.text()), shows);
      assert.equal(/Machines/.test(d.text()), shows, 'machines are for administrators');
    });
  });
  test(`Settings > Integrations: storage address ${shows ? 'shown to' : 'hidden from'} a ${role}; AI services point to Models & connections`, async () => {
    await withDom(server, { role, handler }, async (d) => {
      const { IntegrationsPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
      await d.mount(d.React.createElement(IntegrationsPane));
      await d.settle(120);
      assert.equal(/internal-nextcloud/.test(d.text()), shows);
      assert.match(d.text(), /now live on Models & connections/);
      await d.click(d.byText('button', 'Open Models & connections'));
      assert.equal(d.w.location.hash, '#/engine/connections');
    });
  });
}
