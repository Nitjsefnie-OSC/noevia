'use strict';
// L38 PR 7b: the Web chip is gone. The composer has one Tools button that opens the Tools sheet. Web search is decided by the server for each message
// (`webMode` 'auto'); the person can pin it on or off for one chat. Standard tools are on and each can be switched off for good (saved in the account's
// preferences, `tools.off`). Personal tools (the server marks them `personal: true`) are off outside the Diary and stay off until the person keeps one on
// (`tools.personal`).
//
// This replaces v2-composer-no-tools-button (the P0 of 2026-12-02: "no manual Tools button, no manual tools override in /api/chat"). The owner's newer
// instruction (2026-12-15, BRIEF annotation 5: tools picked automatically, personal ones enabled by the user, everything else on unless chosen off) needs a
// user control, so the button exists. The spirit of that P0 stays, as assertions below: (a) a default turn sends no tool list, (b) the sheet writes only
// preferences plus a per-chat webMode and never a hand-picked per-turn tool list into /api/chat, (c) personal tools are off by default outside the Diary.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Dinners', updatedAt: 2, createdAt: 2 }, { id: 'c2', title: 'Lunches', updatedAt: 1, createdAt: 1 }], createdAt: 1, updatedAt: 1 };
const FREE = { id: 'f1', title: 'Loose ends', updatedAt: 1, createdAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
const box = (id, label, extra = {}) => ({ id, label, description: '', source: 'builtin', state: 'available', reason: null, active: false, tools: [{ name: `${id}_tool`, description: '', write: false, permission: 'allowed', reason: null }], ...extra });
const BOXES = [
  box('core', 'Core'),
  box('web-search', 'Web search'),
  box('project-docs', 'Project documents'),
  box('diary', 'Diary', { personal: true }),
  box('nextcloud-mail', 'Mail', { personal: true, state: 'unavailable', reason: 'Not connected' }),
  box('code', 'Code', { source: 'code' }),
];

function world({ failFirstChat = false, tools } = {}) {
  const w = { prefs: { notifications: { replyFinished: true, approvalNeeded: true }, sendKey: 'enter', locale: 'system', ...(tools ? { tools } : {}) }, puts: [], chats: 0 };
  w.handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [FREE] };
    if (rel === '/api/account/preferences' && method === 'GET') return w.prefs;
    if (rel === '/api/account/preferences' && method === 'PUT') {
      w.puts.push(body);
      if (body.tools) w.prefs = { ...w.prefs, tools: { ...(w.prefs.tools || { personal: [], off: [] }), ...body.tools } };
      return w.prefs;
    }
    const hist = /^\/api\/chats\/(\w+)\/history$/.exec(rel);
    if (hist && method === 'GET') return { history: [{ role: 'user', content: 'Earlier' }, { role: 'assistant', content: 'Earlier answer' }], revision: 'r1' };
    if (hist && method === 'POST') return { ok: true, revision: `r${Date.now()}` };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: BOXES };
    if (rel === '/api/chat') {
      w.chats += 1;
      if (failFirstChat && w.chats === 1) return json({ error: 'The model is not answering.' }, 500);
      return sse({ type: 'delta', text: `Done ${w.chats}.` }, { type: 'done', model: 'm' });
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
  (await d.ssr('/src/shared/user-preferences.ts')).clearPreferences(); // each test asks its own account for the saved tools preferences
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
  if (!d.q('[data-tools-sheet]')) await d.click(await d.waitFor(() => d.q('button[data-control="tools"]'), { what: 'the Tools button' }));
  return d.waitFor(() => d.q('[data-tools-sheet]'), { what: 'the Tools sheet' });
}
const choose = async (d, group, id) => d.click(d.q(`[role="radiogroup"][aria-label="${group}"] [data-choice="${id}"]`));

test('there is a Tools button and no Web chip; a turn sends webMode auto, no webChip and no tool override', async () => {
  for (const hash of ['#/chat', '#/chat/f1', '#/chat/c1']) {
    await withDom(server, { hash, handler: world().handler }, async (d) => {
      await mountChat(d);
      assert.ok(d.q('button[data-control="tools"]'), `${hash}: the Tools button`);
      assert.equal(d.q('button[data-control="web"]'), null, `${hash}: no Web chip`);
      assert.equal(d.q('button[aria-label^="Web search o"]'), null, `${hash}: no Web search on/off chip`);
      const body = await send(d, 'Hello there');
      assert.equal(body.webMode, 'auto', hash);
      assert.equal('webChip' in body, false, `${hash}: the old field is gone`);
      assert.equal(body.turnToolboxes, undefined, hash);
      assert.equal(body.toolboxes, undefined, hash);
    });
  }
});

