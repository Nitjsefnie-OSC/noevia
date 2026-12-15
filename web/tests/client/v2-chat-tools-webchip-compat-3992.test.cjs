'use strict';
// #3992: compatible wire bridge for Tools sheet web search pins.
// Live servers whose relay path (web_chip_turns.rs) does not yet read `webMode` still inspect `webChip`:
//   - On   -> { webMode: "on",   webChip: true }
//   - Off  -> { webMode: "off",  webChip: false }
//   - Auto -> { webMode: "auto" } (webChip omitted)
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROJECT = { id: 'p1', name: 'Synthetic', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Alpha', updatedAt: 2, createdAt: 2 }, { id: 'c2', title: 'Beta', updatedAt: 1, createdAt: 1 }], createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
const box = (id, label, extra = {}) => ({ id, label, description: '', source: 'builtin', state: 'available', reason: null, active: false, tools: [{ name: `${id}_tool`, description: '', write: false, permission: 'allowed', reason: null }], ...extra });

function world({ failFirstChat = false, tools } = {}) {
  const w = { prefs: { notifications: { replyFinished: true, approvalNeeded: true }, sendKey: 'enter', locale: 'system', ...(tools ? { tools } : {}) }, chats: 0 };
  w.handler = async (rel, method) => {
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [] };
    if (rel === '/api/account/preferences' && method === 'GET') return w.prefs;
    const hist = /^\/api\/chats\/(\w+)\/history$/.exec(rel);
    if (hist && method === 'GET') return { history: [{ role: 'user', content: 'Earlier' }, { role: 'assistant', content: 'Earlier answer' }], revision: 'r1' };
    if (hist && method === 'POST') return { ok: true, revision: `r${Date.now()}` };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [box('core', 'Core'), box('web-search', 'Web search')] };
    if (rel === '/api/chat') {
      w.chats += 1;
      if (failFirstChat && w.chats === 1) return json({ error: 'Transient error.' }, 500);
      return sse({ type: 'delta', text: `Reply ${w.chats}.` }, { type: 'done', model: 'm' });
    }
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return w;
}

async function mountChat(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/v2/data/chat-tools.ts')).resetChatTools();
  (await d.ssr('/src/shared/user-preferences.ts')).clearPreferences();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
}

const chatPosts = (d) => d.requests.filter((r) => r.url === '/api/chat' && r.method === 'POST' && !r.body?.compactOnly);
async function send(d, text) {
  const before = chatPosts(d).length;
  await d.setValue(d.q('textarea[aria-label="Message"]'), text);
  await d.click(d.q('button[aria-label="Send"]'));
  await d.waitFor(() => chatPosts(d).length === before + 1, { what: `/api/chat POST for "${text}"` });
  await d.waitFor(() => d.q('button[aria-label="Send"]') && !d.q('button[aria-label="Stop"]'), { what: 'reply finished' });
  return chatPosts(d).at(-1).body;
}
async function openSheet(d) {
  if (!d.q('[data-tools-sheet]')) await d.click(await d.waitFor(() => d.q('button[data-control="tools"]'), { what: 'Tools button' }));
  return d.waitFor(() => d.q('[data-tools-sheet]'), { what: 'Tools sheet' });
}
const choose = async (d, id) => d.click(d.q(`[role="radiogroup"][aria-label="Web search"] [data-choice="${id}"]`));

test('#3992: webModeRequest mirrors On/Off onto legacy webChip and omits it for Auto', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: world().handler }, async (d) => {
    const tools = await d.ssr('/src/v2/data/chat-tools.ts');
    tools.resetChatTools();
    assert.deepEqual(tools.webModeRequest('c1'), { webMode: 'auto' });
    assert.equal('webChip' in tools.webModeRequest('c1'), false);

    tools.chooseWebMode('c1', 'on');
    assert.deepEqual(tools.webModeRequest('c1'), { webMode: 'on', webChip: true });

    tools.chooseWebMode('c1', 'off');
    assert.deepEqual(tools.webModeRequest('c1'), { webMode: 'off', webChip: false });

    tools.chooseWebMode('c1', 'auto');
    assert.deepEqual(tools.webModeRequest('c1'), { webMode: 'auto' });
    assert.equal('webChip' in tools.webModeRequest('c1'), false);
  });
});

test('#3992: /api/chat sends webChip true for On, false for Off, omits for Auto, and preserves across Retry/Regenerate', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: world().handler }, async (d) => {
    await mountChat(d);

    // Default Auto -> omits webChip
    const autoBody = await send(d, 'Default auto turn');
    assert.equal(autoBody.webMode, 'auto');
    assert.equal('webChip' in autoBody, false);

    // Pin On -> sends webMode: "on" AND webChip: true
    await openSheet(d);
    await choose(d, 'on');
    const onBody = await send(d, 'Explicit web on turn');
    assert.equal(onBody.webMode, 'on');
    assert.equal(onBody.webChip, true);
    assert.equal('turnToolboxes' in onBody, false);

    // Pin Off -> sends webMode: "off" AND webChip: false, preserved on Regenerate
    await openSheet(d);
    await choose(d, 'off');
    const offBody = await send(d, 'Explicit web off turn');
    assert.equal(offBody.webMode, 'off');
    assert.equal(offBody.webChip, false);
    const beforeRegen = chatPosts(d).length;
    await d.click(await d.waitFor(() => d.qa('button[aria-label="Regenerate"]').at(-1), { what: 'Regenerate button' }));
    await d.waitFor(() => chatPosts(d).length === beforeRegen + 1, { what: 'regenerate POST' });
    assert.equal(chatPosts(d).at(-1).body.webMode, 'off');
    assert.equal(chatPosts(d).at(-1).body.webChip, false);

    // Return to Auto -> omits webChip again
    await openSheet(d);
    await choose(d, 'auto');
    const backAuto = await send(d, 'Back to auto');
    assert.equal(backAuto.webMode, 'auto');
    assert.equal('webChip' in backAuto, false);
  });

  // Retry carries webChip: true when pinned On
  await withDom(server, { hash: '#/chat/c1', handler: world({ failFirstChat: true }).handler }, async (d) => {
    await mountChat(d);
    await openSheet(d);
    await choose(d, 'on');
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Fails first');
    await d.click(d.q('button[aria-label="Send"]'));
    const retry = await d.waitFor(() => d.qa('button').find((b) => b.textContent.trim() === 'Retry'), { what: 'Retry button' });
    assert.equal(chatPosts(d).at(-1).body.webMode, 'on');
    assert.equal(chatPosts(d).at(-1).body.webChip, true);
    const beforeRetry = chatPosts(d).length;
    await d.click(retry);
    await d.waitFor(() => chatPosts(d).length === beforeRetry + 1, { what: 'retry POST' });
    assert.equal(chatPosts(d).at(-1).body.webMode, 'on');
    assert.equal(chatPosts(d).at(-1).body.webChip, true);
  });
});
