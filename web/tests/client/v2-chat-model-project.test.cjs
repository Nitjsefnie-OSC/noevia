'use strict';
// #223 A project chat can override the model for this chat only (web PR B, stacked on PR A, behind the server's `perChatModel` feature).
// With the feature off the project picker is exactly what it was and no request carries a model. With it on, a project chat's sheet shows a "This chat" section
// (Auto, then the installed chat models; a pick is saved ON THE CHAT and sent with each message) above the project's own controls, which stay and are
// labelled "Project default" (what is saved to the project, for every chat in it). The server decides who wins (chat, then project, then the account default).
// jsdom through Vite SSR with a fetch stub (not a real browser: layout, focus rings and the sheet's drag are checked in Chrome on the QA stub).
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
// A project on a manual model: true Auto for one chat has to beat it, and the project must stay manual.
const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'pc1', title: 'Dinners', updatedAt: 1, createdAt: 1 }], routing: 'manual', model: 'Synthetic-Chat-A', createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });

function world({ flag = true, chat = {}, free = [], slowConfig = null, models = MODELS } = {}) {
  const w = { free, project: { ...PROJECT, chats: [{ ...PROJECT.chats[0], ...chat }] }, freeSaves: [], projectChatSaves: [], configSaves: [], history: {} };
  w.handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [w.project], freeChats: w.free };
    if (rel === '/api/features') return { flags: flag === 'absent' ? {} : { perChatModel: flag } };
    if (rel === '/api/freechats' && method === 'POST') { w.free = body.chats; w.freeSaves.push(body.chats); return { ok: true }; }
    if (rel === '/api/projects/p1/chats' && method === 'POST') { w.project = { ...w.project, chats: body.chats }; w.projectChatSaves.push(body.chats); return { ok: true }; }
    if (rel === '/api/projects/p1/config' && method === 'POST') {
      w.configSaves.push(body);
      const apply = () => { w.project = { ...w.project, ...body }; return { ok: true }; };
      return slowConfig ? slowConfig.then(apply) : apply();
    }
    let m;
    if ((m = /^\/api\/chats\/([^/]+)\/history$/.exec(rel))) {
      if (method === 'GET') return w.history[m[1]] ? { history: w.history[m[1]], revision: 'r1' } : { history: [], revision: 'r0' };
      w.history[m[1]] = body.history; return { ok: true, revision: `r${Date.now()}` };
    }
    if (rel === '/api/models/installed') return models;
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
const chatRows = (d) => d.qa('[data-slot="popover-content"] [role="menuitemradio"]');
const rowText = (el) => el.querySelector('span span').textContent.trim();
const chatRow = (d, name) => chatRows(d).find((r) => rowText(r) === name);
// The project's own section; the picker's Roles group (a free chat's Fast / Smart rows) is a group too, and is not the project section.
const group = (d) => d.q('[data-slot="popover-content"] [role="group"]:not([data-model-roles])');
const projectButton = (d, text) => [...group(d).querySelectorAll('button')].find((b) => b.textContent.includes(text));
const headings = (d) => d.qa('[data-slot="popover-content"] h3').map((h) => h.textContent.trim());
async function openList(d) { await d.click(chip(d)); await d.settle(300); }
const send = async (d, text) => { await d.setValue(d.q('textarea[aria-label="Message"]'), text); await d.click(d.q('button[aria-label="Send"]')); await d.settle(300); };
const chatBodies = (d) => d.requests.filter((r) => r.url === '/api/chat' && r.method === 'POST').map((r) => r.body);
const lastProjectSave = (w) => w.projectChatSaves[w.projectChatSaves.length - 1];
const key = (d, el, k) => d.act(async () => { el.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true })); });
const noModelFields = (o) => { assert.equal('routing' in o, false); assert.equal('model' in o, false); };

test('the rules: taking a chat\'s choice away sends both saved fields as null', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/chat-model-choice.ts');
  assert.deepEqual(m.clearedFields(), { routing: null, model: null });
  assert.equal(m.choiceOf(m.clearedFields()), null, 'a cleared chat holds no choice');
});

