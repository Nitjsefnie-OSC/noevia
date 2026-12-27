'use strict';
// #223 Choose the model for one chat, in any chat, or Auto (web PR A: free chats, behind the server's `perChatModel` feature).
// With the feature off a free chat's list is read-only, as before, and no request carries a model. With it on the list is live: Auto first, then the installed
// chat models; a pick is saved on the chat (`routing`, `model`), sent with every message, and read back after a reload. A project chat is left as it was.
// jsdom through Vite SSR with a fetch stub (not a real browser: layout, focus rings and the sheet's drag are checked in Chrome on the QA stub).
const { mergeSaved } = require('./chat-list-stub.cjs');
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const MODELS = [
  { name: 'Synthetic-Chat-A', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: true },
  { name: 'Synthetic-Chat-B', sizeGB: 4.2, loaded: false, labels: [], maxContext: 32768, suggested: false },
];
const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'pc1', title: 'Dinners', updatedAt: 1, createdAt: 1 }], routing: 'manual', model: 'Synthetic-Chat-A', createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });

function world({ flag = true, free = [], withProject = false } = {}) {
  const w = { free, project: { ...PROJECT }, freeSaves: [], configSaves: [], flag, history: {} };
  w.handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: withProject ? [w.project] : [], freeChats: w.free };
    if (rel === '/api/features') return { flags: flag === 'absent' ? {} : { perChatModel: flag } };
    if (rel === '/api/freechats' && method === 'POST') { w.free = mergeSaved(w.free, body.chats); w.freeSaves.push(body.chats); return { ok: true }; }
    if (rel === '/api/projects/p1/config' && method === 'POST') { w.configSaves.push(body); w.project = { ...w.project, ...body }; return { ok: true }; }
    let m;
    if ((m = /^\/api\/chats\/([^/]+)\/history$/.exec(rel))) {
      if (method === 'GET') return w.history[m[1]] ? { history: w.history[m[1]], revision: 'r1' } : { history: [], revision: 'r0' };
      w.history[m[1]] = body.history; return { ok: true, revision: `r${Date.now()}` };
    }
    if (rel === '/api/models/installed') return MODELS;
    if (rel === '/api/providers' && method === 'GET') return { providers: [{ id: 'default', label: 'Local inference', baseUrl: 'http://engine/v1', isDefault: true, managed: true }] };
    if (rel === '/api/auto-roles') return { configured: true, roles: { fast: 'Synthetic-Chat-B', smart: 'Synthetic-Chat-A' }, machineModels: [] };
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    if (rel === '/api/chat') return sse({ type: 'meta', model: body.model || 'Synthetic-Chat-A' }, { type: 'delta', text: 'Done.' }, { type: 'done', model: body.model || 'Synthetic-Chat-A' });
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return w;
}

async function screen(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(300);
}
// "Model Auto" (English) or "Modell Auto" (German); the Models page pill ("Models off", "Modelle aus") is a different button.
const chip = (d) => d.qa('button[aria-label]').find((b) => /^Modell? /.test(b.getAttribute('aria-label')));
const pop = (d) => d.q('[data-slot="popover-content"]');
const rows = (d) => d.qa('[data-slot="popover-content"] [role="menuitemradio"]');
const rowText = (el) => el.querySelector('span span').textContent.trim();
const rowNamed = (d, name) => rows(d).find((r) => rowText(r) === name);
async function openList(d) { await d.click(chip(d)); await d.settle(250); }
const send = async (d, text) => { await d.setValue(d.q('textarea[aria-label="Message"]'), text); await d.click(d.q('button[aria-label="Send"]')); await d.settle(300); };
const chatBodies = (d) => d.requests.filter((r) => r.url === '/api/chat' && r.method === 'POST').map((r) => r.body);
const lastSave = (w) => w.freeSaves[w.freeSaves.length - 1];
const key = (d, el, k) => d.act(async () => { el.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true })); });

