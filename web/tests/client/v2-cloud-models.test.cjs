'use strict';
// The model picker's Cloud group: connected provider models (GET /api/providers + /status) after the local models, only where the providers pane answers, a pick sends the combined
// `provider:<row>/<model>` id with no role, and a note says the chat leaves this machine with brain context off. jsdom through Vite SSR with a fetch stub (no layout).
// Model names here are synthetic: the client holds no list of names.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROVIDERS = [
  { id: 'synth-cloud', label: 'Synth Cloud', driver: 'openai', enabled: true },
  { id: 'synth-engine', label: 'Local engine', driver: 'noevia-engine', enabled: true, isDefault: true },
  { id: 'synth-off', label: 'Off row', driver: 'openai', enabled: false },
  { id: 'synth-down', label: 'Down row', driver: 'openai', enabled: true },
];
const STATUS = [
  { id: 'synth-cloud', status: 'ready', checkedAt: 1, models: [{ id: 'synth-big', kind: 'chat' }, { id: 'synth-embed', kind: 'embedding' }, { id: 'synth-bad', kind: 'chat', failed: true }, { id: 'http://x/y', kind: 'chat' }, { id: 'a//b', kind: 'chat' }] },
  { id: 'synth-engine', status: 'ready', checkedAt: 1, models: [{ id: 'synth-local', kind: 'chat' }] },
  { id: 'synth-off', status: 'ready', checkedAt: 1, models: [{ id: 'synth-hidden', kind: 'chat' }] },
  { id: 'synth-down', status: 'error', checkedAt: 1, models: [{ id: 'synth-hidden2', kind: 'chat' }] },
];
const row = (name) => ({ name, sizeGB: 4, loaded: false, labels: [], maxContext: 32768, suggested: false });
function world(over = {}) {
  return (rel, method) => {
    const p = rel.split('?')[0];
    if (rel === '/api/models/installed') return [row('synth-local-model')];
    if (p === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    if (p === '/api/providers') return over.providers ?? { providers: PROVIDERS };
    if (p === '/api/providers/status') return over.status ?? { providers: STATUS };
    if (p === '/api/auto-roles') return { configured: false, roles: {}, machineModels: [] };
    return method === 'GET' ? undefined : { ok: true };
  };
}
async function openPicker(d, picks, { pane = true, choice = null } = {}) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { AiAvailabilityOverride } = await d.ssr('/src/v2/data/ai-availability.tsx');
  const tree = d.React.createElement(ModelPicker, { chatModel: { choice, onChoose: (c) => picks.push(c) } });
  await d.mount(d.React.createElement(WorkspaceProvider, null, pane ? d.React.createElement(AiAvailabilityOverride, { value: { available: true, settled: true } }, tree) : tree));
  await d.settle(200);
  await d.click(d.q('button[aria-label^="Model "]'));
  await d.waitFor(() => d.q('[data-slot="popover-content"] [role="menuitemradio"]'), { what: 'the model list' });
  await d.settle(200);
}

test('cloudModelId and cloudGroups: valid ids only; enabled, non-engine, ready rows; chat models that did not fail', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/cloud-models.ts');
  assert.equal(m.cloudModelId('row-1', 'model:x/y.z'), 'provider:row-1/model:x/y.z');
  for (const [r, mo] of [['', 'm'], ['r', ''], ['r/x', 'm'], ['r', '/m'], ['r', 'a//b'], ['r', 'a/../b'], ['r', 'http://x'], ['r r', 'm'], ['r', 'x'.repeat(129)]]) assert.equal(m.cloudModelId(r, mo), null, `${r}|${mo}`);
  assert.equal(m.isCloudModel('provider:a/b'), true);
  assert.equal(m.isCloudModel('plain'), false);
  assert.equal(m.cloudModelName('provider:a/b/c'), 'b/c');
  const g = m.cloudGroups(PROVIDERS, STATUS);
  assert.deepEqual(g.map((x) => x.providerId), ['synth-cloud']);
  assert.deepEqual(g[0].models.map((x) => x.id), ['provider:synth-cloud/synth-big']);
  assert.deepEqual(m.cloudGroups([], []), []);
});

test('the Cloud group shows after the local models only where the providers pane is on, with the note, and a pick sends the combined id with no role', async () => {
  const picks = [];
  await withDom(server, { hash: '#/', handler: world() }, async (d) => {
    await openPicker(d, picks);
    const group = d.q('[data-model-cloud]');
    assert.ok(group, 'the Cloud group is drawn');
    assert.equal(group.getAttribute('role'), 'group');
    assert.match(group.textContent, /Cloud/);
    assert.match(d.q('[data-cloud-note]').textContent, /outside service/);
    const rows = d.qa('[data-model-cloud-row]');
    assert.deepEqual(rows.map((r) => r.getAttribute('data-model-cloud-row')), ['provider:synth-cloud/synth-big']);
    assert.match(rows[0].textContent, /synth-big/);
    assert.match(rows[0].textContent, /Synth Cloud/, 'the provider is the second line');
    const all = d.qa('[role="menu"] [role="menuitemradio"]');
    assert.ok(all.indexOf(rows[0]) > all.findIndex((b) => /synth-local-model/.test(b.textContent)), 'after the local models');
    await d.click(rows[0]);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'provider:synth-cloud/synth-big' });
  });
  await withDom(server, { hash: '#/', handler: world() }, async (d) => {
    await openPicker(d, picks, { pane: false });
    assert.equal(d.q('[data-model-cloud]'), null, 'providers pane off: dormant');
  });
  await withDom(server, { hash: '#/', handler: world({ providers: { providers: [] }, status: { providers: [] } }) }, async (d) => {
    await openPicker(d, picks);
    assert.equal(d.q('[data-model-cloud]'), null, 'no connected cloud models: no group');
  });
});

test('a chosen cloud model is ticked and shows its own name; the words exist in German', async () => {
  const picks = [];
  await withDom(server, { hash: '#/', handler: world() }, async (d) => {
    await openPicker(d, picks, { choice: { routing: 'manual', model: 'provider:synth-cloud/synth-big' } });
    assert.equal(d.q('[data-model-cloud-row]').getAttribute('aria-checked'), 'true');
    assert.equal(d.qa('[role="menu"] [role="menuitemradio"][aria-checked="true"]').length, 1);
    assert.match(d.q('button[aria-label^="Model "]').textContent, /synth-big/);
  });
  const de = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'i18n', 'chat', 'de-DE.ts'), 'utf8');
  for (const k of ['chat.model.cloud', 'chat.model.cloudNote', 'chat.cloud.brainOff']) assert.ok(de.includes(`"${k}"`), k);
  for (const f of ['lib/cloud-models.ts', 'components/ModelPicker.tsx']) assert.doesNotMatch(fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', f), 'utf8'), /\b(?:qwen|llama|gemma|mistral|deepseek|nemotron|gpt|openai)\b/i, `${f} names no model`);
});