for (const flag of [false, 'absent']) {
  test(`feature ${flag === 'absent' ? 'absent' : 'off'}: a project chat's picker is the project picker, nothing is added, no request carries a model`, async () => {
    const w = world({ flag });
    await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
      await screen(d);
      assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-A', "the project's model, no marker");
      assert.equal(chip(d).textContent.includes('this chat'), false);
      await openList(d);
      assert.equal(chatRows(d).length, 0, 'no per-chat rows');
      assert.deepEqual(headings(d), [], 'no sections');
      assert.equal(group(d), null);
      assert.doesNotMatch(pop(d).textContent, /This chat|Project default|applies to this chat only/);
      const pick = d.qa('[data-slot="popover-content"] button').find((b) => b.textContent.includes('Synthetic-Chat-B'));
      assert.ok(pick && !pick.disabled, 'the project rows are live, as today');
      await d.click(pick);
      await d.settle(300);
      assert.deepEqual(w.configSaves, [{ routing: 'manual', model: 'Synthetic-Chat-B' }], 'saved to the project, as today');
      await send(d, 'Plan Friday');
      noModelFields(chatBodies(d)[0]);
      assert.equal(chatBodies(d)[0].projectId, 'p1');
      for (const saved of w.projectChatSaves) for (const c of saved) noModelFields(c);
    });
  });
}

test('feature on, a project chat with no choice: "This chat" on top (nothing ticked), "Project default" below; the chip is the project\'s as today', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-A', 'no choice: what the project resolves to, not invented');
    assert.equal(chip(d).textContent.includes('this chat'), false, 'no marker without a choice');
    await openList(d);
    assert.deepEqual(headings(d), ['This chat', 'Project default']);
    const sections = d.qa('[data-slot="popover-content"] section, [data-slot="popover-content"] [role="group"]');
    assert.equal(sections.length, 2);
    for (const s of sections) assert.equal(d.w.document.getElementById(s.getAttribute('aria-labelledby')).tagName, 'H3', 'each section is named by its heading');
    assert.match(pop(d).textContent, /This choice applies to this chat only\./);
    assert.match(pop(d).textContent, /Saved to the project\. Every chat in it uses this, unless the chat has its own choice\./);
    assert.deepEqual(chatRows(d).map(rowText), ['Auto', 'Synthetic-Chat-A', 'Synthetic-Chat-B']);
    assert.deepEqual(chatRows(d).map((r) => r.getAttribute('aria-checked')), ['false', 'false', 'false'], 'the chat holds no choice: nothing is ticked');
    assert.equal(pop(d).querySelector('[role="menuitem"]'), null, 'nothing to give back yet');
    // The "This chat" section comes before the project's own controls.
    const thisChat = pop(d).querySelector('section');
    assert.ok(thisChat.compareDocumentPosition(group(d)) & d.w.Node.DOCUMENT_POSITION_FOLLOWING);
    // The project's controls are the ones the project picker has: Auto and the models, the project's own model ticked.
    const project = [...group(d).querySelectorAll('button')].map((b) => b.textContent);
    assert.ok(project.some((t) => t.startsWith('Auto')), 'the project Auto');
    assert.ok(project.some((t) => t.includes('Synthetic-Chat-A')) && project.some((t) => t.includes('Synthetic-Chat-B')));
    assert.ok(projectButton(d, 'Synthetic-Chat-A').querySelector('[data-model-check]'), "the project's model is ticked");
    assert.equal(projectButton(d, 'Synthetic-Chat-B').querySelector('[data-model-check]'), null);
    assert.equal(group(d).querySelector('[role="menuitemradio"]'), null, 'the project rows are not the per-chat menu');
    await send(d, 'Plan Friday');
    noModelFields(chatBodies(d)[0]);
    assert.equal(w.configSaves.length, 0);
    for (const saved of w.projectChatSaves) for (const c of saved) noModelFields(c);
  });
});

