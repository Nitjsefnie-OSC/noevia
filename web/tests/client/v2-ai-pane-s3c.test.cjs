'use strict';
// S3c AI pane (plan 2026-12-02-single-pane-models-providers §2, §6.7): the provider detail pane in T3 Code's anatomy (header with version and
// advisory, Status, Display name, Setup with Test connection and a write-only key, Models split into chat and helper models, Delete for a
// provider that is not the default), auto-save on commit with an undo notice, the scope sentence with real machine names and device tabs, and
// the read-only member view.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const DRIVERS = { drivers: [
  { id: 'noevia-engine', label: 'Noevia engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false },
  { id: 'openai', label: 'Cloud API', icon: 'cloud', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: true },
  { id: 'openai-compatible', label: 'OpenAI-compatible address', icon: 'server', featured: true, defaultBaseUrl: null, defaultPort: 8000, fields: [], keyRequired: false },
] };

const MACHINES = {
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', address: '127.0.0.1', services: [] },
    { id: 'modelhost', engineHost: true, roles: ['engine'], name: 'MODELHOST', address: 'http://10.250.0.133:18000', services: [] },
  ],
  services: [],
  health: { machines: { web: 'up', modelhost: 'up' } },
};

function fixture() {
  let providers = [
    { id: 'p-engine', label: 'Primary engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
    { id: 'p-cloud', label: 'Cloud account', baseUrl: 'https://api.example.test/v1', apiKeyMasked: 'sk-…1234', driver: 'openai', machineId: 'web', enabled: true },
    { id: 'p-lan', label: 'LAN engine', baseUrl: 'http://10.0.0.42:8888/v1', driver: 'openai-compatible', machineId: 'modelhost', enabled: true, accentColor: null },
  ];
  const status = () => ({ providers: [
    { id: 'p-engine', status: 'ready', checkedAt: Date.now(), version: '5f60181', versionAdvisory: 'A newer engine build is available.', models: [
      { id: 'chat-26b', kind: 'chat' },
      { id: 'broken-8b', kind: 'chat', failed: true, failedReason: 'The engine stopped while loading it (exit code 1).' },
      { id: 'dspark-chat-26b', kind: 'drafter' },
      { id: 'embed-small', kind: 'embedding' },
    ] },
    { id: 'p-cloud', status: 'ready', checkedAt: Date.now(), models: [{ id: 'cloud-chat', kind: 'chat' }] },
    { id: 'p-lan', status: 'ready', checkedAt: Date.now(), models: [] },
  ] });
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers' && method === 'GET') return { providers };
    if (rel === '/api/providers/drivers') return DRIVERS;
    if (rel.startsWith('/api/providers/status')) return status();
    if (rel === '/api/models/machines') return MACHINES;
    if (rel === '/api/providers/test' && method === 'POST') {
      return String(body.baseUrl).includes('unreachable') ? json({ error: 'fetch failed' }, 502) : { ok: true, models: ['m1'] };
    }
    const m = /^\/api\/providers\/([^/]+)$/.exec(rel);
    if (m && method === 'PUT') {
      providers = providers.map((p) => (p.id === m[1] ? { ...p, ...body, apiKey: undefined } : p));
      return providers.find((p) => p.id === m[1]);
    }
    if (m && method === 'DELETE') { providers = providers.filter((p) => p.id !== m[1]); return { ok: true }; }
    return undefined;
  };
  return { handler };
}

async function open(d, role = 'admin') {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
  await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiSurface)));
  // Wait for what main already draws (the list and the detail heading), then each test asserts the S3c parts.
  await d.waitFor(() => d.q('[data-provider-row]') && d.q('[data-provider-detail] h3'), { what: `${role} detail pane` });
}

const key = (d, el, k) => d.act(async () => { el.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: k, bubbles: true })); });
const blur = (d, el) => d.act(async () => { el.dispatchEvent(new d.w.FocusEvent('focusout', { bubbles: true })); });

test('scope sentence names the real machine, device tabs split providers by machine, never "This machine"', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: fixture().handler }, async (d) => {
    await open(d);
    const sentence = () => [...(d.q('[data-scope-sentence]')?.children ?? [])].map((n) => n.textContent).join(' ');
    assert.equal(sentence(), 'Applying settings for All projects on MODELHOST');
    assert.deepEqual(d.qa('[data-device-tab]').map((b) => b.textContent), ['MODELHOST', 'Apphost']);
    assert.equal(d.q('#ai-devices-label')?.textContent, 'Machines', 'the machine switch is labelled, so it does not read as page tabs');
    assert.deepEqual(d.qa('[data-provider-row]').map((r) => r.getAttribute('data-provider-row')), ['p-engine', 'p-lan']);
    await d.click(d.q('[data-device-tab="Apphost"]'));
    await d.waitFor(() => sentence() === 'Applying settings for All projects on Apphost', { what: 'web host sentence' });
    assert.deepEqual(d.qa('[data-provider-row]').map((r) => r.getAttribute('data-provider-row')), ['p-cloud'], 'a cloud provider sits under the web host');
    assert.equal(d.q('[data-provider-title]').textContent, 'Cloud account');
    assert.doesNotMatch(d.text(), /This machine|This server/);
  });
});

