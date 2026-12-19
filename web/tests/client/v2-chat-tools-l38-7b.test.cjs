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

function world({ failFirstChat = false, tools, extra = [], hold = false, failPut = false } = {}) {
  const w = { prefs: { notifications: { replyFinished: true, approvalNeeded: true }, sendKey: 'enter', locale: 'system', ...(tools ? { tools } : {}) }, puts: [], chats: 0, hold, failPut, gates: [] };
  w.handler = async (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [FREE] };
    if (rel === '/api/account/preferences' && method === 'GET') return w.prefs;
    if (rel === '/api/account/preferences' && method === 'PUT') {
      w.puts.push(body);
      if (w.hold) await new Promise((resolve) => { w.gates.push(resolve); });
      if (w.failPut) return json({ error: 'Could not save.' }, 500);
      if (body.tools) w.prefs = { ...w.prefs, tools: { ...(w.prefs.tools || { personal: [], off: [] }), ...body.tools } };
      return w.prefs;
    }
    const hist = /^\/api\/chats\/(\w+)\/history$/.exec(rel);
    if (hist && method === 'GET') return { history: [{ role: 'user', content: 'Earlier' }, { role: 'assistant', content: 'Earlier answer' }], revision: 'r1' };
    if (hist && method === 'POST') return { ok: true, revision: `r${Date.now()}` };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [...BOXES, ...extra] };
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

async function mountChat(d, { keep = false } = {}) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  if (!keep) (await d.ssr('/src/v2/data/chat-tools.ts')).resetChatTools();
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

test('the sheet lists the standard tools with switches inside a project (not core, code or unavailable ones) and the personal tools apart, off by default', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: world().handler }, async (d) => {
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

test('an older saved web opt-out (tools.off has web-search) shows as Off for a chat with no choice; On pins this chat; only its own button clears it', async () => {
  const w = world({ tools: { personal: [], off: ['web-search'] } });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await mountChat(d);
    await openSheet(d);
    const checked = () => d.q('[role="radiogroup"][aria-label="Web search"] [aria-checked="true"]').getAttribute('data-choice');
    await d.waitFor(() => checked() === 'off', { what: 'Off shown for the saved opt-out' });
    assert.equal(d.qa('[data-tools-sheet] section[aria-label="Standard tools"] [data-tool="web-search"]').length, 0, 'no second Web search switch');
    assert.equal(d.q('button[data-control="tools"]').className.includes(' on'), false, 'a lone saved web opt-out does not light the Tools button');
    assert.equal((await send(d, 'Anything on the web?')).webMode, 'auto', 'the server honours the saved opt-out when nothing is pinned');
    await choose(d, 'Web search', 'on');
    assert.equal(checked(), 'on');
    assert.equal((await send(d, 'Look it up')).webMode, 'on', 'On pins this chat');
    await choose(d, 'Web search', 'auto');
    await d.waitFor(() => checked() === 'off', { what: 'Auto goes back to the saved opt-out' });
    assert.equal(w.puts.length, 0, 'choosing On or Auto never writes the saved opt-out');
    await d.click(d.q('[data-tools-sheet] button[data-web-back-on]'));
    await d.waitFor(() => w.puts.length === 1, { what: 'the opt-out cleared' });
    assert.deepEqual(w.puts[0], { tools: { off: [] } });
    await d.waitFor(() => checked() === 'auto', { what: 'Auto shown once the opt-out is gone' });
    assert.equal(d.q('[data-tools-sheet] button[data-web-back-on]'), null, 'the button goes with the opt-out');
  });
});

