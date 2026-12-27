'use strict';
// #228 The model pickers list only models that can answer a chat and can be served. The server's installed rows carry two optional booleans,
// `chatCapable` and `servable`: only an exact `false` hides a row; absent (older server) or not a boolean hides nothing. A model that is currently
// chosen but hidden stays visible as the current choice the way a stored model that is no longer installed does (the chip names it, no row is marked).
// The project picker's Auto sends model:null so a stale model is not left behind. jsdom through Vite SSR with a fetch stub (not a real browser).
const { mergeSaved } = require('./chat-list-stub.cjs');
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const row = (name, extra = {}) => ({ name, sizeGB: 4.2, loaded: false, labels: [], maxContext: 32768, suggested: false, ...extra });
const MODELS = [
  row('Synthetic-Plain'),
  row('Synthetic-Both-True', { chatCapable: true, servable: true }),
  row('Synthetic-No-Chat', { chatCapable: false }),
  row('Synthetic-No-Serve', { servable: false }),
  row('Synthetic-Both-False', { chatCapable: false, servable: false }),
  row('Synthetic-Text-Flags', { chatCapable: 'false', servable: 0 }),
  row('Synthetic-Null-Flags', { chatCapable: null, servable: null }),
];
const LISTED = ['Synthetic-Plain', 'Synthetic-Both-True', 'Synthetic-Text-Flags', 'Synthetic-Null-Flags'];
const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'pc1', title: 'Dinners', updatedAt: 1, createdAt: 1 }], routing: 'manual', model: 'Synthetic-Plain', createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });

function world({ project = {}, free = [], models = MODELS } = {}) {
  const w = { project: { ...PROJECT, ...project }, free, saves: [], models };
  w.handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [w.project], freeChats: w.free };
    if (rel === '/api/features') return { flags: { perChatModel: true } };
    if (rel === '/api/freechats' && method === 'POST') { w.free = mergeSaved(w.free, body.chats); return { ok: true }; }
    if (rel === '/api/projects/p1/config' && method === 'POST') { w.saves.push(body); w.project = { ...w.project, ...body }; if (body.model === null) delete w.project.model; return { ok: true }; }
    if (rel === '/api/models/installed') return w.models;
    if (rel === '/api/providers' && method === 'GET') return { providers: [{ id: 'default', label: 'Local inference', baseUrl: 'http://engine/v1', isDefault: true, managed: true }] };
    if (rel === '/api/auto-roles') return { configured: true, roles: { fast: 'Synthetic-Plain', smart: 'Synthetic-Plain' }, machineModels: [] };
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    if (rel.startsWith('/api/chats/') && rel.endsWith('/history')) return method === 'GET' ? { history: [], revision: 'r0' } : { ok: true, revision: 'r1' };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return w;
}
const fresh = async (d) => {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
};
const chip = (d) => d.q('button[aria-label^="Model "]');
const pop = (d) => d.q('[data-slot="popover-content"]');
const names = (d) => d.qa('[data-slot="popover-content"] button').map((b) => b.textContent.trim()).filter((t) => /^Synthetic-/.test(t)).map((t) => /^Synthetic-[A-Za-z-]+/.exec(t)[0]);

async function projectPicker(d) {
  await fresh(d);
  const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
  const { WorkspaceProvider, useWorkspace } = await d.ssr('/src/v2/data/workspace.tsx');
  const Inner = () => { const { projects } = useWorkspace(); const p = projects.find((x) => x.id === 'p1') ?? null; return d.React.createElement(ModelPicker, { project: p }); };
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Inner)));
  await d.settle(200);
  await d.click(chip(d));
  await d.settle(250);
}
async function chatScreen(d) {
  await fresh(d);
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(300);
}

test('the rule: only an exact false hides a row; absent and non-boolean flags hide nothing', async () => {
  const m = await server.ssrLoadModule('/src/shared/model-kind.ts');
  assert.equal(m.isListableChatRow({}), true);
  assert.equal(m.isListableChatRow({ chatCapable: true, servable: true }), true);
  assert.equal(m.isListableChatRow({ chatCapable: false }), false);
  assert.equal(m.isListableChatRow({ servable: false }), false);
  assert.equal(m.isListableChatRow({ chatCapable: true, servable: false }), false);
  assert.equal(m.isListableChatRow({ chatCapable: undefined, servable: undefined }), true);
  // chatCapable:false with servable:true is not a chat row. (`servable` means chat-servable on the server, so a non-chat job list must NOT use it.)
  assert.equal(m.isListableChatRow({ chatCapable: false, servable: true }), false, 'not offered in a chat picker or for a chat role');
  assert.equal(m.isServableRow, undefined, 'retired: servable means chat-servable and must not gate a non-chat job list');
});