test('default engine detail: version, advisory, read-only setup, no delete, chat models with a failed load, helpers folded', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: fixture().handler }, async (d) => {
    await open(d);
    const pane = d.q('[data-provider-detail]');
    assert.match(pane.querySelector('h3').textContent, /Primary engine\s*5f60181/);
    assert.match(d.q('[data-provider-advisory]').textContent, /newer engine build/);
    assert.equal(d.q('[data-provider-field]'), null, 'the server refuses edits to the default row, so nothing is editable');
    assert.equal(d.q('[data-provider-delete]'), null);
    assert.equal(d.q('[data-provider-address]').textContent, 'http://10.250.0.133:18000/v1');
    const chat = d.q('[data-models-group="chat"]');
    assert.deepEqual([...chat.querySelectorAll('[data-provider-model]')].map((li) => li.getAttribute('data-provider-model')), ['chat-26b', 'broken-8b']);
    const broken = d.q('[data-provider-model="broken-8b"]');
    assert.equal(broken.getAttribute('data-model-failed'), 'true');
    assert.match(broken.textContent, /Failed to load/);
    assert.match(broken.querySelector('[data-slot="badge"]').className, /text-danger/, 'a failed load is an error badge, not a warning');
    assert.match(broken.textContent, /exit code 1/);
    assert.equal(d.q('[data-models-group="helpers"]'), null, 'helpers start folded');
    await d.click(d.q('[data-models-helpers-toggle]'));
    const helpers = d.q('[data-models-group="helpers"]');
    assert.match(helpers.textContent, /Speeds up chat-26b/);
    assert.match(helpers.textContent, /embed-small/);
  });
});

test('display name auto-saves on Enter with only that field, and Undo puts the old name back', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: fixture().handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-provider-row="p-lan"]'));
    await d.settle();
    assert.ok(d.q('[data-provider-field="label"]'), 'the display name is an auto-saving field');
    assert.equal(d.q('[data-provider-save]'), null);
    const input = d.q('[data-provider-field="label"]');
    await d.setValue(input, 'Garage engine');
    await key(d, input, 'Enter');
    await d.waitFor(() => d.q('[data-undo-toast]'), { what: 'undo notice' });
    const puts = () => d.requests.filter((r) => r.method === 'PUT' && r.url === '/api/providers/p-lan');
    assert.deepEqual(puts()[0].body, { label: 'Garage engine' });
    await d.waitFor(() => d.q('[data-provider-row="p-lan"]').textContent.includes('Garage engine'), { what: 'list shows new name' });
    await d.click(d.q('[data-undo]'));
    await d.waitFor(() => puts().length === 2 && d.q('[data-provider-row="p-lan"]').textContent.includes('LAN engine'), { what: 'undo restores' });
    assert.deepEqual(puts()[1].body, { label: 'LAN engine' });
  });
});

test('address saves on blur; Test connection reports the model count or the error; a typed key is sent once and cleared', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: fixture().handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-provider-row="p-lan"]'));
    await d.settle();
    assert.ok(d.q('[data-provider-test]'), 'Setup has Test connection');
    await d.click(d.q('[data-provider-test]'));
    await d.waitFor(() => d.q('[data-provider-test-result="ok"]'), { what: 'test ok' });
    assert.equal(d.q('[data-provider-test-result]').textContent, 'Connected. 1 model found.');
    const test1 = d.requests.find((r) => r.url === '/api/providers/test');
    assert.deepEqual(test1.body, { baseUrl: 'http://10.0.0.42:8888/v1', providerId: 'p-lan' });

    const addr = d.q('[data-provider-field="baseUrl"]');
    await d.setValue(addr, 'http://unreachable.lan:8888/v1');
    await d.click(d.q('[data-provider-test]'));
    await d.waitFor(() => d.q('[data-provider-test-result="error"]'), { what: 'test error' });
    assert.equal(d.q('[data-provider-test-result]').textContent, 'Could not connect.');
    await blur(d, d.q('[data-provider-field="baseUrl"]'));
    await d.waitFor(() => d.requests.some((r) => r.method === 'PUT' && r.body && r.body.baseUrl === 'http://unreachable.lan:8888/v1'), { what: 'address PUT' });

    const keyInput = d.q('[data-provider-field="apiKey"]');
    assert.equal(keyInput.type, 'password');
    await d.setValue(keyInput, 'sk-new-secret-9999');
    await key(d, keyInput, 'Enter');
    await d.waitFor(() => d.q('[data-undo-toast]')?.textContent.includes('API key saved'), { what: 'key saved' });
    assert.ok(d.requests.some((r) => r.method === 'PUT' && r.body && r.body.apiKey === 'sk-new-secret-9999' && Object.keys(r.body).length === 1));
    assert.equal(d.q('[data-provider-field="apiKey"]').value, '', 'the key is not kept in the field');
    assert.equal(d.q('[data-undo]'), null, 'a key cannot be undone');
  });
});