test('the rules: what a chat holds, what a request carries, what is saved, what the chip says', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/chat-model-choice.ts');
  assert.equal(m.choiceOf(null), null);
  assert.equal(m.choiceOf({}), null, 'no fields: the chat follows its project or the default');
  assert.deepEqual(m.choiceOf({ routing: 'auto' }), { routing: 'auto' });
  assert.deepEqual(m.choiceOf({ routing: 'auto', model: null }), { routing: 'auto' });
  assert.deepEqual(m.choiceOf({ routing: 'manual', model: 'Synthetic-Chat-A' }), { routing: 'manual', model: 'Synthetic-Chat-A' });
  assert.equal(m.choiceOf({ routing: 'manual' }), null, 'manual without a model is no choice');
  assert.equal(m.choiceOf({ routing: 'manual', model: '  ' }), null);
  assert.equal(m.choiceOf({ routing: 'other', model: 'x' }), null);
  assert.deepEqual(m.requestFields(null), {});
  assert.deepEqual(m.requestFields({ routing: 'auto' }), { routing: 'auto' });
  assert.deepEqual(m.requestFields({ routing: 'manual', model: 'Synthetic-Chat-B' }), { routing: 'manual', model: 'Synthetic-Chat-B' });
  assert.deepEqual(m.metaFields({ routing: 'manual', model: 'Synthetic-Chat-B' }, undefined), { routing: 'manual', model: 'Synthetic-Chat-B' });
  assert.deepEqual(m.metaFields({ routing: 'auto' }, undefined), { routing: 'auto' });
  assert.deepEqual(m.metaFields({ routing: 'auto' }, { model: null }), { routing: 'auto' }, 'nothing stored: nothing to clear');
  assert.deepEqual(m.metaFields({ routing: 'auto' }, { model: 'Synthetic-Chat-B' }), { routing: 'auto', model: null }, 'Auto drops the stored model');
  assert.equal(m.sameChoice(null, null), true);
  assert.equal(m.sameChoice({ routing: 'auto' }, null), false);
  assert.equal(m.sameChoice({ routing: 'manual', model: 'a' }, { routing: 'manual', model: 'a' }), true);
  assert.equal(m.sameChoice({ routing: 'manual', model: 'a' }, { routing: 'manual', model: 'b' }), false);
  assert.equal(m.chipName(null, 'Auto', (n) => n), 'Auto');
  assert.equal(m.chipName({ routing: 'auto' }, 'Auto', (n) => n), 'Auto');
  assert.equal(m.chipName({ routing: 'manual', model: 'x' }, 'Auto', (n) => `<${n}>`), '<x>');
});

for (const flag of [false, 'absent']) {
  test(`feature ${flag === 'absent' ? 'absent' : 'off'}: a free chat's rows stay disabled with the explanation, and no request carries a model`, async () => {
    const w = world({ flag });
    await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
      await screen(d);
      await openList(d);
      assert.match(pop(d).textContent, /Free chats use your routing default\. Choose a model inside a project\./);
      assert.equal(rows(d).length, 0, 'no live rows');
      const modelButtons = d.qa('[data-slot="popover-content"] [data-model-row]').filter((b) => /Synthetic-Chat/.test(b.textContent) || b.textContent.trim().startsWith('Auto'));
      assert.ok(modelButtons.length >= 3, 'Auto and both models are listed');
      assert.ok(modelButtons.every((b) => b.disabled), 'every one of them is disabled');
      await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
      await d.settle(100);
      await send(d, 'Plan Friday');
      const body = chatBodies(d)[0];
      assert.ok(body, 'the message was sent');
      assert.equal('routing' in body, false);
      assert.equal('model' in body, false);
      for (const saved of w.freeSaves) for (const c of saved) { assert.equal('routing' in c, false); assert.equal('model' in c, false); }
    });
  });
}

