'use strict';
// C13 Choose the model for one chat (docs/qa/v2-parity-matrix-2026-11-29.md): a project chat can run on this server, on another machine, on a cloud
// service or on the person's ChatGPT account, and take the long-context profile. jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'Local-27B', createdAt: 1, updatedAt: 1 };
const PROVIDERS = [
  { id: 'default', label: 'Local inference', baseUrl: 'http://engine/v1', isDefault: true, managed: true },
  { id: 'openai', label: 'My OpenAI', baseUrl: 'https://api.openai.com/v1', defaultModel: 'gpt-x' },
  { id: 'gpt', label: 'ChatGPT', baseUrl: 'https://chatgpt.invalid', kind: 'chatgpt-oauth' },
];
const MODELS = [
  { name: 'Local-27B', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: true, longVariant: 'Local-27B-long' },
  { name: 'Local-Small', sizeGB: 4.2, loaded: false, labels: [], maxContext: 32768, suggested: false },
];
const MACHINES = [{ model: 'Remote-70B', machine: { id: 'm1', name: 'Garage box' }, roles: ['smart'] }];

function world({ project, ...over } = {}) {
  const w = { project: { ...PROJECT, ...(project ?? {}) }, providers: PROVIDERS, saves: [], failSave: false, throttled: false, accountModels: ['gpt-5.4', 'gpt-5.4-mini'], ...over };
  w.handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [w.project], freeChats: [] };
    let m;
    if ((m = /^\/api\/projects\/([^/]+)\/config$/.exec(rel)) && method === 'POST') {
      if (w.failSave) return json({ error: 'HTTP 500 /api/projects/p1/config' }, 500);
      w.saves.push(body); w.project = { ...w.project, ...body }; return { ok: true };
    }
    if (rel === '/api/models/installed') return MODELS;
    if (rel === '/api/providers' && method === 'GET') return { providers: w.providers };
    if (rel === '/api/auto-roles') return { configured: true, roles: { fast: 'Local-Small', smart: 'Local-27B' }, machineModels: MACHINES };
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true }; // the picker asks with ?projectId=
    if (rel === '/api/providers/chatgpt/models') return { models: w.accountModels };
    if (rel === '/api/providers/chatgpt/models?refresh=1') return w.throttled ? json({ models: w.accountModels, throttled: true }) : { models: [...w.accountModels, 'gpt-6'], throttled: false };
    return undefined;
  };
  return w;
}
const calls = (d, re) => d.requests.filter((r) => re.test(r.url));
async function openPicker(d, w) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
  const { WorkspaceProvider, useWorkspace } = await d.ssr('/src/v2/data/workspace.tsx');
  const Inner = () => { const { projects } = useWorkspace(); const p = projects.find((x) => x.id === 'p1') ?? null; return d.React.createElement(ModelPicker, { project: p }); };
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Inner)));
  await d.settle(200);
  await d.click(d.q('button[aria-label^="Model "]'));
  await d.settle(200);
}
const pop = (d) => d.q('[data-slot="popover-content"]');
const btn = (d, text) => d.qa('[data-slot="popover-content"] button').find((b) => b.textContent.trim().startsWith(text));

test('the rules: which provider a project uses, where its models come from, and when the Long choice is offered', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/model-pick.ts');
  assert.equal(m.activeProviderId(null, PROVIDERS), 'default');
  assert.equal(m.activeProviderId({ provider: 'lemonade' }, PROVIDERS), 'default', 'the legacy name is the built-in one');
  assert.equal(m.activeProviderId({ provider: 'openai' }, PROVIDERS), 'openai');
  assert.equal(m.modelSource(PROVIDERS[0]), 'local');
  assert.equal(m.modelSource(PROVIDERS[1]), 'hosted');
  assert.equal(m.modelSource(PROVIDERS[2]), 'chatgpt');
  assert.equal(m.modelSource(undefined), 'local');
  assert.equal(m.providerName(PROVIDERS[0]), 'This server');
  assert.equal(m.providerName(PROVIDERS[1]), 'My OpenAI');
  const offered = (over) => m.contextChoiceOffered({ source: 'local', auto: false, project: { model: 'Local-27B' }, roles: [], installed: MODELS, ...over });
  assert.equal(offered({}), true);
  assert.equal(offered({ project: { model: 'Local-Small' } }), false, 'no long version for that model');
  assert.equal(offered({ source: 'hosted' }), false, 'local models only');
  assert.equal(offered({ auto: true, project: { model: null }, roles: ['Local-Small', 'Local-27B'] }), true, 'Auto: any model it answers with');
  assert.equal(m.refreshWords('wait'), 'It was refreshed a moment ago. Try again in a few seconds.');
  assert.equal(m.machineModels([null, { model: 'a', machine: { name: 'M' } }, { model: 'a', machine: { name: 'M' } }, { model: '', machine: { name: 'x' } }]).length, 1);
});

