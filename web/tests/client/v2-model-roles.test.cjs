'use strict';
// The model picker's Roles group: Fast / Smart / Code / Creative rows (from GET /api/auto-roles, only a role that holds an installed model, the model's name as the second line)
// above the plain models, a role pick that names the role in the chat request, and no `role` for Auto or a plain model. jsdom through Vite SSR with a fetch stub (no layout).
// Model names here are synthetic: the client holds no list of names.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const row = (name, extra = {}) => ({ name, sizeGB: 4.2, loaded: false, labels: [], maxContext: 32768, suggested: false, ...extra });
const MODELS = [row('synth-fast-model', { sizeGB: 2 }), row('synth-smart-model', { sizeGB: 18 }), row('synth-code-model', { sizeGB: 9 })];
function world(roles) {
  return (rel, method) => {
    if (rel === '/api/models/installed') return MODELS;
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    if (rel === '/api/providers') return { providers: [] };
    if (rel === '/api/auto-roles') return { configured: true, roles, machineModels: [] };
    return method === 'GET' ? undefined : { ok: true };
  };
}
async function openPicker(d, picks, choice = null) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ModelPicker, { chatModel: { choice, onChoose: (c) => picks.push(c) } })));
  await d.settle(150);
  await d.click(d.q('button[aria-label^="Model "]'));
  await d.waitFor(() => d.q('[data-slot="popover-content"] [role="menuitemradio"]'), { what: 'the model list' });
  await d.settle(150);
}
const ROLES = { fast: 'synth-fast-model', smart: 'synth-smart-model', code: '', creative: 'synth-not-installed' };

test('requestFields: role only for a role pick with a valid id; Auto, a plain model and a bad id send none', async () => {
  const { requestFields, roleChoice, modelChoice, AUTO_CHOICE, sameChoice, sameModel } = await server.ssrLoadModule('/src/v2/lib/chat-model-choice.ts');
  assert.deepEqual(requestFields(roleChoice('fast', 'm')), { routing: 'manual', model: 'm', role: 'fast' });
  assert.deepEqual(requestFields(modelChoice('m')), { routing: 'manual', model: 'm' });
  assert.deepEqual(requestFields(AUTO_CHOICE), { routing: 'auto' });
  assert.deepEqual(requestFields(null), {});
  for (const bad of ['Fast', 'a b', '', 'x'.repeat(33), 'fast!']) {
    assert.deepEqual(requestFields({ routing: 'manual', model: 'm', role: bad }), { routing: 'manual', model: 'm' }, `bad id ${JSON.stringify(bad)} is never sent`);
    assert.equal(roleChoice(bad, 'm').role, undefined);
  }
  assert.equal(sameChoice(roleChoice('fast', 'm'), modelChoice('m')), false, 'a role pick is not the plain pick');
  assert.equal(sameChoice(roleChoice('fast', 'm'), roleChoice('fast', 'm')), true);
  assert.equal(sameModel(roleChoice('fast', 'm'), modelChoice('m')), true, 'the saved chat knows the model, not the role');
});

test('the Roles group lists only roles that hold an installed model, in order, with the model name below, above the plain rows', async () => {
  const picks = [];
  await withDom(server, { hash: '#/', handler: world(ROLES) }, async (d) => {
    await openPicker(d, picks);
    const roles = d.qa('[data-model-role]');
    assert.deepEqual(roles.map((r) => r.getAttribute('data-model-role')), ['fast', 'smart'], 'code (no model) and creative (model not installed) are left out');
    assert.match(roles[0].textContent, /Fast/);
    assert.match(roles[0].textContent, /synth-fast-model/, 'the model name is the second line');
    assert.match(d.q('[data-model-roles]').textContent, /Roles/);
    const all = d.qa('[role="menu"] [role="menuitemradio"]');
    assert.ok(all.indexOf(roles[0]) === 1 && all.indexOf(roles[1]) === 2, 'Auto, then the roles, then the models');
    assert.equal(d.q('[data-model-roles]').getAttribute('role'), 'group');
  });
});

test('picking a role row chooses that model with the role; picking the same model plain, or Auto, carries no role', async () => {
  const picks = [];
  await withDom(server, { hash: '#/', handler: world(ROLES) }, async (d) => {
    await openPicker(d, picks);
    await d.click(d.q('[data-model-role="fast"]'));
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'synth-fast-model', role: 'fast' });
  });
  await withDom(server, { hash: '#/', handler: world(ROLES) }, async (d) => {
    await openPicker(d, picks);
    const plain = d.qa('[role="menu"] [role="menuitemradio"]:not([data-model-role])').find((b) => /synth-fast-model/.test(b.textContent));
    await d.click(plain);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'synth-fast-model' }, 'no role key at all');
  });
  await withDom(server, { hash: '#/', handler: world(ROLES) }, async (d) => {
    await openPicker(d, picks);
    await d.click(d.qa('[role="menu"] [role="menuitemradio"]')[0]);
    assert.deepEqual(picks.at(-1), { routing: 'auto' });
  });
});

