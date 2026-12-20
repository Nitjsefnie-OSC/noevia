'use strict';
// #3503 / #4401: Web client adopts explicit provider `kind` field.
// - Explicit `row.kind` takes precedence over `baseUrl` host matching in `provider-accounts.ts`.
// - Legacy rows without `kind` still fall back to `hostOf(baseUrl)`.
// - Member rows missing `baseUrl` (rs#946) stay in `otherProviders`.
// - Vendor cards in `EngineConnections.tsx` send explicit `kind` on POST /api/providers,
//   POST /api/providers/test, and PUT /api/providers/:id.
// - Zero keys are written to localStorage or sessionStorage.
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
  vm.runInNewContext(
    ts.transpileModule(src, { compilerOptions: { module: ts.ModuleKind.CommonJS } }).outputText,
    { exports: exportsObject, require, URL },
  );
  return exportsObject;
};

const presetById = (presets, id) => {
  const p = presets.find((x) => x.id === id);
  assert.ok(p, `preset ${id} exists`);
  return p;
};

test('accountProvider prefers explicit kind over baseUrl host and falls back to host for legacy rows', () => {
  const { ACCOUNT_PRESETS, accountProvider, otherProviders } = load('src/v2/lib/provider-accounts.ts');
  const anthropic = presetById(ACCOUNT_PRESETS, 'anthropic');
  const openai = presetById(ACCOUNT_PRESETS, 'openai');
  const google = presetById(ACCOUNT_PRESETS, 'google');
  const openrouter = presetById(ACCOUNT_PRESETS, 'openrouter');

  const rows = [
    // Explicit kind on a custom proxy host MUST match the anthropic card.
    { id: 'p-anth-proxy', label: 'Anthropic proxy', kind: 'anthropic', baseUrl: 'https://proxy.example.com/anthropic', apiKeyMasked: 'sk-ant-…1111' },
    // Explicit openai-compatible on api.openai.com MUST NOT match the OpenAI card.
    { id: 'p-oai-compat', label: 'Custom OpenAI-compat', kind: 'openai-compatible', baseUrl: 'https://api.openai.com/v1', apiKeyMasked: 'sk-…2222' },
    // Legacy row without kind MUST still match by host.
    { id: 'p-gemini-legacy', label: 'Legacy Gemini', baseUrl: 'https://generativelanguage.googleapis.com/v1beta/openai/', apiKeyMasked: 'AIza…3333' },
    // ChatGPT OAuth row MUST never match any API-key card even if baseUrl matches.
    { id: 'p-chatgpt', label: 'ChatGPT', kind: 'chatgpt-oauth', baseUrl: 'https://api.openai.com/v1' },
    // Shared member row with explicit kind but no baseUrl (rs#946) MUST NOT match a card.
    { id: 'p-or-noaddr', label: 'Shared OpenRouter', kind: 'openrouter', shared: true },
  ];

  assert.equal(accountProvider(anthropic, rows, true)?.id, 'p-anth-proxy', 'explicit kind matches even on custom host');
  assert.equal(accountProvider(openai, rows, true), null, 'explicit openai-compatible overrides api.openai.com host');
  assert.equal(accountProvider(google, rows, true)?.id, 'p-gemini-legacy', 'legacy row without kind matches by host');
  assert.equal(accountProvider(openrouter, rows, true), null, 'row without baseUrl is not matched onto a card');

  assert.deepEqual(
    otherProviders(rows, true).map((p) => p.id),
    ['p-oai-compat', 'p-or-noaddr'],
    'unmatched rows stay visible in otherProviders and chatgpt-oauth is excluded',
  );
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('EngineConnections vendor card sends explicit kind on POST /api/providers and POST /api/providers/test without touching web storage', async () => {
  const seen = [];
  let savedRows = [];
  const handler = (rel, method = 'GET', body) => {
    if (method !== 'GET') seen.push({ method, rel, body });
    if (rel === '/api/features') return { flags: { chatgptOAuth: false } };
    if (rel === '/api/providers' && method === 'GET') return { providers: savedRows };
    if (rel === '/api/providers' && method === 'POST') {
      const row = {
        id: 'p-anth-new',
        label: body.label,
        baseUrl: body.baseUrl,
        kind: body.kind,
        apiKeyMasked: 'sk-ant-…9999',
      };
      savedRows = [row];
      return row;
    }
    if (rel === '/api/providers/test' && method === 'POST') {
      return { ok: true, models: ['claude-sonnet-4-5'] };
    }
    if (rel === '/api/routing') return { mode: 'local', whenSensitive: 'local' };
    if (rel === '/api/models/machines') return { machines: [], services: [], health: { machines: {}, services: {} } };
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    d.w.localStorage.clear();
    d.w.sessionStorage.clear();

    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: [], roles: null }));
    await d.waitFor(() => d.q('li[data-account="anthropic"]'), { timeout: 5000, what: 'anthropic card' });
    const lsBefore = JSON.stringify(d.w.localStorage);
    const ssBefore = JSON.stringify(d.w.sessionStorage);

    await d.click(d.q('li[data-account="anthropic"] button'));
    await d.waitFor(() => d.q('li[data-account="anthropic"] form'), { timeout: 5000, what: 'anthropic form' });

    const keyInput = d.q('li[data-account="anthropic"] form input');
    const setter = Object.getOwnPropertyDescriptor(d.w.HTMLInputElement.prototype, 'value').set;
    await d.act(() => {
      setter.call(keyInput, 'sk-ant-test-synthetic-123456');
      keyInput.dispatchEvent(new d.w.Event('input', { bubbles: true }));
    });

    const submit = d.q('li[data-account="anthropic"] form button[type="submit"]');
    await d.click(submit);
    await d.waitFor(() => seen.some((r) => r.rel === '/api/providers/test'), { timeout: 5000, what: 'provider test call' });
    await d.settle(50);

    const createCall = seen.find((r) => r.method === 'POST' && r.rel === '/api/providers');
    const testCall = seen.find((r) => r.method === 'POST' && r.rel === '/api/providers/test');
    assert.ok(createCall, 'POST /api/providers was called');
    assert.ok(testCall, 'POST /api/providers/test was called');
    assert.equal(createCall.body.kind, 'anthropic', 'POST /api/providers includes explicit kind');
    assert.equal(testCall.body.kind, 'anthropic', 'POST /api/providers/test includes explicit kind');

    assert.equal(JSON.stringify(d.w.localStorage), lsBefore, 'connect writes zero keys to localStorage');
    assert.equal(JSON.stringify(d.w.sessionStorage), ssBefore, 'connect writes zero keys to sessionStorage');
    assert.ok(!JSON.stringify(d.w.localStorage).includes('sk-ant-test-synthetic-123456'), 'secret absent from localStorage');
    assert.ok(!JSON.stringify(d.w.sessionStorage).includes('sk-ant-test-synthetic-123456'), 'secret absent from sessionStorage');
  });
});

