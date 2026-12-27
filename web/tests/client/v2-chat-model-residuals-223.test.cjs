'use strict';
// #223 Review residuals on the per-chat model choice (Opus review of #227 @1f131f2f):
//   R1 a project that does not run on this server's own models is not offered "This chat" (the server refuses every such send with 409 `chat_model_deferred`);
//   R2 the chat's own gone model: the `chat` fallback role gives a note, and the chip reads Auto;
//   R4 the server's refusals of the chat's own choice are worded in the interface language, with a way back to Auto / the project default.
// jsdom through Vite SSR with a fetch stub (not a real browser).
const { mergeSaved } = require('./chat-list-stub.cjs');
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const MODELS = [
  { name: 'Synthetic-Chat-A', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: true },
  { name: 'Synthetic-Chat-B', sizeGB: 4.2, loaded: false, labels: [], maxContext: 32768, suggested: false },
];
const PROVIDERS = [
  { id: 'default', label: 'Local inference', baseUrl: 'http://engine/v1', isDefault: true, managed: true },
  { id: 'hosted1', label: 'Synthetic Hosted', baseUrl: 'https://hosted.example/v1', isDefault: false, managed: false },
  { id: 'gpt1', label: 'Synthetic ChatGPT', baseUrl: 'https://chatgpt.example/v1', kind: 'chatgpt-oauth', isDefault: false, managed: false },
];
const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'pc1', title: 'Dinners', updatedAt: 1, createdAt: 1 }], routing: 'manual', model: 'Synthetic-Chat-A', createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });

function world({ project = {}, chat = {}, free = [], chatReply = null, models = MODELS } = {}) {
  const w = { free, project: { ...PROJECT, ...project, chats: [{ ...PROJECT.chats[0], ...chat }] }, freeSaves: [], projectChatSaves: [], history: {} };
  w.handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [w.project], freeChats: w.free };
    if (rel === '/api/features') return { flags: { perChatModel: true } };
    if (rel === '/api/freechats' && method === 'POST') { w.free = mergeSaved(w.free, body.chats); w.freeSaves.push(body.chats); return { ok: true }; }
    if (rel === '/api/projects/p1/chats' && method === 'POST') { w.project = { ...w.project, chats: mergeSaved(w.project.chats, body.chats) }; w.projectChatSaves.push(body.chats); return { ok: true }; }
    if (rel === '/api/projects/p1/config' && method === 'POST') { w.project = { ...w.project, ...body }; return { ok: true }; }
    let m;
    if ((m = /^\/api\/chats\/([^/]+)\/history$/.exec(rel))) {
      if (method === 'GET') return w.history[m[1]] ? { history: w.history[m[1]], revision: 'r1' } : { history: [], revision: 'r0' };
      w.history[m[1]] = body.history; return { ok: true, revision: `r${Date.now()}` };
    }
    if (rel === '/api/models/installed') return models;
    if (rel === '/api/providers' && method === 'GET') return { providers: PROVIDERS };
    if (rel === '/api/auto-roles') return { configured: true, roles: { fast: 'Synthetic-Chat-B', smart: 'Synthetic-Chat-A' }, machineModels: [] };
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    if (rel === '/api/chat') return chatReply ? chatReply(body) : sse({ type: 'meta', model: body.model || 'Synthetic-Chat-A' }, { type: 'delta', text: 'Done.' }, { type: 'done', model: body.model || 'Synthetic-Chat-A' });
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
const chip = (d) => d.q('button[aria-label^="Model "]');
const rows = (d) => d.qa('[data-slot="popover-content"] [role="menuitemradio"]');
const rowText = (el) => el.querySelector('span span').textContent.trim();
const headings = (d) => d.qa('[data-slot="popover-content"] h3').map((h) => h.textContent.trim());
async function openList(d) { await d.click(chip(d)); await d.settle(300); }
const send = async (d, text) => { await d.setValue(d.q('textarea[aria-label="Message"]'), text); await d.click(d.q('button[aria-label="Send"]')); await d.settle(400); };
const chatBodies = (d) => d.requests.filter((r) => r.url === '/api/chat' && r.method === 'POST').map((r) => r.body);

for (const [provider, what] of [['hosted1', 'a hosted service'], ['gpt1', 'a ChatGPT account'], ['gone-provider', 'a provider that is not listed']]) {
  test(`R1: a project on ${what} keeps the project picker: no "This chat" section, and a message carries no model choice`, async () => {
    const w = world({ project: { provider }, chat: { routing: 'manual', model: 'Synthetic-Chat-B' } });
    await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
      await screen(d);
      await openList(d);
      assert.ok(d.requests.some((r) => r.url === '/api/providers'), 'the providers were read (a failed read would also hide it, so check it was asked)');
      assert.deepEqual(headings(d), [], 'no sections');
      assert.equal(rows(d).length, 0, 'no per-chat rows');
      await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
      await d.settle(100);
      await send(d, 'Plan Friday');
      const body = chatBodies(d)[0];
      assert.ok(body, 'the message was sent');
      assert.equal('routing' in body, false, 'the stale per-chat choice is not sent to a project the server cannot honour it for');
      assert.equal('model' in body, false);
    });
  });
}

