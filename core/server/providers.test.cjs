'use strict';
// The provider registry's lookup and request headers. Listing, connecting, editing and removing are
// the Rust front's (noevia-rs provider_routes.rs, tested there through real HTTP, including the key
// masking); the files as a workspace reads them are workspace-shared.test.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const { createProviderRegistry } = require('./providers.cjs');

function fixture() {
  const providers = [
    { id: 'default', label: 'Local', baseUrl: 'http://engine:11434', apiKey: 'local', shared: true },
    { id: 'shared-1', label: 'Team', baseUrl: 'https://team.example', apiKey: 'sk-teamteamteam1234', shared: true },
    { id: 'mine-1', label: 'Mine', baseUrl: 'https://mine.example', apiKey: 'short' },
  ];
  return { registry: createProviderRegistry({ PROVIDERS: providers, DEFAULT_PROVIDER_ID: 'default' }) };
}

test('the registry has no writer and no key masking any more: the front owns both', () => {
  const { registry } = fixture();
  assert.deepEqual(Object.keys(registry).sort(), ['getProvider', 'providerHeaders']);
});

test('getProvider resolves the legacy alias and falls back to the default', () => {
  const { registry } = fixture();
  assert.equal(registry.getProvider('mine-1').label, 'Mine');
  assert.equal(registry.getProvider('lemonade').id, 'default');
  assert.equal(registry.getProvider('ghost').id, 'default');
  assert.equal(registry.getProvider(undefined).id, 'default');
});

test('a key becomes a bearer header for the provider; local and empty keys send none', () => {
  const { registry } = fixture();
  assert.deepEqual(registry.providerHeaders({ apiKey: 'sk-1' }, { Accept: 'text/event-stream' }), { 'Content-Type': 'application/json', Accept: 'text/event-stream', Authorization: 'Bearer sk-1' });
  assert.deepEqual(registry.providerHeaders({ apiKey: 'local' }), { 'Content-Type': 'application/json' });
  assert.deepEqual(registry.providerHeaders({ apiKey: '' }), { 'Content-Type': 'application/json' });
});

test('local llama.cpp gate calls emit X-Noevia-Client: web-node without leaking to external providers', () => {
  const prevKind = process.env.MODEL_MANAGER_KIND;
  const prevBase = process.env.INFERENCE_BASE_URL;
  const prevUser = process.env.INFERENCE_GATE_USER_TOKEN;
  const prevAdmin = process.env.INFERENCE_GATE_ADMIN_TOKEN;
  try {
    process.env.MODEL_MANAGER_KIND = 'llamacpp';
    process.env.INFERENCE_BASE_URL = 'http://127.0.0.1:18000';
    process.env.INFERENCE_GATE_USER_TOKEN = 'synthetic-user-tok';
    delete process.env.INFERENCE_GATE_ADMIN_TOKEN;

    const registry = createProviderRegistry({
      PROVIDERS: [
        { id: 'default', label: 'Local', baseUrl: 'http://127.0.0.1:18000/v1', apiKey: 'local' },
        { id: 'ext', label: 'External', baseUrl: 'https://api.example.invalid/v1', apiKey: 'sk-ext', external: true },
      ],
      DEFAULT_PROVIDER_ID: 'default',
    });

    const local = registry.providerHeaders(registry.getProvider('default'));
    assert.equal(local['X-Noevia-Client'], 'web-node');
    assert.equal(local['X-Noevia-Class'], 'user');
    assert.equal(local['X-Noevia-Class-Token'], 'synthetic-user-tok');

    // Caller override is preserved without duplicate case-variant headers.
    const custom = registry.providerHeaders(registry.getProvider('default'), { 'x-noevia-client': 'custom-caller' });
    assert.equal(custom['x-noevia-client'], 'custom-caller');
    assert.equal(custom['X-Noevia-Client'], undefined);

    // Still labels local gate calls even when INFERENCE_GATE_USER_TOKEN is unset.
    delete process.env.INFERENCE_GATE_USER_TOKEN;
    const noToken = registry.providerHeaders(registry.getProvider('default'));
    assert.equal(noToken['X-Noevia-Client'], 'web-node');
    assert.equal(noToken['X-Noevia-Class-Token'], undefined);

    // External providers never receive X-Noevia-Client.
    const ext = registry.providerHeaders(registry.getProvider('ext'));
    assert.equal(ext['X-Noevia-Client'], undefined);
  } finally {
    if (prevKind === undefined) delete process.env.MODEL_MANAGER_KIND; else process.env.MODEL_MANAGER_KIND = prevKind;
    if (prevBase === undefined) delete process.env.INFERENCE_BASE_URL; else process.env.INFERENCE_BASE_URL = prevBase;
    if (prevUser === undefined) delete process.env.INFERENCE_GATE_USER_TOKEN; else process.env.INFERENCE_GATE_USER_TOKEN = prevUser;
    if (prevAdmin === undefined) delete process.env.INFERENCE_GATE_ADMIN_TOKEN; else process.env.INFERENCE_GATE_ADMIN_TOKEN = prevAdmin;
  }
});