test('EngineConnections vendor card sends explicit kind on update test and PUT /api/providers/:id', async () => {
  const seen = [];
  const existing = {
    id: 'p-anth-1',
    label: 'Anthropic',
    kind: 'anthropic',
    baseUrl: 'https://api.anthropic.com/v1/',
    apiKeyMasked: 'sk-ant-…1234',
  };
  const handler = (rel, method = 'GET', body) => {
    if (method !== 'GET') seen.push({ method, rel, body });
    if (rel === '/api/features') return { flags: { chatgptOAuth: false } };
    if (rel === '/api/providers' && method === 'GET') return { providers: [existing] };
    if (rel === '/api/providers/test' && method === 'POST') return { ok: true, models: ['claude-sonnet-4-5'] };
    if (rel === '/api/providers/p-anth-1' && method === 'PUT') return { ...existing, apiKeyMasked: 'sk-ant-…5678' };
    if (rel === '/api/routing') return { mode: 'local', whenSensitive: 'local' };
    if (rel === '/api/models/machines') return { machines: [], services: [], health: { machines: {}, services: {} } };
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    d.w.localStorage.clear();
    d.w.sessionStorage.clear();

    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: [], roles: null }));
    await d.waitFor(() => d.q('li[data-account="anthropic"] button'), { timeout: 5000, what: 'anthropic edit button' });
    const lsBefore = JSON.stringify(d.w.localStorage);
    const ssBefore = JSON.stringify(d.w.sessionStorage);

    await d.click(d.q('li[data-account="anthropic"] button'));
    await d.waitFor(() => d.q('li[data-account="anthropic"] form'), { timeout: 5000, what: 'anthropic edit form' });

    const keyInput = d.q('li[data-account="anthropic"] form input');
    const setter = Object.getOwnPropertyDescriptor(d.w.HTMLInputElement.prototype, 'value').set;
    await d.act(() => {
      setter.call(keyInput, 'sk-ant-test-rotated-654321');
      keyInput.dispatchEvent(new d.w.Event('input', { bubbles: true }));
    });

    await d.click(d.q('li[data-account="anthropic"] form button[type="submit"]'));
    await d.waitFor(() => seen.some((r) => r.method === 'PUT' && r.rel === '/api/providers/p-anth-1'), { timeout: 5000, what: 'provider update call' });
    await d.settle(50);

    const testCall = seen.find((r) => r.method === 'POST' && r.rel === '/api/providers/test');
    const putCall = seen.find((r) => r.method === 'PUT' && r.rel === '/api/providers/p-anth-1');
    assert.ok(testCall, 'POST /api/providers/test was called on key rotation');
    assert.ok(putCall, 'PUT /api/providers/p-anth-1 was called');
    assert.equal(testCall.body.kind, 'anthropic', 'update test includes explicit kind');
    assert.equal(putCall.body.kind, 'anthropic', 'PUT includes explicit kind');

    assert.equal(JSON.stringify(d.w.localStorage), lsBefore, 'update writes zero keys to localStorage');
    assert.equal(JSON.stringify(d.w.sessionStorage), ssBefore, 'update writes zero keys to sessionStorage');
    assert.ok(!JSON.stringify(d.w.localStorage).includes('sk-ant-test-rotated-654321'), 'secret absent from localStorage');
    assert.ok(!JSON.stringify(d.w.sessionStorage).includes('sk-ant-test-rotated-654321'), 'secret absent from sessionStorage');
  });
});
