'use strict';
// web#315: with rs#946 the server leaves `baseUrl` and `apiKeyMasked` out of default and shared provider rows for members. The client
// must still parse and draw a member's list: no "undefined", no crash, no blank row. An administrator's list is unchanged.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const load = (rel) => {
  const exportsObject = {};
  const src = fs.readFileSync(path.join(__dirname, '../..', rel), 'utf8');
  vm.runInNewContext(ts.transpileModule(src, { compilerOptions: { module: ts.ModuleKind.CommonJS } }).outputText, { exports: exportsObject, require, URL });
  return exportsObject;
};

// What rs#946 sends a member: no address and no masked key on the default and the shared rows; the member's own row keeps both.
const MEMBER_ROWS = [
  { id: 'p-engine', label: 'Primary engine', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
  { id: 'p-shared', label: 'Shared cloud', shared: true, driver: 'openai', enabled: true },
  { id: 'p-own', label: 'My cloud', baseUrl: 'https://api.openai.com/v1', apiKeyMasked: 'sk-…9876', driver: 'openai', enabled: true },
];
const ADMIN_ROWS = [
  { id: 'p-engine', label: 'Primary engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
  { id: 'p-shared', label: 'Shared cloud', baseUrl: 'https://api.anthropic.com/v1/', apiKeyMasked: 'sk-…1234', shared: true, driver: 'openai', enabled: true },
];

test('parseProviders accepts member rows without an address or masked key, keeps admin rows as sent, and still rejects bad shapes', () => {
  const { parseProviders } = load('src/shared/settings-data.ts');
  const member = { providers: MEMBER_ROWS };
  assert.doesNotThrow(() => parseProviders(member), 'a member list without baseUrl/apiKeyMasked parses');
  assert.equal(parseProviders(member), member);
  const admin = { providers: ADMIN_ROWS };
  assert.equal(parseProviders(admin), admin, 'an admin list is returned unchanged');
  for (const bad of [{ providers: [{ id: 'x', label: 'X', baseUrl: 42 }] }, { providers: [{ id: 'x', label: 'X', apiKeyMasked: 7 }] }, { providers: [{ id: 'x' }] }]) {
    assert.throws(() => parseProviders(bad), /invalid connections response/);
  }
});

test('account cards only take a row whose address the server sent; a shared row without one stays listed under other services', () => {
  const { ACCOUNT_PRESETS, accountProvider, otherProviders } = load('src/v2/lib/provider-accounts.ts');
  const openai = ACCOUNT_PRESETS.find((p) => p.id === 'openai');
  const anthropic = ACCOUNT_PRESETS.find((p) => p.id === 'anthropic');
  assert.equal(accountProvider(openai, MEMBER_ROWS)?.id, 'p-own');
  assert.equal(accountProvider(anthropic, MEMBER_ROWS), null);
  assert.deepEqual(otherProviders(MEMBER_ROWS).map((p) => p.id), ['p-engine', 'p-shared'], 'no row disappears');
  assert.equal(accountProvider(anthropic, ADMIN_ROWS)?.id, 'p-shared', 'admin: unchanged');
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const statusOf = () => ({ providers: MEMBER_ROWS.map((p) => ({ id: p.id, status: 'ready', checkedAt: Date.now(), models: [{ id: `${p.id}-chat`, kind: 'chat' }] })) });

test('member: the AI pane lists and opens rows without an address, with no "undefined" and no error', async () => {
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers') return { providers: MEMBER_ROWS };
    if (rel.startsWith('/api/providers/status')) return statusOf();
    if (rel === '/api/providers/drivers') return { drivers: [] };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/ai', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
    await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiSurface)));
    // Main fails to parse this list; wait briefly for rows, then assert, so a regression fails on the assertion rather than a timeout.
    await d.waitFor(() => d.qa('[data-provider-row]').length === 3, { timeout: 5000, what: 'three provider rows' }).catch(() => {});
    assert.deepEqual(d.qa('[data-provider-row]').map((r) => r.getAttribute('data-provider-row')).sort(), ['p-engine', 'p-own', 'p-shared']);
    for (const id of ['p-engine', 'p-shared', 'p-own']) {
      await d.click(d.q(`[data-provider-row="${id}"]`));
      await d.waitFor(() => d.q('[data-provider-title]')?.textContent === MEMBER_ROWS.find((p) => p.id === id).label, { timeout: 5000, what: `${id} detail` }).catch(() => {});
      assert.equal(d.q('[data-provider-title]')?.textContent, MEMBER_ROWS.find((p) => p.id === id).label, `${id} opens`);
      assert.doesNotMatch(d.text(), /undefined|null/, `${id}: no "undefined" or "null" text`);
    }
    assert.equal(d.q('[data-provider-address]') !== null, false, 'members see no address');
  });
});

test('member: Models & connections draws every row, the account cards and the other-services list, without an error', async () => {
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: {} };
    if (rel === '/api/providers') return { providers: MEMBER_ROWS };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/engine', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ProvidersSection } = await d.ssr('/src/v2/shell/ProvidersSection.tsx');
    await d.mount(d.React.createElement(ProvidersSection));
    await d.waitFor(() => d.text().includes('Shared cloud') || d.q('[role="alert"]'), { timeout: 5000, what: 'list or error' }).catch(() => {});
    assert.equal(d.q('[role="alert"]') !== null, false, 'the list loads: no "could not load" alert');
    for (const p of MEMBER_ROWS) assert.ok(d.text().includes(p.label), `${p.label} is listed`);
    assert.doesNotMatch(d.text(), /undefined|null/, 'no "undefined" or "null" text');
    assert.ok(d.text().includes('sk-…9876'), "the member's own row still shows its masked key");
  });
});

test('admin: the AI pane still shows the address the server sends', async () => {
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers') return { providers: ADMIN_ROWS };
    if (rel.startsWith('/api/providers/status')) return { providers: ADMIN_ROWS.map((p) => ({ id: p.id, status: 'ready', checkedAt: Date.now(), models: [] })) };
    if (rel === '/api/providers/drivers') return { drivers: [] };
    if (rel === '/api/models/machines') return { machines: [{ id: 'modelhost', engineHost: true, roles: ['engine'], name: 'MODELHOST', services: [] }], services: [], health: { machines: {} } };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
    await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiSurface)));
    await d.waitFor(() => d.q('[data-provider-address]'), { timeout: 5000, what: 'admin address' }).catch(() => {});
    assert.equal(d.q('[data-provider-address]')?.textContent, 'http://10.250.0.133:18000/v1');
  });
});