test('reading the list keeps real booleans and treats anything else as absent', async () => {
  const w = world();
  await withDom(server, { hash: '#/', handler: w.handler }, async (d) => {
    await fresh(d);
    const api = await d.ssr('/src/shared/api.ts');
    const got = await api.fetchInstalledModels();
    const by = Object.fromEntries(got.map((r) => [r.name, r]));
    assert.equal(by['Synthetic-No-Chat'].chatCapable, false);
    assert.equal(by['Synthetic-No-Serve'].servable, false);
    assert.equal(by['Synthetic-Both-True'].chatCapable, true);
    assert.equal('chatCapable' in by['Synthetic-Plain'], false);
    assert.equal('chatCapable' in by['Synthetic-Text-Flags'], false, 'the text "false" is not a boolean');
    assert.equal('servable' in by['Synthetic-Text-Flags'], false, 'the number 0 is not a boolean');
    assert.equal('chatCapable' in by['Synthetic-Null-Flags'], false);
  });
});

test('the project picker hides rows either flag says cannot answer or cannot be served; absent and bad flags stay', async () => {
  const w = world();
  await withDom(server, { hash: '#/', handler: w.handler }, async (d) => {
    await projectPicker(d);
    assert.deepEqual(names(d), LISTED);
  });
});

test('a project whose chosen model is hidden still names it as the current choice, with no listed row marked', async () => {
  const w = world({ project: { model: 'Synthetic-No-Chat' } });
  await withDom(server, { hash: '#/', handler: w.handler }, async (d) => {
    await projectPicker(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-No-Chat', 'the stored name, plainly');
    assert.ok(!names(d).includes('Synthetic-No-Chat'), 'not offered as a choice');
    const modelRows = d.qa('[data-slot="popover-content"] button').filter((b) => /^Synthetic-/.test(b.textContent.trim()));
    assert.ok(modelRows.length > 0 && modelRows.every((b) => !b.querySelector('[data-model-check]')), 'no listed model is marked');
  });
});

test('the project picker\'s Auto saves routing auto and clears the stale model', async () => {
  const w = world();
  await withDom(server, { hash: '#/', handler: w.handler }, async (d) => {
    await projectPicker(d);
    const auto = d.qa('[data-slot="popover-content"] button').find((b) => b.textContent.trim().startsWith('Auto'));
    await d.click(auto);
    await d.settle(300);
    const put = d.requests.filter((r) => /\/api\/projects\/p1\/config$/.test(r.url) && r.method === 'POST').pop();
    assert.deepEqual(put.body, { routing: 'auto', model: null });
  });
});

test('the per-chat list (flag on) hides the same rows, and a chat holding a hidden model still shows its name', async () => {
  const w = world({ free: [{ id: 'c1', title: 'Dinners', updatedAt: 5, createdAt: 1 }, { id: 'c2', title: 'Old', updatedAt: 4, createdAt: 1, routing: 'manual', model: 'Synthetic-Both-False' }] });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await chatScreen(d);
    await d.click(chip(d)); await d.settle(250);
    const items = d.qa('[data-slot="popover-content"] [role="menuitemradio"]').map((r) => r.querySelector('span span').textContent.trim());
    assert.deepEqual(items, ['Auto', 'Fast', ...LISTED], 'one model for every job: only Fast stays above the models');
  });
  await withDom(server, { hash: '#/chat/c2', handler: w.handler }, async (d) => {
    await chatScreen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Both-False');
    await d.click(chip(d)); await d.settle(250);
    const items = d.qa('[data-slot="popover-content"] [role="menuitemradio"]');
    assert.deepEqual(items.map((r) => r.getAttribute('aria-checked')), ['false', 'false', 'false', 'false', 'false', 'false'], 'nothing marked; Auto can be chosen again');
  });
});

test('the Automatic roles choices and Engine "Use it for" offer no row either flag says cannot answer', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/auto-roles.ts');
  const got = (role) => m.roleChoices(MODELS, role).map((r) => r.name);
  assert.deepEqual(got(), LISTED);
  assert.deepEqual(got('smart'), LISTED);
  assert.deepEqual(got('vision'), LISTED);
  for (const role of ['fast', 'smart', 'code', 'creative']) assert.deepEqual(got(role), LISTED, `chat role ${role} uses the chat predicate`);
  assert.deepEqual(m.roleChoices([row('Synthetic-S', { chatCapable: false, servable: true })]).map((r) => r.name), [], 'chatCapable:false, servable:true is not a chat role choice');
  assert.deepEqual(m.roleChoices([row('Synthetic-A'), row('Synthetic-B')]).map((r) => r.name), ['Synthetic-A', 'Synthetic-B'], 'no flags: nothing hidden');
});