test('the sheet lists the standard tools with switches (not core, code or unavailable ones) and the personal tools apart, off by default', async () => {
  await withDom(server, { hash: '#/chat/f1', handler: world().handler }, async (d) => {
    await mountChat(d);
    const sheet = await openSheet(d);
    await d.waitFor(() => d.qa('[data-tools-sheet] section[aria-label="Standard tools"] button[role="switch"]').length === 1, { what: 'the standard switches' });
    const standard = d.qa('[data-tools-sheet] section[aria-label="Standard tools"] button[role="switch"]');
    assert.deepEqual(standard.map((s) => s.getAttribute('aria-label')), ['Project documents'], 'Web search is not a switch here: it is the one choice above');
    assert.equal([...sheet.querySelectorAll('*')].filter((e) => e.children.length === 0 && e.textContent.trim() === 'Web search').length, 1, 'Web search appears once in the sheet');
    assert.ok(standard.every((s) => s.getAttribute('aria-checked') === 'true'), 'standard tools are on');
    const personal = sheet.querySelector('section[aria-label="Personal tools"]');
    assert.ok(personal, 'a Personal tools section');
    assert.deepEqual([...personal.querySelectorAll('button[role="switch"]')].map((g) => g.getAttribute('aria-label')), ['Diary'], 'only the available personal tool, not the unavailable mail');
    assert.equal(personal.querySelector('button[role="switch"]').getAttribute('aria-checked'), 'false', 'personal tools start off');
    assert.doesNotMatch(sheet.textContent, /Core|Code/, 'core and code are not listed');
  });
});

test('web search can be pinned for this chat only; Regenerate and Retry carry the pin', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: world().handler }, async (d) => {
    await mountChat(d);
    await openSheet(d);
    await choose(d, 'Web search', 'off');
    assert.equal((await send(d, 'No web for this one')).webMode, 'off');
    const before = chatPosts(d).length;
    await d.click(await d.waitFor(() => d.qa('button[aria-label="Regenerate"]').at(-1), { what: 'Regenerate button' }));
    await d.waitFor(() => chatPosts(d).length === before + 1, { what: 'regenerate POST' });
    assert.ok(chatPosts(d).at(-1).body.resend, 'a regenerate turn');
    assert.equal(chatPosts(d).at(-1).body.webMode, 'off');
    // Another chat is untouched.
    await d.act(async () => { d.w.location.hash = '#/chat/c2'; d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange')); });
    await d.settle(250);
    assert.equal((await send(d, 'Lunch ideas')).webMode, 'auto');
  });
  await withDom(server, { hash: '#/chat/c1', handler: world({ failFirstChat: true }).handler }, async (d) => {
    await mountChat(d);
    await openSheet(d);
    await choose(d, 'Web search', 'on');
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'This one fails first');
    await d.click(d.q('button[aria-label="Send"]'));
    const retry = await d.waitFor(() => d.qa('button').find((b) => b.textContent.trim() === 'Retry'), { what: 'Retry button after the failed reply' });
    assert.equal(chatPosts(d).at(-1).body.webMode, 'on');
    const before = chatPosts(d).length;
    await d.click(retry);
    await d.waitFor(() => chatPosts(d).length === before + 1, { what: 'retry POST' });
    assert.equal(chatPosts(d).at(-1).body.webMode, 'on');
  });
});

test('an older saved web opt-out (tools.off has web-search) shows as Off for a chat with no choice; On pins this chat; Auto clears the opt-out', async () => {
  const w = world({ tools: { personal: [], off: ['web-search'] } });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await mountChat(d);
    const sheet = await openSheet(d);
    const checked = () => d.q('[role="radiogroup"][aria-label="Web search"] [aria-checked="true"]').getAttribute('data-choice');
    await d.waitFor(() => checked() === 'off', { what: 'Off shown for the saved opt-out' });
    assert.match(sheet.textContent, /turned web search off for every chat/, 'the note explains why it is Off');
    assert.equal(d.qa('[data-tools-sheet] section[aria-label="Standard tools"] [data-tool="web-search"]').length, 0, 'no second Web search switch');
    assert.equal((await send(d, 'Anything on the web?')).webMode, 'auto', 'the server honours the saved opt-out when nothing is pinned');
    await choose(d, 'Web search', 'on');
    assert.equal(checked(), 'on');
    assert.equal((await send(d, 'Look it up')).webMode, 'on', 'On pins this chat');
    assert.equal(w.puts.filter((p) => p.tools).length, 0, 'On leaves the saved opt-out alone');
    await choose(d, 'Web search', 'auto');
    await d.waitFor(() => w.puts.some((p) => p.tools && !p.tools.off.includes('web-search')), { what: 'Auto clears the saved opt-out' });
    assert.deepEqual(w.puts.at(-1).tools, { off: [] });
    await d.waitFor(() => checked() === 'auto', { what: 'Auto shown' });
  });
});