test('R1: a project on this server\'s own provider (named, or by its legacy name) still offers "This chat"', async () => {
  for (const provider of ['default', 'lemonade', undefined]) {
    const w = world({ project: provider === undefined ? {} : { provider } });
    await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
      await screen(d);
      await openList(d);
      assert.ok(d.q('[data-picker-scope] [data-scope="chat"]'), `This chat scope toggle is offered (${provider})`);
      assert.ok(rows(d).length >= 3, 'Auto and the models');
    });
  }
});

test('R2: the server\'s `chat` fallback gives a note in words, and an unknown role is still dropped', async () => {
  const f = await server.ssrLoadModule('/src/shared/route-fallbacks.ts');
  const n = await server.ssrLoadModule('/src/v2/lib/route-fallback-note.ts');
  const got = f.parseFallbacks([{ role: 'chat', was: 'Synthetic-Gone-Z', now: 'Synthetic-Chat-A', why: 'model_gone' }, { role: 'nonsense', was: 'a', now: 'b', why: 'model_gone' }]);
  assert.equal(got.length, 1);
  assert.equal(got[0].role, 'chat');
  assert.match(n.fallbackSentence(got[0]), /^This chat used .+ because .+ is no longer installed\.$/);
  assert.match(n.fallbackSentence({ ...got[0], why: '' }), /^This chat used .+ instead of .+\.$/);
  assert.doesNotMatch(n.fallbackSentence(got[0]), /settings\.engine|role/i, 'no raw key, not called a "role"');
});

test('R2: a chat model that is installed but failed to load says so (why load_failed), not the generic sentence', async () => {
  const f = await server.ssrLoadModule('/src/shared/route-fallbacks.ts');
  const n = await server.ssrLoadModule('/src/v2/lib/route-fallback-note.ts');
  const got = f.parseFallbacks([{ role: 'chat', was: 'Synthetic-Heavy-Z', now: 'Synthetic-Chat-A', why: 'load_failed' }]);
  assert.equal(got.length, 1);
  assert.equal(got[0].why, 'load_failed');
  const s = n.fallbackSentence(got[0]);
  assert.match(s, /^.+ couldn't load, so .+ answered\.$/);
  assert.doesNotMatch(s, /no longer installed|instead of/, 'not the model_gone or the generic words');
  assert.match(n.fallbackSentence({ ...got[0], why: 'model_gone' }), /no longer installed/, 'model_gone is unchanged');
});

test('R2: a project chat whose held model is gone reads Auto on the chip, still marked as this chat', async () => {
  const w = world({ chat: { routing: 'manual', model: 'Synthetic-Gone-Z' } });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto, this chat only');
  });
});

test('R4: the server\'s refusals are worded in the interface language, and "Use Auto" takes the choice away', async () => {
  const f = await server.ssrLoadModule('/src/shared/failure-copy.ts');
  const say = (k) => `<${k}>`;
  for (const [code, key] of [['chat_model_deferred', 'modelDeferred'], ['chat_model_invalid', 'modelInvalid'], ['chat_model_refused', 'modelRefused'], ['chat_model_unavailable', 'modelUnavailable'], ['chat_model_not_chat', 'modelNotChat']]) {
    assert.equal(f.failureCopy(Object.assign(new Error('English server text'), { code }), say), `<chat.failure.${key}>`);
    assert.equal(f.isChatModelRefusal(Object.assign(new Error('x'), { code })), true);
  }
  assert.equal(f.isChatModelRefusal(new Error('x')), false);
  assert.equal(f.isChatModelRefusal(Object.assign(new Error('x'), { code: 'engine_busy' })), false);
});

for (const [name, reply, sentence] of [
  ['chat_model_deferred', () => json({ error: 'Deferred to Core', code: 'chat_model_deferred' }, 409), /model choice can't be used right now/],
  ['chat_model_invalid', () => json({ error: 'Invalid', code: 'chat_model_invalid' }, 400), /model choice isn't valid/],
  ['chat_model_unavailable', () => json({ error: 'Model is not served', code: 'chat_model_unavailable' }, 409), /isn't available right now/],
  ['chat_model_not_chat', () => json({ error: 'Embedding model', code: 'chat_model_not_chat' }, 409), /can't chat/],
  ['an uncoded 409 for a chat holding a model that cannot answer a chat', () => json({ error: 'That model is not a chat model' }, 409), /can't answer here/],
]) {
  test(`R4: ${name}: a sentence in words, a "Use Auto" button, and the next message carries no choice`, async () => {
    const w = world({ chatReply: reply });
    await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
      await screen(d);
      await openList(d);
      const b = rows(d).find((r) => rowText(r) === 'Synthetic-Chat-B');
      assert.ok(b, 'a live row');
      await d.click(b);
      await d.settle(300);
      await send(d, 'Plan Friday');
      assert.deepEqual(chatBodies(d)[0] && { routing: chatBodies(d)[0].routing, model: chatBodies(d)[0].model }, { routing: 'manual', model: 'Synthetic-Chat-B' });
      const card = d.q('[role="alert"]');
      assert.ok(card, 'the failure card');
      assert.match(card.textContent, sentence);
      assert.doesNotMatch(card.textContent, /Deferred to Core|Invalid|not a chat model|Model is not served|Embedding model/, 'the server\'s English text is not shown');
      const useAuto = [...card.querySelectorAll('button')].find((x) => x.textContent.includes('Use Auto'));
      assert.ok(useAuto, 'Use Auto is offered');
      await d.click(useAuto);
      await d.settle(300);
      assert.equal(chip(d).getAttribute('aria-label'), 'Model Auto');
      w.chatReply = null;
    });
  });
}