test('picking a model for this chat: the chip says so, it is saved on the chat at once and sent with the next message; the project\'s own config is not touched', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    await openList(d);
    await d.click(chatRow(d, 'Synthetic-Chat-B'));
    await d.settle(300);
    assert.equal(pop(d), null, 'picking closes the list');
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B, this chat only');
    assert.deepEqual([...chip(d).querySelectorAll('span')].map((x) => x.textContent), ['Synthetic-Chat-B', 'this chat'], 'the name, then a small marker');
    const saved = lastProjectSave(w).find((c) => c.id === 'pc1');
    assert.equal(saved.routing, 'manual');
    assert.equal(saved.model, 'Synthetic-Chat-B');
    assert.equal(saved.title, 'Dinners', 'nothing else on the chat changed');
    assert.equal(w.freeSaves.length, 0, 'the free chat list is not written');
    await send(d, 'Plan Friday');
    const body = chatBodies(d)[0];
    assert.equal(body.routing, 'manual');
    assert.equal(body.model, 'Synthetic-Chat-B');
    assert.equal(body.projectId, 'p1');
    assert.equal(w.configSaves.length, 0, 'zero project-config saves');
    assert.equal(w.project.model, 'Synthetic-Chat-A');
    assert.equal(w.project.routing, 'manual');
    // Every later turn carries it again.
    await send(d, 'And Saturday');
    assert.equal(chatBodies(d)[1].model, 'Synthetic-Chat-B');
    // Open again: the pick is ticked, and there is a way back to the project.
    await openList(d);
    assert.deepEqual(chatRows(d).map((r) => r.getAttribute('aria-checked')), ['false', 'false', 'true']);
    assert.equal(pop(d).querySelector('[role="menuitem"]').textContent.trim(), 'Use the project default (Synthetic-Chat-A)');
  });
});

test('Auto for this chat is true Auto: it is sent as {routing:"auto"} and beats a project on a manual model, which stays manual', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    await openList(d);
    await d.click(chatRow(d, 'Auto'));
    await d.settle(300);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto, this chat only');
    const saved = lastProjectSave(w).find((c) => c.id === 'pc1');
    assert.equal(saved.routing, 'auto');
    assert.equal('model' in saved, false, 'Auto keeps no model');
    await send(d, 'Plan Friday');
    const body = chatBodies(d)[0];
    assert.equal(body.routing, 'auto');
    assert.equal('model' in body, false, 'Auto sends no model');
    assert.equal(w.configSaves.length, 0, 'the project was not saved');
    assert.equal(w.project.routing, 'manual');
    assert.equal(w.project.model, 'Synthetic-Chat-A', 'the project is still on its manual model');
    // Back from a model to Auto drops the stored model.
    await openList(d);
    await d.click(chatRow(d, 'Synthetic-Chat-B'));
    await d.settle(300);
    await openList(d);
    await d.click(chatRow(d, 'Auto'));
    await d.settle(300);
    const afterAuto = lastProjectSave(w).find((c) => c.id === 'pc1');
    assert.equal(afterAuto.routing, 'auto');
    assert.equal(afterAuto.model, null, 'the stored model is cleared');
  });
});

test('the project-level controls still save to the project, under "Project default", and leave the chat alone', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    await openList(d);
    assert.equal(d.w.document.getElementById(group(d).getAttribute('aria-labelledby')).textContent.trim(), 'Project default');
    await d.click(projectButton(d, 'Synthetic-Chat-B'));
    await d.settle(300);
    assert.deepEqual(w.configSaves, [{ routing: 'manual', model: 'Synthetic-Chat-B' }]);
    assert.equal(w.projectChatSaves.length, 0, 'the chat was not written');
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B', 'no choice on the chat: the chip follows the project, with no marker');
    await openList(d);
    await d.click(projectButton(d, 'Auto'));
    await d.settle(300);
    assert.deepEqual(w.configSaves[1], { routing: 'auto', model: null }, "the project's own Auto clears the project's model (#228); the chat's 'Use the project default' is a different call");
    assert.equal(w.projectChatSaves.length, 0);
    await send(d, 'Plan Friday');
    noModelFields(chatBodies(d)[0]);
  });
});

test('project rows stay disabled while a project save is in flight, as today; the chat rows are not the project\'s save', async () => {
  let release;
  const w = world({ slowConfig: new Promise((r) => { release = r; }) });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    await openList(d);
    await d.click(projectButton(d, 'Synthetic-Chat-B'));
    await d.settle(100);
    assert.equal(w.configSaves.length, 1);
    assert.ok(projectButton(d, 'Synthetic-Chat-A').disabled, 'busy: the project rows are disabled');
    assert.ok(projectButton(d, 'Auto').disabled);
    release();
    await d.settle(300);
  });
});