test('M1: two quick taps keep both switches; each moves at once and the saves go one after another from the latest state', async () => {
  const w = world({ extra: [box('offline-wikipedia', 'Offline Wikipedia')], hold: true });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await mountChat(d);
    await openSheet(d);
    const sw = (id) => d.q(`[data-tools-sheet] section[aria-label="Standard tools"] button[role="switch"][data-tool="${id}"]`);
    await d.waitFor(() => sw('project-docs') && sw('offline-wikipedia'), { what: 'both standard switches' });
    await d.click(sw('project-docs'));
    await d.click(sw('offline-wikipedia'));
    assert.equal(sw('project-docs').getAttribute('aria-checked'), 'false', 'the first switch moved before any save answered');
    assert.equal(sw('offline-wikipedia').getAttribute('aria-checked'), 'false', 'the second switch moved too');
    await d.waitFor(() => w.gates.length === 1, { what: 'the first save held' });
    assert.deepEqual(w.puts, [{ tools: { off: ['project-docs'] } }], 'only the first save has left; the second waits for it');
    w.gates.shift()();
    await d.waitFor(() => w.puts.length === 2, { what: 'the second save' });
    assert.deepEqual([...w.puts[1].tools.off].sort(), ['offline-wikipedia', 'project-docs'], 'the second save is built from the latest state and keeps the first');
    assert.equal(sw('project-docs').getAttribute('aria-checked'), 'false', 'the first answer does not turn the first switch back on while the second save is pending');
    await d.waitFor(() => w.gates.length === 1, { what: 'the second save held' });
    w.hold = false; w.gates.shift()();
    await d.settle(250);
    assert.deepEqual([...w.prefs.tools.off].sort(), ['offline-wikipedia', 'project-docs'], 'the account holds both');
    assert.equal(sw('project-docs').getAttribute('aria-checked'), 'false');
    assert.equal(sw('offline-wikipedia').getAttribute('aria-checked'), 'false');
  });
});

test('M1: a save that fails puts the switch back and says so', async () => {
  const w = world({ failPut: true });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await mountChat(d);
    const sheet = await openSheet(d);
    const sw = () => d.q('[data-tools-sheet] button[role="switch"][data-tool="project-docs"]');
    await d.waitFor(sw, { what: 'the switch' });
    await d.click(sw());
    await d.waitFor(() => sheet.querySelector('[role="alert"]')?.textContent.includes('Could not save that choice'), { what: 'the message' });
    assert.equal(sw().getAttribute('aria-checked'), 'true', 'the switch is back on');
  });
});

test('F2: the per-chat web choice survives a reload, and Off stays Off', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await mountChat(d);
    await openSheet(d);
    await choose(d, 'Web search', 'off');
    const tools = await d.ssr('/src/v2/data/chat-tools.ts');
    tools.reloadChatTools(); // memory is lost on a reload; only what was stored is read back
    assert.equal(tools.webModeFor('c1'), 'off', 'the choice is read back from storage');
    assert.equal(tools.webModeFor('c2'), 'auto', 'another chat is untouched');
    await d.waitFor(() => d.q('[role="radiogroup"][aria-label="Web search"] [aria-checked="true"]')?.getAttribute('data-choice') === 'off', { what: 'Off shown after the reload' });
    assert.equal((await send(d, 'After the reload')).webMode, 'off', 'the turn still pins web search off');
    await choose(d, 'Web search', 'auto');
    tools.reloadChatTools();
    assert.equal(tools.webModeFor('c1'), 'auto', 'going back to Auto is stored too');
  });
});