test('a role pick ticks its role row and not the model row below; a plain pick of that model ticks the model row only; no roles configured shows no group', async () => {
  const picks = [];
  await withDom(server, { hash: '#/', handler: world(ROLES) }, async (d) => {
    await openPicker(d, picks, { routing: 'manual', model: 'synth-fast-model', role: 'fast' });
    assert.equal(d.q('[data-model-role="fast"]').getAttribute('aria-checked'), 'true');
    const modelRow = d.qa('[role="menu"] [role="menuitemradio"]:not([data-model-role])').find((b) => /synth-fast-model/.test(b.textContent));
    assert.equal(modelRow.getAttribute('aria-checked'), 'false');
    assert.equal(d.qa('[role="menu"] [role="menuitemradio"][aria-checked="true"]').length, 1, 'exactly one row is ticked');
  });
  await withDom(server, { hash: '#/', handler: world(ROLES) }, async (d) => {
    await openPicker(d, picks, { routing: 'manual', model: 'synth-fast-model' });
    assert.equal(d.q('[data-model-role="fast"]').getAttribute('aria-checked'), 'false');
    const modelRow = d.qa('[role="menu"] [role="menuitemradio"]:not([data-model-role])').find((b) => /synth-fast-model/.test(b.textContent));
    assert.equal(modelRow.getAttribute('aria-checked'), 'true');
  });
  await withDom(server, { hash: '#/', handler: world({}) }, async (d) => {
    await openPicker(d, picks);
    assert.equal(d.q('[data-model-roles]'), null, 'no roles, no group');
  });
});

test('the role is remembered per chat on this device only while the chat still holds that model, and the words exist in German', async () => {
  const { withStoredRole } = await server.ssrLoadModule('/src/v2/data/chat-model-choice.ts');
  await withDom(server, { hash: '#/' }, async (d) => {
    const mod = await d.ssr('/src/v2/data/chat-model-choice.ts');
    d.w.localStorage.setItem('noevia.v2.chatRoles', JSON.stringify({ c1: { model: 'm', role: 'fast' }, c2: { model: 'm', role: 'BAD ID' } }));
    assert.deepEqual(mod.withStoredRole('c1', { routing: 'manual', model: 'm' }), { routing: 'manual', model: 'm', role: 'fast' });
    assert.deepEqual(mod.withStoredRole('c1', { routing: 'manual', model: 'other' }), { routing: 'manual', model: 'other' }, 'another model: the role no longer counts');
    assert.deepEqual(mod.withStoredRole('c2', { routing: 'manual', model: 'm' }), { routing: 'manual', model: 'm' }, 'a bad stored id is ignored');
    assert.equal(mod.withStoredRole('c1', null), null);
    d.w.localStorage.setItem('noevia.v2.chatRoles', '{broken');
    assert.deepEqual(mod.withStoredRole('c1', { routing: 'manual', model: 'm' }), { routing: 'manual', model: 'm' }, 'unreadable storage: no role, no crash');
  });
  void withStoredRole;
  const de = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'i18n', 'chat', 'de-DE.ts'), 'utf8');
  for (const k of ['chat.model.roles', 'chat.model.role.fast', 'chat.model.role.smart', 'chat.model.role.code', 'chat.model.role.creative']) assert.ok(de.includes(`"${k}"`), k);
  for (const f of ['lib/chat-model-choice.ts', 'components/ModelPicker.tsx']) assert.doesNotMatch(fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', f), 'utf8'), /\b(?:qwen|llama|gemma|mistral|deepseek|nemotron)\b/i, `${f} names no model`);
});

test('one model for every job: only Fast stays above the models, and the job he chose; with different models all are there', async () => {
  const same = { fast: 'synth-smart-model', smart: 'synth-smart-model', code: 'synth-smart-model', creative: 'synth-smart-model' };
  const shown = async (roles, choice = null) => { let ids; await withDom(server, { hash: '#/', handler: world(roles) }, async (d) => { await openPicker(d, [], choice); ids = d.qa('[data-model-role]').map((r) => `${r.getAttribute('data-model-role')}${r.getAttribute('aria-checked') === 'true' ? '*' : ''}`); }); return ids; };
  assert.deepEqual(await shown(same), ['fast']);
  assert.deepEqual(await shown(same, { routing: 'manual', model: 'synth-smart-model', role: 'code' }), ['fast', 'code*'], 'what is chosen is never hidden');
  assert.deepEqual(await shown({ ...same, code: 'synth-code-model' }), ['fast', 'smart', 'code', 'creative']);
});