test('a saved choice on a project chat comes back after a reload; "Use the project default" gives the chat back to its project and nothing is sent after that', async () => {
  const w = world({ chat: { routing: 'manual', model: 'Synthetic-Chat-B' } });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B, this chat only', 'restored from the saved chat');
    await openList(d);
    assert.deepEqual(chatRows(d).map((r) => r.getAttribute('aria-checked')), ['false', 'false', 'true']);
    assert.ok(projectButton(d, 'Synthetic-Chat-A').querySelector('[data-model-check]'), "the project's own tick is still on the project's model");
    await d.click(pop(d).querySelector('[role="menuitem"]'));
    await d.settle(300);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-A', 'back to what the project says, no marker');
    const saved = lastProjectSave(w).find((c) => c.id === 'pc1');
    assert.equal(saved.routing, null);
    assert.equal(saved.model, null);
    assert.equal(w.configSaves.length, 0);
    await send(d, 'Plan Friday');
    noModelFields(chatBodies(d)[0]);
  });
  // The reload: the server's copy had the two fields cleared.
  w.project = { ...w.project, chats: w.project.chats.map((c) => (c.routing === null ? { id: c.id, title: c.title, updatedAt: c.updatedAt, createdAt: c.createdAt, preview: c.preview } : c)) };
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-A');
  });
});

test('#228: a model the server says cannot chat or be served is not listed in "This chat" (nor in the project\'s list); a chat that still holds one shows it as its choice', async () => {
  const hidden = [{ name: 'Synthetic-No-Chat', sizeGB: 2, loaded: false, labels: [], maxContext: 8192, chatCapable: false }, { name: 'Synthetic-No-Serve', sizeGB: 3, loaded: false, labels: [], maxContext: 8192, servable: false }];
  const w = world({ models: [...MODELS, ...hidden], chat: { routing: 'manual', model: 'Synthetic-No-Chat' } });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-No-Chat, this chat only', 'the stored choice is still the current one, shown plainly');
    await openList(d);
    assert.deepEqual(chatRows(d).map(rowText), ['Auto', 'Synthetic-Chat-A', 'Synthetic-Chat-B'], 'hidden rows are hidden here too');
    assert.deepEqual(chatRows(d).map((r) => r.getAttribute('aria-checked')), ['false', 'false', 'false'], 'no listed model is ticked');
    assert.doesNotMatch(pop(d).textContent, /Synthetic-No-/, 'the list says nothing of the hidden models');
    assert.equal([...group(d).querySelectorAll('button')].some((b) => /Synthetic-No-/.test(b.textContent)), false, "nor in the project's list");
    assert.ok(pop(d).querySelector('[role="menuitem"]'), 'the way back to the project is offered');
    await send(d, 'Plan Friday');
    assert.equal(chatBodies(d)[0].model, 'Synthetic-No-Chat', 'the saved choice is still sent: the server decides what answers');
  });
});

test('a choice that was saved before a reload is sent on the first message after it', async () => {
  const w = world({ chat: { routing: 'auto' } });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto, this chat only');
    await send(d, 'Plan Friday');
    assert.equal(chatBodies(d)[0].routing, 'auto');
    assert.equal(w.configSaves.length, 0);
  });
});

test('a free chat still works as in PR A: no project section, Auto ticked, a pick is sent', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto');
    await openList(d);
    assert.deepEqual(headings(d), ['This chat', 'Every chat'], '#4069: the two scopes are named; no project section');
    assert.equal(group(d), null);
    assert.deepEqual(chatRows(d).map((r) => r.getAttribute('aria-checked')), ['true', 'false', 'false', 'false', 'false'], 'Auto, the Fast and Smart role rows, then the models');
    await d.click(chatRow(d, 'Synthetic-Chat-B'));
    await d.settle(250);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B', 'a free chat has no project: no "this chat" marker');
    await send(d, 'Plan Friday');
    assert.equal(chatBodies(d)[0].model, 'Synthetic-Chat-B');
    assert.equal(chatBodies(d)[0].spaceId, 'free');
    assert.equal(w.projectChatSaves.length, 0);
  });
});