test('F3: on a phone the sheet is a drawer; opening it moves focus inside it', async () => {
  await withDom(server, { hash: '#/chat/f1', handler: world().handler }, async (d) => {
    d.w.matchMedia = (query) => ({ matches: /max-width:\s*767px/.test(query), media: query, addEventListener() {}, removeEventListener() {} });
    await mountChat(d);
    const trigger = d.q('button[data-control="tools"]');
    trigger.focus();
    await d.click(trigger);
    const sheet = await openSheet(d);
    const dialog = sheet.closest('[role="dialog"]');
    assert.ok(dialog, 'the phone sheet is a dialog');
    await d.waitFor(() => dialog.contains(d.w.document.activeElement), { what: 'focus inside the drawer' });
    assert.equal(dialog.getAttribute('aria-modal'), 'true', 'the drawer is marked modal');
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
    assert.equal(body.webChip, true, '#3992 compat: On also sends webChip: true');
    for (const field of ['turnToolboxes', 'toolboxes', 'tools']) assert.equal(field in body, false, `no ${field}`);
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

test('the old Web chip UI module is gone from the build and webChip only exists as the #3992 wire compat bridge', () => {
  const ROOT = path.join(__dirname, '..', '..');
  assert.equal(fs.existsSync(path.join(ROOT, 'src', 'v2', 'data', 'web-chip.ts')), false);
  const uiHits = [];
  const fieldHits = [];
  const walk = (dir) => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const fp = path.join(dir, e.name);
      if (e.isDirectory()) walk(fp);
      else if (/\.(ts|tsx)$/.test(e.name)) {
        const text = fs.readFileSync(fp, 'utf8');
        if (/WebChip|web-chip/.test(text)) uiHits.push(path.relative(ROOT, fp));
        if (/\bwebChip\b/.test(text)) fieldHits.push(path.relative(ROOT, fp));
      }
    }
  };
  walk(path.join(ROOT, 'src'));
  assert.deepEqual(uiHits, []);
  assert.deepEqual(fieldHits.sort(), ['src/shared/api.ts', 'src/v2/data/chat-tools.ts']);
});

test('#4121: free chat Tools popover hides Project documents and empty Standard tools, keeps non-project standard tools, and does not light Tools on project-docs opt-out', async () => {
  // 1. Free chat (#/chat and #/chat/f1) with only project-docs in standard boxes: Project documents & empty Standard section are hidden
  for (const hash of ['#/chat', '#/chat/f1']) {
    const w = world({ tools: { personal: [], off: ['project-docs'] } });
    await withDom(server, { hash, handler: w.handler }, async (d) => {
      await mountChat(d);
      assert.equal(d.q('button[data-control="tools"]').className.includes(' on'), false, `${hash}: project-docs opt-out does not light Tools button in free chat`);
      const sheet = await openSheet(d);
      await d.waitFor(() => sheet.querySelector('section[aria-label="Personal tools"] button[data-tool="diary"]'), { what: 'personal tools loaded' });
      assert.equal(sheet.querySelector('[data-tool="project-docs"]'), null, `${hash}: Project documents is not shown outside a project`);
      assert.equal(sheet.querySelector('section[aria-label="Standard tools"]'), null, `${hash}: empty Standard tools section is hidden`);
    });
  }

  // 2. Free chat with another standard tool (Offline Wikipedia): Standard tools shows Offline Wikipedia only, never Project documents
  await withDom(server, { hash: '#/chat', handler: world({ extra: [box('offline-wikipedia', 'Offline Wikipedia')] }).handler }, async (d) => {
    await mountChat(d);
    const sheet = await openSheet(d);
    await d.waitFor(() => sheet.querySelector('[data-tool="offline-wikipedia"]'), { what: 'Offline Wikipedia switch' });
    assert.equal(sheet.querySelector('[data-tool="project-docs"]'), null, 'Project documents still hidden in free chat');
    const labels = [...sheet.querySelectorAll('section[aria-label="Standard tools"] button[role="switch"]')].map((el) => el.getAttribute('aria-label'));
    assert.deepEqual(labels, ['Offline Wikipedia']);
  });

  // 3. Pure helper check: sheetBoxes(BOXES, false) excludes project-docs while sheetBoxes(BOXES, true) includes it
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    const mod = await d.ssr('/src/v2/data/chat-tools.ts');
    assert.deepEqual(mod.sheetBoxes(BOXES, false).standard.map((b) => b.id), []);
    assert.deepEqual(mod.sheetBoxes(BOXES, true).standard.map((b) => b.id), ['project-docs']);
  });
});