test('nothing about providers is asked until the list is opened; a free chat asks for none', async () => {
  const w = world();
  await withDom(server, { handler: w.handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ModelPicker, { project: null })));
    await d.settle(150);
    assert.equal(calls(d, /^\/api\/(providers|auto-roles)/).length, 0, 'closed: nothing');
    await d.click(d.q('button[aria-label^="Model "]'));
    await d.settle(150);
    assert.equal(calls(d, /^\/api\/(providers|auto-roles)/).length, 0, 'a free chat holds no model of its own, so it asks for no providers');
    assert.match(pop(d).textContent, /Choose a model inside a project/);
  });
});

test('this server: its models, the models other machines serve (labelled), and Standard or Long; each saves through the project\'s own settings', async () => {
  const w = world();
  await withDom(server, { handler: w.handler }, async (d) => {
    await openPicker(d, w);
    const text = pop(d).textContent;
    assert.match(text, /Local-27B/);
    assert.match(text, /Remote-70B/);
    assert.match(text, /Runs on Garage box/);
    assert.match(text, /On another machine/);
    assert.equal(!!d.q('select[aria-label="Where the model runs"]'), true, 'a cloud service is available, so the provider is a choice');
    assert.ok(d.q('[role="radiogroup"][aria-label="How much it can remember"]'));
    await d.click([...d.qa('[role="radiogroup"][aria-label="How much it can remember"] [role="radio"]')].find((b) => b.textContent === 'Long'));
    await d.settle();
    assert.deepEqual(w.saves.at(-1), { contextProfile: 'high' });
    assert.ok(pop(d), 'the list stays open while a setting is changed');
    await d.click(d.q('[data-machine-model]'));
    await d.settle();
    assert.deepEqual(w.saves.at(-1), { routing: 'manual', model: 'Remote-70B' });
  });
});

test('another provider: choosing it saves {provider}; a hosted service takes a typed model name; the ChatGPT account lists its own models and refreshes on request', async () => {
  const w = world();
  await withDom(server, { handler: w.handler }, async (d) => {
    await openPicker(d, w);
    const select = d.q('select[aria-label="Where the model runs"]');
    assert.deepEqual([...select.options].map((o) => o.textContent), ['This server', 'My OpenAI', 'ChatGPT']);
    await d.act(async () => { Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(select, 'openai'); select.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
    await d.settle(200);
    assert.deepEqual(w.saves.at(-1), { provider: 'openai' });
    assert.ok(d.q('input[placeholder="gpt-5.4"]'), 'a hosted service has no list: the model is a name to type');
    assert.doesNotMatch(pop(d).textContent, /Local-Small/, 'this server\'s models are not offered for another provider');
    await d.setValue(d.q('input[placeholder="gpt-5.4"]'), 'gpt-5.4-nano');
    await d.click(btn(d, 'Use this model'));
    await d.settle(200);
    assert.deepEqual(w.saves.at(-1), { routing: 'manual', model: 'gpt-5.4-nano' });
  });
  const g = world({ project: { provider: 'gpt', model: 'gpt-5.4' } });
  await withDom(server, { handler: g.handler }, async (d) => {
    await openPicker(d, g);
    assert.equal(calls(d, /^\/api\/providers\/chatgpt\/models$/).length, 1, 'the account\'s models are read only because ChatGPT is the chosen provider');
    assert.match(pop(d).textContent, /gpt-5\.4-mini/);
    await d.click(btn(d, 'Refresh the list'));
    await d.settle(200);
    assert.equal(calls(d, /refresh=1/).length, 1);
    assert.match(pop(d).textContent, /The list is up to date/);
    assert.match(pop(d).textContent, /gpt-6/);
    await d.click(btn(d, 'gpt-5.4-mini'));
    await d.settle(200);
    assert.deepEqual(g.saves.at(-1), { routing: 'manual', model: 'gpt-5.4-mini' });
  });
  const o = world({ project: { provider: 'default' } });
  await withDom(server, { handler: o.handler }, async (d) => {
    await openPicker(d, o);
    assert.equal(calls(d, /chatgpt/).length, 0, 'no ChatGPT request unless it is the chosen provider');
  });
});

test('a failed save says so in a fixed sentence and changes nothing; the provider choice is absent when there is only the built-in one', async () => {
  const w = world({ failSave: true });
  await withDom(server, { handler: w.handler }, async (d) => {
    await openPicker(d, w);
    await d.click(d.q('[data-machine-model]'));
    await d.settle();
    const alert = pop(d).querySelector('[role="alert"]');
    assert.match(alert.textContent, /That did not save/);
    assert.ok(!/\/api\/|HTTP 500/.test(alert.textContent));
  });
  const solo = world({ providers: [PROVIDERS[0]] });
  await withDom(server, { handler: solo.handler }, async (d) => {
    await openPicker(d, solo);
    assert.equal(d.q('select[aria-label="Where the model runs"]'), null);
  });
});