test('switching a standard tool off saves it with the account (tools.off) and the switch shows it; switching it back on removes it', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/f1', handler: w.handler }, async (d) => {
    await mountChat(d);
    await openSheet(d);
    const sw = () => d.q('[data-tools-sheet] button[role="switch"][data-tool="project-docs"]');
    await d.waitFor(sw, { what: 'the Project documents switch' });
    await d.click(sw());
    await d.waitFor(() => w.puts.length === 1, { what: 'the save' });
    assert.deepEqual(w.puts[0], { tools: { off: ['project-docs'] } });
    await d.waitFor(() => sw().getAttribute('aria-checked') === 'false', { what: 'the switch shows off' });
    await d.click(sw());
    await d.waitFor(() => w.puts.length === 2, { what: 'the second save' });
    assert.deepEqual(w.puts[1], { tools: { off: [] } });
  });
});

test('personal tools are off by default outside the Diary; switching one on keeps it for every chat (tools.personal) and switching it off clears it', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/f1', handler: w.handler }, async (d) => {
    await mountChat(d);
    await openSheet(d);
    const sw = () => d.q('[data-tools-sheet] section[aria-label="Personal tools"] button[role="switch"][data-tool="diary"]');
    await d.waitFor(sw, { what: 'the Diary switch' });
    assert.equal(sw().getAttribute('aria-checked'), 'false', 'off by default');
    assert.equal(w.puts.length, 0, 'opening the sheet saves nothing');
    await d.click(sw());
    await d.waitFor(() => w.puts.length === 1, { what: 'the save' });
    assert.deepEqual(w.puts[0], { tools: { personal: ['diary'] } });
    await d.waitFor(() => sw().getAttribute('aria-checked') === 'true', { what: 'the switch shows on' });
    await d.click(sw());
    await d.waitFor(() => w.puts.length === 2, { what: 'the clear' });
    assert.deepEqual(w.puts[1], { tools: { personal: [] } });
  });
});

test('(a) a default turn sends no tool list, whichever chat it is sent from', async () => {
  for (const hash of ['#/chat', '#/chat/f1', '#/chat/c1']) {
    await withDom(server, { hash, handler: world().handler }, async (d) => {
      await mountChat(d);
      const body = await send(d, 'What is the weather in Oslo?');
      for (const field of ['turnToolboxes', 'toolboxes', 'tools', 'webChip']) assert.equal(field in body, false, `${hash}: no ${field}`);
    });
  }
});

test('(b) the sheet only writes preferences (tools.off, tools.personal) and a per-chat webMode, never a per-turn tool list in /api/chat', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await mountChat(d);
    await openSheet(d);
    await choose(d, 'Web search', 'on');
    await d.waitFor(() => d.q('[data-tool="project-docs"]'), { what: 'the standard switches' });
    await d.click(d.q('[data-tool="project-docs"]'));
    await d.click(d.q('section[aria-label="Personal tools"] [data-tool="diary"]'));
    await d.waitFor(() => w.puts.length === 2, { what: 'both saves' });
    for (const put of w.puts) assert.deepEqual(Object.keys(put), ['tools'], 'a save holds only the tools preference');
    const body = await send(d, 'Use whatever you need');
    assert.equal(body.webMode, 'on');
    for (const field of ['turnToolboxes', 'toolboxes', 'tools', 'webChip']) assert.equal(field in body, false, `no ${field}`);
    const requests = d.requests.filter((r) => r.url === '/api/chat').map((r) => JSON.stringify(r.body));
    assert.ok(requests.every((r) => !/diary|project-docs|web-search/.test(r)), 'no tool id travels in a chat request');
  });
});

test('(c) the build holds no per-turn tool list and no personal tool is ever added on the client', () => {
  const ROOT = path.join(__dirname, '..', '..');
  const streams = fs.readFileSync(path.join(ROOT, 'src', 'v2', 'data', 'chat-streams.ts'), 'utf8');
  assert.doesNotMatch(streams, /turnToolboxes|turnBoxesFor|fetchPermittedTools/);
  const sheet = fs.readFileSync(path.join(ROOT, 'src', 'v2', 'components', 'ToolsSheet.tsx'), 'utf8');
  assert.match(sheet, /checked=\{tools\.prefs\.personal\.includes\(b\.id\)\}/, 'a personal tool shows on only when saved on');
});

test('the old Web chip module is gone from the build and nothing sends webChip', () => {
  const ROOT = path.join(__dirname, '..', '..');
  assert.equal(fs.existsSync(path.join(ROOT, 'src', 'v2', 'data', 'web-chip.ts')), false);
  const hits = [];
  const walk = (dir) => { for (const e of fs.readdirSync(dir, { withFileTypes: true })) { const p = path.join(dir, e.name); if (e.isDirectory()) walk(p); else if (/\.(ts|tsx)$/.test(e.name) && /\bwebChip\b|WebChip|web-chip/.test(fs.readFileSync(p, 'utf8'))) hits.push(path.relative(ROOT, p)); } };
  walk(path.join(ROOT, 'src'));
  assert.deepEqual(hits, []);
});