test('keyboard: arrows, Home and End move through the "This chat" rows and the way back; the first row is the Tab stop when nothing is ticked; Escape returns focus to the chip', async () => {
  const w = world({ chat: { routing: 'manual', model: 'Synthetic-Chat-B' } });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    chip(d).focus();
    await openList(d);
    const items = chatRows(d);
    const back = pop(d).querySelector('[role="menuitem"]');
    assert.deepEqual(items.map((r) => r.tabIndex), [-1, -1, 0], 'one stop for Tab: the ticked row');
    assert.equal(back.tabIndex, -1);
    assert.ok([...items, back].every((r) => r.tagName === 'BUTTON'), 'rows are real buttons');
    assert.ok(items.every((r) => r.getAttribute('aria-checked') !== null), 'the choice is not colour alone');
    const menu = pop(d).querySelector('[role="menu"]');
    items[0].focus();
    await key(d, menu, 'End');
    assert.equal(d.w.document.activeElement, back, 'End reaches the way back');
    await key(d, menu, 'ArrowDown');
    assert.equal(d.w.document.activeElement, items[0], 'wraps round');
    await key(d, menu, 'ArrowUp');
    assert.equal(d.w.document.activeElement, back);
    await key(d, menu, 'Home');
    assert.equal(d.w.document.activeElement, items[0]);
    await d.act(async () => { d.w.document.activeElement.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); });
    await d.settle(250);
    assert.equal(pop(d), null, 'Escape closes the list');
    assert.equal(d.w.document.activeElement, chip(d), 'and the chip has the focus again');
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B, this chat only', 'nothing was picked');
  });
  const w2 = world();
  await withDom(server, { hash: '#/chat/pc1', handler: w2.handler }, async (d) => {
    await screen(d);
    await openList(d);
    assert.deepEqual(chatRows(d).map((r) => r.tabIndex), [0, -1, -1], 'nothing ticked: Tab stops on Auto');
  });
});

test('on a phone the same two sections are a bottom sheet; the rows are at least 44 px tall', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    d.w.matchMedia = (q) => ({ matches: /max-width: 767px/.test(q), addEventListener() {}, removeEventListener() {} });
    await screen(d);
    await openList(d);
    const sheet = d.q('[data-slot="drawer-content"]');
    assert.ok(sheet, 'a sheet, not a popover');
    assert.equal(pop(d), null);
    assert.deepEqual([...sheet.querySelectorAll('h3')].map((h) => h.textContent.trim()), ['This chat', 'Project default']);
    const items = [...sheet.querySelectorAll('[role="menuitemradio"]')];
    assert.deepEqual(items.map(rowText), ['Auto', 'Synthetic-Chat-A', 'Synthetic-Chat-B']);
    assert.ok(items.every((r) => /min-h-11/.test(r.className)), 'rows are at least 44 px tall');
    await d.click(items[2]);
    await d.settle(300);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Synthetic-Chat-B, this chat only');
  });
});

test('the words come in the interface language', async () => {
  const w = world({ chat: { routing: 'manual', model: 'Synthetic-Chat-B' } });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler, language: 'de-DE' }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Modell Synthetic-Chat-B, nur dieser Chat');
    assert.match(chip(d).textContent, /dieser Chat/);
    await openList(d);
    assert.deepEqual(headings(d), ['Dieser Chat', 'Projekt-Standard']);
    assert.match(pop(d).textContent, /Projekt-Standard verwenden \(Synthetic-Chat-A\)/);
    assert.doesNotMatch(pop(d).textContent, /Project default|This chat/);
  });
});

test('nine languages: the new strings exist in every catalogue, are translated, and keep their placeholders', () => {
  const root = path.join(__dirname, '..', '..');
  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  const keys = { 'chat.model.sectionThisChat': [], 'chat.model.sectionProject': [], 'chat.model.sectionProjectHint': [], 'chat.model.useProject': ['{name}'], 'chat.model.chipThisChat': [], 'chat.model.ariaThisChat': ['{name}'], 'chat.model.ariaThisChatEffort': ['{name}', '{effort}'] };
  const read = (locale, k) => {
    const hit = new RegExp(`"${k.replace(/\./g, '\\.')}": "([^"]+)"`).exec(fs.readFileSync(path.join(root, `src/v2/i18n/chat/${locale}.ts`), 'utf8'));
    return hit && hit[1].trim();
  };
  for (const [k, placeholders] of Object.entries(keys)) {
    const english = read('en-GB', k);
    assert.ok(english, `en-GB: ${k}`);
    for (const locale of locales) {
      const text = read(locale, k);
      assert.ok(text, `${locale}: ${k}`);
      for (const p of placeholders) assert.ok(text.includes(p), `${locale}: ${k} keeps ${p}`);
      if (locale !== 'en-GB') assert.notEqual(text, english, `${locale}: ${k} is translated`);
    }
  }
});