test('feature on, a new chat: Auto first, the installed chat models after; a pick shows on the chip, is sent with the message and saved with the chat', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto');
    await openList(d);
    assert.ok(pop(d), 'the list opens');
    assert.doesNotMatch(pop(d).textContent, /Free chats use your routing default/);
    assert.doesNotMatch(pop(d).textContent, /This choice applies to this chat only\./, 'T3-faithful picker omits helper prose');
    assert.equal(pop(d).querySelector('[role="menu"]').getAttribute('aria-label'), 'Model');
    assert.deepEqual(rows(d).map(rowText), ['Auto', 'Fast', 'Smart', 'Synthetic-Chat-A', 'Synthetic-Chat-B']);
    assert.ok(rows(d).every((r) => !r.disabled), 'every row is live');
    assert.deepEqual(rows(d).map((r) => r.getAttribute('aria-checked')), ['true', 'false', 'false', 'false', 'false'], 'a chat with no choice reads as Auto');
    assert.match(rowNamed(d, 'Synthetic-Chat-A').textContent, /Loaded/);
    await d.click(rowNamed(d, 'Synthetic-Chat-B'));
    await d.settle(250);
    assert.equal(pop(d), null, 'picking closes the list');
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B');
    assert.equal(chip(d).textContent.trim(), 'Synthetic-Chat-B');
    assert.equal(w.freeSaves.length, 0, 'a chat that was never sent is not written');
    await send(d, 'Plan Friday');
    const first = chatBodies(d)[0];
    assert.equal(first.routing, 'manual');
    assert.equal(first.model, 'Synthetic-Chat-B');
    assert.equal(first.spaceId, 'free');
    const saved = lastSave(w).find((c) => c.preview === 'Plan Friday');
    assert.ok(saved, 'the chat is saved with its first message');
    assert.equal(saved.routing, 'manual');
    assert.equal(saved.model, 'Synthetic-Chat-B');
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B');
    // Every later turn carries it again, and Auto is a choice of its own: routing 'auto', no model, and the saved model is cleared.
    await send(d, 'And Saturday');
    assert.equal(chatBodies(d)[1].model, 'Synthetic-Chat-B');
    await openList(d);
    assert.deepEqual(rows(d).map((r) => r.getAttribute('aria-checked')), ['false', 'false', 'false', 'false', 'true']);
    await d.click(rowNamed(d, 'Auto'));
    await d.settle(300);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto');
    const afterAuto = lastSave(w).find((c) => c.preview === 'And Saturday');
    assert.equal(afterAuto.routing, 'auto', 'picking Auto on a saved chat saves it at once');
    assert.equal(afterAuto.model, null);
    await send(d, 'And Sunday');
    const third = chatBodies(d)[2];
    assert.equal(third.routing, 'auto');
    assert.equal('model' in third, false, 'Auto sends no model');
  });
});

test('feature on, a chat with no pick sends no model: the chat follows the default, as before', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    await send(d, 'Plan Friday');
    const body = chatBodies(d)[0];
    assert.equal('routing' in body, false);
    assert.equal('model' in body, false);
    const saved = lastSave(w).find((c) => c.preview === 'Plan Friday');
    assert.equal('routing' in saved, false);
    assert.equal('model' in saved, false);
  });
});

test('a saved chat on a model: the chip and the checked row come back after a reload, a pick is saved at once and the next message sends it', async () => {
  const stored = [{ id: 'c1', title: 'Dinners', updatedAt: 5, createdAt: 1, routing: 'manual', model: 'Synthetic-Chat-A' }];
  const w = world({ free: stored });
  w.history.c1 = [{ role: 'user', content: 'Earlier' }, { role: 'assistant', content: 'Earlier answer', model: 'Synthetic-Chat-A' }];
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-A', 'restored from the saved chat');
    await openList(d);
    assert.deepEqual(rows(d).map((r) => r.getAttribute('aria-checked')), ['false', 'false', 'false', 'true', 'false']);
    await d.click(rowNamed(d, 'Synthetic-Chat-B'));
    await d.settle(300);
    const saved = lastSave(w).find((c) => c.id === 'c1');
    assert.equal(saved.routing, 'manual');
    assert.equal(saved.model, 'Synthetic-Chat-B');
    assert.equal(saved.title, 'Dinners', 'nothing else on the chat changed');
    await send(d, 'Next one');
    assert.equal(chatBodies(d)[0].model, 'Synthetic-Chat-B');
    assert.equal(chatBodies(d)[0].routing, 'manual');
  });
  // The reload: a new window reads the chat back from the server's copy, which kept the two fields.
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B');
  });
});

test('a chat saved on Auto reads as Auto after a reload; a stored model that is no longer installed reads as Auto and Auto can be chosen again', async () => {
  const w = world({ free: [{ id: 'c1', title: 'Dinners', updatedAt: 5, createdAt: 1, routing: 'auto' }, { id: 'c2', title: 'Old pick', updatedAt: 4, createdAt: 1, routing: 'manual', model: 'Synthetic-Gone-Z' }] });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto');
    await openList(d);
    assert.deepEqual(rows(d).map((r) => r.getAttribute('aria-checked')), ['true', 'false', 'false', 'false', 'false']);
  });
  await withDom(server, { hash: '#/chat/c2', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto', 'a model that is no longer installed reads as Auto: the server answers it with Auto (#223 R2)');
    await openList(d);
    assert.deepEqual(rows(d).map((r) => r.getAttribute('aria-checked')), ['false', 'false', 'false', 'false', 'false'], 'no listed model is marked');
    await d.click(rowNamed(d, 'Auto'));
    await d.settle(300);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto');
    const saved = lastSave(w).find((c) => c.id === 'c2');
    assert.equal(saved.routing, 'auto');
    assert.equal(saved.model, null, 'the gone model is cleared once the person chooses again');
  });
});

