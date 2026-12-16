'use strict';
// The account's Claude and Codex subscriptions in the model picker (sign-in slice 3c): what choosing it saves, the "starts fresh" words, and no model box or effort on it.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROVIDERS = [
  { id: 'default', label: 'This server', isDefault: true, managed: true },
  { id: 'claude-cli', kind: 'claude-cli', label: 'Claude (your subscription)', interactiveOnly: true, shared: false },
  { id: 'codex-cli', kind: 'codex-cli', label: 'ChatGPT via Codex (your subscription)', interactiveOnly: true, shared: false },
];
const project = (extra) => ({ id: 'p1', name: 'Synthetic', provider: 'default', routing: 'auto', model: null, files: [], ...extra });
const world = (rel, method) => {
  if (rel === '/api/models/installed') return [];
  if (rel === '/api/providers') return { providers: PROVIDERS };
  if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
  if (rel === '/api/auto-roles') return { configured: false, roles: {}, machineModels: [] };
  return method === 'GET' ? undefined : { ok: true };
};
async function open(d, p) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ModelPicker, { project: p })));
  await d.settle(150);
  await d.click(d.q('button[aria-label^="Model "]'));
  await d.waitFor(() => d.q('[data-slot="popover-content"] select'), { what: 'the provider list' });
  await d.settle(150);
}

test('what choosing a provider saves: Claude takes its fixed model, leaving it goes back to Auto, others keep the model', async () => {
  const { providerPatch, modelSource } = await server.ssrLoadModule('/src/v2/lib/model-pick.ts');
  assert.equal(modelSource(PROVIDERS[1]), 'claude');
  assert.deepEqual(providerPatch(PROVIDERS, 'claude-cli', 'local'), { provider: 'claude-cli', routing: 'manual', model: 'claude-cli' });
  assert.deepEqual(providerPatch(PROVIDERS, 'default', 'claude'), { provider: 'default', routing: 'auto', model: null });
  assert.deepEqual(providerPatch(PROVIDERS, 'default', 'hosted'), { provider: 'default' });
});

test('a project on Claude: the chip reads Claude, the list says each message starts fresh, with no model box and no effort', async () => {
  await withDom(server, { hash: '#/', handler: world }, async (d) => {
    await open(d, project({ provider: 'claude-cli', routing: 'manual', model: 'claude-cli' }));
    assert.match(d.q('button[aria-label^="Model "]').textContent, /^Claude/);
    const list = d.q('[data-slot="popover-content"]');
    assert.match(list.querySelector('[data-cli-note="claude"]').textContent, /Each message starts fresh/);
    assert.equal(list.querySelector('input[placeholder="gpt-5.4"]'), null, 'no model name box');
    assert.doesNotMatch(list.textContent, /Effort/);
  });
});

test('a project on this server shows no Claude words and keeps the effort choice', async () => {
  await withDom(server, { hash: '#/', handler: world }, async (d) => {
    await open(d, project({}));
    assert.equal(d.q('[data-cli-note]'), null);
    assert.match(d.q('[data-slot="popover-content"]').textContent, /Effort/);
  });
});

test('ChatGPT via Codex saves its own fixed model, and its chip, note and hidden controls match', async () => {
  const { providerPatch, modelSource } = await server.ssrLoadModule('/src/v2/lib/model-pick.ts');
  assert.equal(modelSource(PROVIDERS[2]), 'codex');
  assert.deepEqual(providerPatch(PROVIDERS, 'codex-cli', 'claude'), { provider: 'codex-cli', routing: 'manual', model: 'codex-cli' });
  assert.deepEqual(providerPatch(PROVIDERS, 'default', 'codex'), { provider: 'default', routing: 'auto', model: null });
  const { isSignInRow } = await server.ssrLoadModule('/src/shared/slots-api.ts');
  assert.equal(isSignInRow(PROVIDERS[2]), true, 'never offered for a slot');
  await withDom(server, { hash: '#/', handler: world }, async (d) => {
    await open(d, project({ provider: 'codex-cli', routing: 'manual', model: 'codex-cli' }));
    assert.match(d.q('button[aria-label^="Model "]').textContent, /^ChatGPT/);
    const list = d.q('[data-slot="popover-content"]');
    assert.match(list.querySelector('[data-cli-note="codex"]').textContent, /ChatGPT sees only what you type now/);
    assert.equal(list.querySelector('input[placeholder="gpt-5.4"]'), null, 'no model name box');
    assert.doesNotMatch(list.textContent, /Effort/);
  });
});

test('a subscription row is never a saved provider in Settings: not listed, not counted, no change or remove', async () => {
  const mine = { id: 'mine', label: 'Synthetic service', baseUrl: 'https://service.example/v1', shared: false };
  const rows = [...PROVIDERS, mine];
  await withDom(server, { hash: '#/', handler: world }, async (d) => {
    const { countUserApiProviders } = await d.ssr('/src/v2/shell/AccountsAiPane.tsx');
    assert.equal(countUserApiProviders(rows), 1);
    const { ProvidersSection } = await d.ssr('/src/v2/shell/ProvidersSection.tsx');
    await d.mount(d.React.createElement(ProvidersSection, { external: { providers: rows, error: '', onRetry: () => {} } }));
    await d.settle(100);
    const text = d.q('body').textContent;
    assert.match(text, /Synthetic service/);
    assert.doesNotMatch(text, /your subscription/);
  });
});