test('accent shows only when the server stores it; delete asks first and removes the row', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: fixture().handler }, async (d) => {
    await open(d);
    assert.ok(d.q('[data-device-tab="Apphost"]'), 'device tabs are drawn');
    await d.click(d.q('[data-device-tab="Apphost"]'));
    await d.waitFor(() => d.q('[data-provider-field="label"]')?.value === 'Cloud account', { what: 'cloud detail' });
    assert.equal(d.q('[data-provider-accent]'), null, 'no accentColor on the row: the server cannot store it');
    await d.click(d.q('[data-device-tab="MODELHOST"]'));
    await d.click(d.q('[data-provider-row="p-lan"]'));
    await d.waitFor(() => d.q('[data-provider-accent="ink"]'), { what: 'accent swatches' }).catch(() => {});
    assert.deepEqual(d.qa('[data-provider-accent]').map((b) => b.getAttribute('data-provider-accent')), ['brand', 'ink', 'grey'], 'no status colours (green, amber, red) as list accents');
    await d.click(d.q('[data-provider-accent="ink"]'));
    await d.waitFor(() => d.q('[data-provider-accent-dot]'), { what: 'row accent dot' });
    assert.ok(d.requests.some((r) => r.method === 'PUT' && r.body && r.body.accentColor === 'ink'));

    await d.click(d.q('[data-provider-delete]'));
    await d.waitFor(() => d.q('[data-provider-delete-dialog]'), { what: 'confirm dialog' });
    assert.equal(d.requests.filter((r) => r.method === 'DELETE').length, 0, 'nothing deleted before confirming');
    await d.click(d.q('[data-provider-delete-confirm]'));
    await d.waitFor(() => !d.q('[data-provider-row="p-lan"]'), { what: 'row removed' });
    assert.ok(d.requests.some((r) => r.method === 'DELETE' && r.url === '/api/providers/p-lan'));
  });
});

test('member: the AI pane is offered read-only with "Limited permissions" and no edit, add, discover or delete controls', async () => {
  const { handler } = fixture();
  const member = (rel, method, body) => (rel === '/api/models/machines' ? json({ error: 'Administrator access is required.' }, 403) : handler(rel, method, body));
  await withDom(server, { role: 'member', hash: '#/ai', handler: member }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AiAvailabilityProvider, useAiAvailable } = await d.ssr('/src/v2/data/ai-availability.tsx');
    const { surfaceVisible } = await d.ssr('/src/v2/lib/unfinished-model.ts');
    const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    function Probe() {
      const avail = useAiAvailable();
      return d.React.createElement('div', null, d.React.createElement('span', { 'data-avail': String(avail) }), d.React.createElement(AiSurface));
    }
    await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiAvailabilityProvider, null, d.React.createElement(Probe))));
    await d.waitFor(() => d.q('[data-avail]') && d.requests.some((r) => r.url === '/api/features'), { what: 'availability settled' });
    await d.settle(200);
    assert.equal(d.q('[data-avail]').getAttribute('data-avail'), 'true', 'a member is offered the AI pane');
    await d.waitFor(() => d.q('[data-provider-limited]'), { what: 'member read-only pane' });
    assert.equal(surfaceVisible('ai', { unfinished: false, agentsAvailable: false, isAdmin: false, diaryEnabled: true, aiAvailable: true }), true);
    assert.match(d.q('[data-provider-limited]').textContent, /Limited permissions/);
    assert.equal(d.q('[data-scope-machine]'), null, 'no machines list for a member: no machine id shown as a name');
    assert.equal(d.q('[data-provider-machine]'), null);
    for (const sel of ['[data-provider-field]', '[data-provider-delete]', '[data-provider-toggle]', '[data-provider-test]', '[data-add-provider-btn]', '[data-discover-btn]']) {
      assert.equal(d.q(sel), null, `${sel} is hidden for a member`);
    }
    await d.click(d.q('[data-provider-row="p-lan"]'));
    await d.waitFor(() => d.q('[data-provider-title]').textContent === 'LAN engine', { what: 'member selects a row' });
    assert.equal(d.q('[data-provider-field]'), null);
    // A boolean, not the node: a failing assert would print the whole jsdom element and run the test process out of memory.
    assert.equal(d.q('[data-provider-address]') !== null, false, 'a member sees no provider address');
    assert.doesNotMatch(d.text(), /10\.250\.0\.133|http:\/\//, 'no address text anywhere in the member view');
    assert.equal(d.requests.filter((r) => r.method !== 'GET').length, 0, 'a member sends no writes');
  });
});