test('a project chat with the feature on (PR A\'s view): the project\'s own pick still saves to the project and no request carries a chat model until the chat holds one (PR B adds its "This chat" section: v2-chat-model-project.test.cjs)', async () => {
  const w = world({ withProject: true });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-A', "the project's model");
    await openList(d);
    assert.equal(rows(d).length, 3, 'flat list shows Auto and the two models');
    await d.click(d.q('[data-slot="popover-content"] [data-picker-scope] [data-scope="project"]'));
    await d.settle(50);
    const pick = d.qa('[data-slot="popover-content"] [data-model-row]').find((b) => b.textContent.includes('Synthetic-Chat-B'));
    await d.click(pick);
    await d.settle(300);
    assert.deepEqual(w.configSaves, [{ routing: 'manual', model: 'Synthetic-Chat-B' }]);
    assert.equal(w.freeSaves.length, 0, 'the chat list was not written');
    await send(d, 'Plan Friday');
    const body = chatBodies(d)[0];
    assert.equal(body.projectId, 'p1');
    assert.equal('routing' in body, false);
    assert.equal('model' in body, false);
    for (const p of [w.project]) for (const c of p.chats) { assert.equal('routing' in c, false); assert.equal('model' in c, false); }
  });
});

test('keyboard: arrows, Home and End move between rows, Enter or a click picks, Escape closes and the chip has the focus again; the checked row is the one Tab reaches', async () => {
  const w = world({ free: [{ id: 'c1', title: 'Dinners', updatedAt: 5, createdAt: 1, routing: 'manual', model: 'Synthetic-Chat-B' }] });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    chip(d).focus();
    await openList(d);
    const items = rows(d);
    assert.deepEqual(items.map((r) => r.tabIndex), [-1, -1, -1, -1, 0], 'one stop for Tab: the checked row');
    assert.ok(items.every((r) => r.tagName === 'BUTTON'), 'rows are real buttons');
    assert.ok(items.every((r) => r.getAttribute('aria-checked') !== null), 'the choice is not colour alone');
    const menu = pop(d).querySelector('[role="menu"]');
    items[0].focus();
    await key(d, menu, 'ArrowDown');
    assert.equal(d.w.document.activeElement, items[1]);
    await key(d, menu, 'End');
    assert.equal(d.w.document.activeElement, items[4]);
    await key(d, menu, 'ArrowDown');
    assert.equal(d.w.document.activeElement, items[0], 'wraps round');
    await key(d, menu, 'ArrowUp');
    assert.equal(d.w.document.activeElement, items[4]);
    await key(d, menu, 'Home');
    assert.equal(d.w.document.activeElement, items[0]);
    await d.act(async () => { d.w.document.activeElement.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); });
    await d.settle(250);
    assert.equal(pop(d), null, 'Escape closes the list');
    assert.equal(d.w.document.activeElement, chip(d), 'and the chip has the focus again');
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B', 'nothing was picked');
  });
});

test('on a phone the same list is a bottom sheet with the same rows', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    d.w.matchMedia = (q) => ({ matches: /max-width: 767px/.test(q), addEventListener() {}, removeEventListener() {} });
    await screen(d);
    await openList(d);
    const sheet = d.q('[data-slot="drawer-content"]');
    assert.ok(sheet, 'a sheet, not a popover');
    assert.equal(pop(d), null);
    const items = [...sheet.querySelectorAll('[role="menuitemradio"]')];
    assert.deepEqual(items.map(rowText), ['Auto', 'Fast', 'Smart', 'Synthetic-Chat-A', 'Synthetic-Chat-B']);
    assert.ok(items.every((r) => /min-h-11/.test(r.className)), 'rows are at least 44 px tall');
    await d.click(items[4]);
    await d.settle(300);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B');
  });
});

test('the words come in the interface language', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler, language: 'de-DE' }, async (d) => {
    await screen(d);
    await openList(d);
    assert.match(pop(d).textContent, /Denkstufe/);
    assert.match(pop(d).textContent, /Standard/);
    assert.doesNotMatch(pop(d).textContent, /Thinking level|This choice applies/);
  });
});

test('nine languages: the new strings exist in every catalogue, with no empty text', () => {
  const root = path.join(__dirname, '..', '..');
  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  const read = (rel) => fs.readFileSync(path.join(root, rel), 'utf8');
  for (const locale of locales) {
    const chat = read(`src/v2/i18n/chat/${locale}.ts`);
    const mine = /"chat\.model\.thisChat": "([^"]+)"/.exec(chat);
    assert.ok(mine && mine[1].trim(), `${locale}: chat.model.thisChat`);
    const settings = read(`src/shared/i18n/settings/${locale}.ts`);
    for (const id of ['label', 'description']) {
      const hit = new RegExp(`'features\\.item\\.perChatModel\\.${id}': "([^"]+)"`).exec(settings);
      assert.ok(hit && hit[1].trim(), `${locale}: features.item.perChatModel.${id}`);
    }
  }
  const english = /"chat\.model\.thisChat": "([^"]+)"/.exec(read('src/v2/i18n/chat/en-GB.ts'))[1];
  for (const locale of locales.filter((l) => l !== 'en-GB')) {
    assert.notEqual(/"chat\.model\.thisChat": "([^"]+)"/.exec(read(`src/v2/i18n/chat/${locale}.ts`))[1], english, `${locale} is translated`);
  }
});

test('the feature name is known to the features list', () => {
  const src = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'shared', 'features', 'api.ts'), 'utf8');
  assert.match(src, /'perChatModel'/);
});

test('2-3: a model chosen for a new chat is kept beside the draft: a reload brings it back, sending or signing out takes it away, another account never gets it', async () => {
  const type = (d, text) => d.setValue(d.q('textarea[aria-label="Message"]'), text);
  /** The page is opened with what an earlier one left behind, as this account. */
  const page = async (left, fn) => withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    for (const [k, v] of Object.entries(left)) d.w.localStorage.setItem(k, v);
    await screen(d);
    await fn(d, () => Object.fromEntries(Array.from({ length: d.w.localStorage.length }, (_, i) => d.w.localStorage.key(i)).filter((k) => k.startsWith('noevia:chat-draft')).map((k) => [k, d.w.localStorage.getItem(k)])));
  });
  const PICK = 'noevia:chat-draft-pick';
  let left;
  await page({}, async (d, kept) => {
    await openList(d); await d.click(rowNamed(d, 'Smart')); await d.settle(200);
    await type(d, 'Half a thought');
    left = kept();
    assert.ok(left[PICK]);
  });
  await page(left, async (d, kept) => {
    assert.equal(d.q('textarea[aria-label="Message"]').value, 'Half a thought');
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-A', 'the model he chose, not Auto');
    await openList(d);
    assert.equal(rowNamed(d, 'Smart').getAttribute('aria-checked'), 'true', 'and through the role he chose');
    await d.click(rowNamed(d, 'Smart')); await d.settle(200);
    await d.click(d.q('button[aria-label="Send"]')); await d.settle(300);
    assert.equal(chatBodies(d)[0].model, 'Synthetic-Chat-A');
    assert.equal(kept()[PICK], undefined, 'sent: gone with the draft');
  });
  // Without words there is no draft, and an old pick must not come back with later ones.
  await page({ ...left, 'noevia:chat-drafts': '{}' }, async (d, kept) => {
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto');
    assert.equal(kept()[PICK], undefined);
  });
  await page({ ...left, [PICK]: left[PICK].replace(/"userId":"[^"]*"/, '"userId":"somebody-else"') }, async (d, kept) => {
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto');
    assert.equal(kept()[PICK], undefined);
  });
  await page({ ...left, [PICK]: left[PICK].replace(/"pick":\{[^}]*\}/, '"pick":{"routing":"manual","model":7}') }, async (d) => {
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto', 'nothing that is no choice');
  });
  await page(left, async (d, kept) => {
    (await d.ssr('/src/shared/chat-drafts.ts')).clearAllDrafts();
    assert.deepEqual(kept(), {});
  });
});
