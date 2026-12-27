'use strict';
// Seven faults found live in Chat on 24 Dec 2026: a sent file's name gone after a reload, a file on an unsent new chat out of reach, Rename without the cursor,
// queue notes that outlive what they say, copies without files, stops and cards, and an explanation of numbers where none are. Synthetic data; jsdom through Vite SSR
// (the cursor in a real browser: qa/v2-chat-faults.cjs).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const load = (p) => server.ssrLoadModule(p);
const chatRow = (id, title) => ({ id, title, updatedAt: Date.now(), createdAt: 1, preview: '' });

// ── A sent file stays named ─────────────────────────────────────────────────────────────────
test('the names of the files a message was sent with are saved with it and come back; anything else in their place is none', async () => {
  const { entriesFor, messageFromEntry } = await load('/src/shared/transcript-variants.ts');
  const saved = entriesFor([{ id: 'u', role: 'user', content: 'What is in it?', files: ['soup.txt', 'plan.png'] }, { id: 'a', role: 'assistant', content: 'Leeks.' }, { id: 'v', role: 'user', content: 'Thanks' }]);
  assert.deepEqual(saved[0].files, ['soup.txt', 'plan.png']);
  assert.ok(!('files' in saved[1]) && !('files' in saved[2]), 'only where there are some');
  const back = (entry) => messageFromEntry(JSON.parse(JSON.stringify(entry)), 'x').files;
  assert.deepEqual(back(saved[0]), ['soup.txt', 'plan.png']);
  assert.deepEqual(back({ role: 'user', content: 'x', files: ['ok.txt', 7, '', null, 'n'.repeat(256)] }), ['ok.txt']);
  for (const files of ['soup.txt', { 0: 'a' }, [], null]) assert.equal(back({ role: 'user', content: 'x', files }), undefined);
  assert.equal(back({ role: 'assistant', content: 'x', files: ['a.txt'] }), undefined);
  assert.equal(back({ role: 'user', content: 'x', files: Array.from({ length: 300 }, (_, i) => `f${i}`) }).length, 100);
});

test('an edited message: the earlier version keeps the names of its files, in what is saved and when it is shown again after a reload', async () => {
  const { branchesBeforeEdit, entriesFor, messageFromEntry, selectBranch } = await load('/src/shared/transcript-variants.ts');
  const files = ['soup.txt', 'plan.png'];
  const first = { id: 'u', role: 'user', content: 'What is in it?', files };
  const tail = [{ id: 'a', role: 'assistant', content: 'Leeks.' }];
  const edited = { ...first, content: 'What is in both?', ...branchesBeforeEdit(first, tail) };
  let n = 0;
  const reload = (messages) => JSON.parse(JSON.stringify(entriesFor(messages))).map((h) => messageFromEntry(h, `m${n++}`));
  const saved = entriesFor([edited, { id: 'b', role: 'assistant', content: 'Potatoes.' }]);
  assert.deepEqual(saved[0].branches.map((b) => b.files), [files, files], 'every version names them');
  const back = reload(selectBranch(reload([edited, { id: 'b', role: 'assistant', content: 'Potatoes.' }]), 0, 0, () => `m${n++}`));
  assert.deepEqual([back[0].content, back[0].files, back[1].content], ['What is in it?', files, 'Leeks.']);
  // A version saved before had no names; the edit took the same files along.
  const old = { ...edited, branches: edited.branches.map(({ files: _, ...b }) => b) };
  assert.deepEqual(selectBranch([old, tail[0]], 0, 0, () => 'x')[0].files, files);
  const none = { id: 'v', role: 'user', content: 'Hello' };
  assert.ok(!('files' in branchesBeforeEdit(none, []).branches[0]), 'only where there are some');
});

// ── Copy chat ───────────────────────────────────────────────────────────────────────────────
test('Copy chat names the files of a message and says that an answer was stopped', async () => {
  await load('/src/v2/i18n/chat/index.ts');
  const { transcriptCopy } = await load('/src/v2/lib/transcript-copy.ts');
  const { t } = await load('/src/v2/i18n/index.ts');
  const text = transcriptCopy(t, [
    { id: '1', role: 'user', content: 'What is in it?', files: ['soup.txt', 'plan.png'] }, { id: '2', role: 'assistant', content: 'Leeks and', stopped: true },
    { id: '3', role: 'user', content: 'Go on' }, { id: '4', role: 'assistant', content: '', stopped: true }, { id: '5', role: 'assistant', content: 'Potatoes.' },
  ]);
  assert.equal(text, '**You**\n\nAttached files: soup.txt, plan.png\n\nWhat is in it?\n\n**Noevia**\n\nLeeks and\n\n*Stopped.*\n\n**You**\n\nGo on\n\n**Noevia**\n\n*Stopped before answering.*\n\n**Noevia**\n\nPotatoes.');
});

test('Copy chat calls a reply from a sign-in by its own name, as the page does', async () => {
  await load('/src/v2/i18n/chat/index.ts');
  const { transcriptCopy } = await load('/src/v2/lib/transcript-copy.ts');
  const { t } = await load('/src/v2/i18n/index.ts');
  const by = { kind: 'account', label: 'Synthetic account', provider: 'synthetic' };
  assert.equal(transcriptCopy(t, [{ id: '1', role: 'assistant', content: 'Leeks.', answeredBy: by, senderLabel: 'smart' }]), '**Synthetic account**\n\nLeeks.');
});

test('a card in an answer is copied as its text, in its place: after the words, before "Stopped", and alone where there are no words', async () => {
  await load('/src/v2/i18n/chat/index.ts');
  const { answerCopy, transcriptCopy } = await load('/src/v2/lib/transcript-copy.ts');
  const { t } = await load('/src/v2/i18n/index.ts');
  const ui = { v: 1, uiId: 'ui_1', spec: { v: 1, nodes: [] }, fallback: 'Shopping\n- Leeks\n- Potatoes' };
  const words = { id: '1', role: 'assistant', content: 'Here is the list.', ui };
  assert.equal(answerCopy(words), 'Here is the list.\n\nShopping\n- Leeks\n- Potatoes');
  assert.equal(answerCopy({ ...words, content: '' }), ui.fallback);
  assert.equal(answerCopy({ ...words, ui: undefined }), 'Here is the list.');
  assert.equal(answerCopy({ ...words, error: true }), 'Here is the list.', 'the page shows no card there');
  assert.equal(answerCopy({ ...words, ui: { ...ui, fallback: '' } }), 'Here is the list.');
  assert.equal(transcriptCopy(t, [{ ...words, stopped: true }, { ...words, content: '', stopped: true }]), '**Noevia**\n\nHere is the list.\n\nShopping\n- Leeks\n- Potatoes\n\n*Stopped.*\n\n**Noevia**\n\nShopping\n- Leeks\n- Potatoes\n\n*Stopped.*');
});

test('the Copy button under an answer takes the card along, and is there for an answer that is only a card', async () => {
  const card = { v: 1, uiId: 'ui_1', fallback: 'Shopping\n- Leeks' };
  const history = [{ role: 'user', content: 'A list' }, { role: 'assistant', content: 'Here it is.', ui: card }, { role: 'user', content: 'Again' }, { role: 'assistant', content: '', ui: { ...card, uiId: 'ui_2' } }];
  const handler = (rel) => (rel === '/api/workspace' ? { projects: [], freeChats: [chatRow('c1', 'Lists')] } : rel === '/api/features' ? { flags: {} } : rel.endsWith('/history') ? { history, revision: 'r' } : rel === '/api/models/installed' ? [{ id: 's', name: 'S' }] : rel.startsWith('/api/tool-approvals') ? { pending: [] } : undefined);
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    const copied = [];
    Object.defineProperty(d.w.navigator, 'clipboard', { value: { writeText: async (x) => { copied.push(x); } }, configurable: true });
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    (await d.ssr('/src/v2/data/chat-streams.ts')).clearChatStreams();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.waitFor(() => /Leeks/.test(d.text()), { what: 'the chat' });
    const buttons = d.qa('button').filter((b) => /^Copy( chat)?$/.test(b.getAttribute('aria-label') ?? b.textContent.trim()));
    for (const b of buttons) await d.click(b);
    await d.settle(50);
    assert.ok(copied.includes('Here it is.\n\nShopping\n- Leeks'), JSON.stringify(copied));
    assert.ok(copied.includes('Shopping\n- Leeks'), 'the answer that is only a card');
    assert.ok(copied.some((x) => x.startsWith('**You**') && x.split('- Leeks').length === 3), 'Copy chat has both');
  });
});

// ── Why this model? ─────────────────────────────────────────────────────────────────────────
test('the numbers are explained only where there is one', async () => {
  const base = { offered: [{ id: 'fast', label: 'x' }, { id: 'smart', label: 'y' }], selectedRole: 'smart', effectiveRole: 'smart', backend: 'b', model: null, calibrated: false, latencyMs: 4, status: 'fallback', fallbackReason: 'deadline' };
  const { RouteWhy } = await load('/src/v2/components/RouteWhy.tsx');
  for (const [scores, said] of [[{}, false], [{ smart: 0.7 }, true]]) {
    await withDom(server, {}, async (d) => {
      await d.mount(d.React.createElement(RouteWhy, { decision: { ...base, scores } }));
      await d.click(d.q('button')); await d.settle(50);
      assert.match(d.text(), /Fast/);
      assert.equal(/higher number/i.test(d.text()), said, JSON.stringify(scores));
      assert.doesNotMatch(d.text(), /null/);
    });
  }
});

// ── Notes over the message box ──────────────────────────────────────────────────────────────
test('a queue note goes when the item is taken off and when the reply has ended; "paused" stays for as long as something is held', async () => {
  const { resetSteerQueueState, useSteerQueue } = await load('/src/v2/data/use-steer-queue.ts');
  await withDom(server, {}, async (d) => {
    resetSteerQueueState();
    let q;
    const H = ({ streaming, chatId = 'c1', drain = false, turnKey = 't' }) => { q = useSteerQueue({ chatId, enabled: true, streaming, canAutoDrain: drain, turnKey, onSendPrompt: () => true, onStopForSteer: async () => 'stopped' }); return null; };
    const show = async (props) => { await d.mount(d.React.createElement(H, props)); await d.settle(30); };
    const act = (fn) => d.act(async () => { await fn(); });
    await show({ streaming: true });
    await act(() => q.enqueue('One'));
    assert.equal(q.status, 'Added to queue.');
    await act(() => q.removeItem(q.items[0].id));
    assert.equal(q.status, null, 'taken off again');

    await act(() => q.steer('Now'));
    assert.match(q.status, /Answering your new message/);
    await show({ streaming: false });
    assert.equal(q.status, null, 'that answer is there');

    await show({ streaming: true, chatId: 'c2' });
    await act(() => q.enqueue('Next'));
    await show({ streaming: false, chatId: 'c2', drain: true });
    assert.equal(q.status, 'Sent next queued message.');
    await show({ streaming: true, chatId: 'c2', turnKey: 't2' });
    assert.equal(q.status, 'Sent next queued message.', 'it is being answered');
    await show({ streaming: false, chatId: 'c2', turnKey: 't3' });
    assert.equal(q.status, null);

    await show({ streaming: true, chatId: 'c3' });
    await act(() => q.enqueue('A')); await act(() => q.enqueue('B')); await act(() => q.pauseDrain());
    await show({ streaming: false, chatId: 'c3' });
    assert.match(q.status, /Queue paused/, 'the reply has ended, the queue is held');
    await act(() => q.removeItem(q.items[0].id));
    assert.match(q.status, /Queue paused/, 'one is still held');
    await act(() => q.removeItem(q.items[0].id));
    assert.equal(q.status, null);
  });
});

// ── Rename ──────────────────────────────────────────────────────────────────────────────────
test('Rename puts the cursor into the name with all of it marked; what is typed is the new name', async () => {
  const handler = (rel) => (rel === '/api/workspace' ? { projects: [], freeChats: [chatRow('c1', 'Soup for tonight')] } : rel === '/api/freechats' ? { ok: true } : rel === '/api/features' ? { flags: {} } : undefined);
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    if (!globalThis.DOMRect) globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { Object.assign(this, { x, y, width: w, height: h, top: y, left: x, right: x + w, bottom: y + h }); } };
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const [{ Rail }, { ActiveTasksProvider }, { UnfinishedProvider }, { TooltipProvider }, { DEFAULT_LAYOUT }, { WorkspaceProvider }] = await Promise.all(['shell/Rail.tsx', 'data/active-tasks.tsx', 'lib/unfinished.tsx', 'components/ui/tooltip.tsx', 'shell/layout-model.ts', 'data/workspace.tsx'].map((p) => d.ssr(`/src/v2/${p}`)));
    const h = d.React.createElement;
    await d.mount(h(UnfinishedProvider, null, h(WorkspaceProvider, null, h(ActiveTasksProvider, null, h(TooltipProvider, null, h(Rail, { surface: 'chat', mode: 'chat', rail: DEFAULT_LAYOUT.rail, onClose() {}, onSettings() {}, agentNav: { recent: 'hide' } }))))));
    const button = await d.waitFor(() => d.q('[data-chat-row="c1"] [data-row-menu]'), { what: 'the row' });
    button.focus();
    await d.act(async () => { button.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    const item = await d.waitFor(() => d.byText('[role="menuitem"]', 'Rename'), { what: 'the menu' });
    await d.click(item); await d.settle(200);
    const box = await d.waitFor(() => d.q('input[aria-label="Chat name"]'), { what: 'the box' });
    assert.equal(d.w.document.activeElement === box, true, `the focus is on ${d.w.document.activeElement?.outerHTML.slice(0, 90)}`);
    assert.deepEqual([box.selectionStart, box.selectionEnd], [0, 'Soup for tonight'.length]);
    await d.setValue(box, 'Leek soup');
    await d.act(async () => { box.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    await d.waitFor(() => /Leek soup/.test(d.q('[data-chat-row="c1"]').textContent), { what: 'the new name' });
    // The same menu again, closed without choosing anything: the name is not opened once more.
    const again = await d.waitFor(() => d.q('[data-chat-row="c1"] [data-row-menu]'), { what: 'the row again' });
    again.focus();
    await d.act(async () => { again.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    const menu = await d.waitFor(() => d.byText('[role="menuitem"]', 'Rename'), { what: 'the menu again' });
    await d.act(async () => { menu.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); }); await d.settle(200);
    assert.equal(d.q('[role="menuitem"]'), null, 'the menu is closed');
    assert.equal(d.q('input[aria-label="Chat name"]'), null);
  });
});

// ── A file on a new chat that was not sent ──────────────────────────────────────────────────
function filesWorld() {
  const w = { stores: {}, deleted: [], sent: [], gone: false };
  // The server lists a file by its place, and that is what the upload answers as its path.
  w.at = (name) => `Chats/Text/${name}`;
  w.handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: {} };
    if (rel === '/api/workspace') return { projects: [], freeChats: [chatRow('old', 'An older chat')] };
    if (w.sentElsewhere && rel === `/api/chats/${w.sentElsewhere}/history` && method === 'GET') return { history: [{ role: 'user', content: 'What is in it?', files: ['soup.txt'] }, { role: 'assistant', content: 'Leeks.' }], revision: 'r' };
    if (rel === '/api/models/installed') return [{ id: 's', name: 'S' }];
    if (rel === '/api/health') return { ok: true, inferenceUp: true };
    let m = /^\/api\/chats\/([^/]+)\/context$/.exec(rel);
    if (m) { if (method === 'POST') w.stores[m[1]] ??= []; return { project: w.stores[m[1]] ? { id: `ctx-${m[1]}`, name: 'Chat files', files: w.gone ? [] : w.stores[m[1]].map((name) => ({ name: w.at(name) })) } : null }; }
    if ((m = /^\/api\/projects\/ctx-([^/]+)\/files$/.exec(rel)) && method === 'DELETE') { if (w.keeps) return json({ error: 'kept', code: w.keeps }, 409); w.deleted.push([m[1], (typeof body === 'string' ? JSON.parse(body) : body).path]); w.stores[m[1]] = []; return { ok: true }; }
    if (rel === '/api/jobs/u') return { done: true, status: 200, body: { name: w.last, path: w.at(w.last), bytes: 5 } };
    if (rel.endsWith('/history')) return method === 'GET' ? { history: [], revision: 'r' } : { ok: true, revision: 'r2' };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    return undefined;
  };
  return w;
}
const chip = (d) => d.q('[aria-label="Files attached to your message"]')?.textContent ?? '';
async function onNewChat(w, fn, userId) {
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    const prevXhr = global.XMLHttpRequest;
    global.XMLHttpRequest = class {
      constructor() { this.upload = {}; } open(_, url) { this.url = url; } setRequestHeader() {} getResponseHeader() { return null; }
      send(raw) { const m = /\/projects\/ctx-([^/]+)\//.exec(this.url); w.last = JSON.parse(raw).name; w.stores[m[1]].push(w.last); this.status = 200; this.responseText = JSON.stringify({ poll: '/api/jobs/u' }); const end = () => this.onload?.(); if (w.hold) w.hold.push(end); else queueMicrotask(end); }
    };
    d.w.XMLHttpRequest = global.XMLHttpRequest;
    const inner = global.fetch;
    global.fetch = (input, init = {}) => {
      if (!/\/api\/chat$/.test(String(input))) return inner(input, init);
      w.sent.push(JSON.parse(init.body));
      return Promise.resolve(new Response('data: {"type":"delta","text":"Leeks."}\n\ndata: {"type":"done"}\n\n', { status: 200, headers: { 'content-type': 'text/event-stream' } }));
    };
    try {
      (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
      const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
      const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
      const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
      const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
      const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: { suggestions: 'show' }, setLayout() {} };
      const h = d.React.createElement;
      let n = 0;
      /** What a reload does: nothing in memory is left, what the browser keeps is. */
      const reload = async (user = 'u1') => {
        (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
        (await d.ssr('/src/v2/data/chat-streams.ts')).clearChatStreams();
        await d.mount(h(SessionContext.Provider, { key: ++n, value: { user: { id: user, username: user, displayName: user, role: 'member' }, signOut: async () => {}, setDiaryEnabled() {} } }, h(ShellContext.Provider, { value: shell }, h(WorkspaceProvider, null, h(ChatSurface)))));
        await d.settle(300);
      };
      const files = () => d.qa('[aria-label="Files attached to your message"] li').length;
      const attach = async (name = 'soup.txt') => {
        const before = files();
        const input = d.q('input[type="file"]');
        Object.defineProperty(input, 'files', { value: [new d.w.File(['hello'], name, { type: 'text/plain' })], configurable: true });
        await d.act(async () => { input.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
        await d.waitFor(() => files() > before && chip(d).includes(name.split('.')[0]), { what: 'the file on the message' });
      };
      const goTo = async (hash) => { await d.act(async () => { d.w.location.hash = hash; }); await d.settle(300); };
      await reload(userId);
      await fn({ ...d, reload, attach, goTo });
    } finally { global.XMLHttpRequest = prevXhr; }
  });
}

test('a file on a new chat that was not sent is there after a reload and after another chat, and is sent with the chat it belongs to', async () => {
  const w = filesWorld();
  await onNewChat(w, async (d) => {
    await d.attach();
    const [id] = Object.keys(w.stores);
    await d.reload();
    assert.match(chip(d), /soup\.txt/, 'after a reload');
    await d.goTo('#/chat/old');
    assert.equal(chip(d), '', 'not on another chat');
    await d.goTo('#/chat');
    assert.match(chip(d), /soup\.txt/, 'back on the new chat');
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'What is in it?');
    await d.click(d.q('button[aria-label="Send"]')); await d.settle(300);
    assert.equal(w.sent.length, 1);
    assert.equal(w.sent[0].chatId, id, 'the chat that has the file');
    assert.equal(d.w.localStorage.getItem('noevia:new-chat-files'), null, 'nothing is held any more');
    await d.goTo('#/chat');
    assert.equal(chip(d), '');
  });
});

test('after a reload he can remove it, at the server too; one that is gone there is not shown', async () => {
  const w = filesWorld();
  await onNewChat(w, async (d) => {
    await d.attach();
    const [id] = Object.keys(w.stores);
    await d.reload();
    await d.click(d.q('button[aria-label="Remove soup.txt"]')); await d.settle(200);
    assert.deepEqual(w.deleted, [[id, w.at('soup.txt')]]);
    await d.reload();
    assert.equal(chip(d), '');
    await d.attach();
    w.gone = true;
    await d.reload();
    assert.equal(chip(d), '', 'the server no longer has it');
  });
});

test('a file that came back after a reload can still be removed at the server once the chat was sent with a suggestion', async () => {
  const w = filesWorld();
  await onNewChat(w, async (d) => {
    await d.attach();
    const [id] = Object.keys(w.stores);
    await d.reload();
    await starter(d); await d.settle(400);
    assert.equal(w.sent.length, 1);
    await d.click(await d.waitFor(() => d.q('button[aria-label="Remove soup.txt"]:not([disabled])'), { what: 'the file on the message box' })); await d.settle(200);
    assert.deepEqual(w.deleted, [[id, w.at('soup.txt')]]);
    assert.equal(chip(d), '');
  });
});

test('the server keeps a file: one of a sent message leaves the message box, one it could not look up stays; each says why', async () => {
  for (const [code, said, left] of [['fileInMessage', /belongs to a message you sent, so it stays/, ['plan.txt']], ['messagesUnreadable', /can't read this chat right now, so the file wasn't deleted/, ['soup.txt', 'plan.txt']]]) {
    const w = filesWorld();
    w.keeps = code;
    await onNewChat(w, async (d) => {
      await d.attach(); await d.attach('plan.txt');
      await d.click(d.q('button[aria-label="Remove soup.txt"]')); await d.settle(200);
      assert.match(d.text(), said);
      const names = d.qa('[aria-label="Files attached to your message"] button').map((b) => b.getAttribute('aria-label').replace('Remove ', ''));
      assert.deepEqual(names, left, code);
      assert.equal(heldIds(d).length, code === 'fileInMessage' ? 0 : 1, 'a chat with a sent message is no new one');
    });
  }
});

// What another tab does: it takes the chat out of what the browser holds. A tab that is awake hears of it, one that is asleep does not.
for (const [who, reload] of [['the tab that attached them', false], ['a tab that took them up after a reload', true]]) {
  for (const asleep of [false, true]) {
    test(`two files, sent in another tab: ${who}${asleep ? ', asleep meanwhile,' : ''} can neither delete them nor make the chat new again`, async () => {
      const w = filesWorld();
      await onNewChat(w, async (d) => {
        await d.attach(); await d.attach();
        const [id] = Object.keys(w.stores);
        if (reload) await d.reload();
        assert.equal(d.qa('[aria-label="Files attached to your message"] li').length, 2);
        await d.goTo('#/chat/old');
        w.sentElsewhere = id;
        const before = d.w.localStorage.getItem(HELD);
        await d.act(async () => {
          d.w.localStorage.removeItem(HELD);
          if (!asleep) d.w.dispatchEvent(new d.w.StorageEvent('storage', { key: HELD, oldValue: before, newValue: null }));
        });
        await d.goTo(`#/chat/${id}`);
        await d.waitFor(() => /Leeks/.test(d.text()), { what: 'the chat as the other tab sent it' });
        const x = d.q('button[aria-label="Remove soup.txt"]');
        if (!asleep) assert.equal(x, null, 'the file is not on the message box any more');
        // Asleep and without a sign of life since: the very first thing he does is ×.
        if (x) { await d.click(x); await d.settle(200); }
        assert.deepEqual(w.deleted, [], 'nothing is deleted');
        assert.equal(chip(d), '');
        assert.deepEqual(heldIds(d), [], 'not a new chat again');
        await newChat(d);
        await type(d, 'Another matter'); await pressEnter(d); await d.settle(300);
        assert.notEqual(w.sent.at(-1).chatId, id);
      });
    });
  }
}

test('a tab that wakes up on a new chat another tab has sent begins another one', async () => {
  const w = filesWorld();
  await onNewChat(w, async (d) => {
    await d.attach();
    const [id] = Object.keys(w.stores);
    await d.act(async () => { d.w.localStorage.removeItem(HELD); });
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('focus')); }); await d.settle(200);
    assert.equal(chip(d), '');
    await type(d, 'Another matter'); await pressEnter(d); await d.settle(300);
    assert.notEqual(w.sent[0].chatId, id);
    assert.deepEqual(w.deleted, []);
  });
});

test('what is held is for the account that attached it, names no more than the file, and goes with a sign-out', async () => {
  const w = filesWorld();
  await onNewChat(w, async (d) => {
    await d.attach();
    assert.deepEqual(Object.keys(JSON.parse(d.w.localStorage.getItem('noevia:new-chat-files')).chats[0].items[0]).sort(), ['image', 'name', 'path']);
    await d.reload('u2');
    assert.equal(chip(d), '', 'another account');
    (await d.ssr('/src/shared/account-device-state.ts')).clearDeviceState();
    assert.equal(d.w.localStorage.getItem('noevia:new-chat-files'), null);
  });
});

// ── A sent chat is no new chat any more, whichever way it was sent ──────────────────────────
const HELD = 'noevia:new-chat-files';
const heldIds = (d) => (JSON.parse(d.w.localStorage.getItem(HELD) ?? 'null')?.chats ?? []).map((c) => c.chatId);
const type = (d, words) => d.setValue(d.q('textarea[aria-label="Message"]'), words);
const pressEnter = (d) => d.act(async () => { d.q('textarea[aria-label="Message"]').dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
const starter = (d) => d.click(d.q('.suggest button'));
const newChat = async (d) => { const { go } = await d.ssr('/src/v2/shell/routes.ts'); await d.act(async () => { go('chat'); }); await d.settle(300); };
for (const [way, send] of [
  ['a suggestion', starter],
  ['Enter', async (d) => { await type(d, 'What is in it?'); await pressEnter(d); }],
  ['the Send button', async (d) => { await type(d, 'What is in it?'); await d.click(d.q('button[aria-label="Send"]')); }],
]) {
  test(`a new chat with a file, sent with ${way}: New chat and a reload begin another one`, async () => {
    const w = filesWorld();
    await onNewChat(w, async (d) => {
      await d.attach();
      const [id] = Object.keys(w.stores);
      assert.deepEqual(heldIds(d), [id]);
      await send(d); await d.settle(300);
      assert.equal(w.sent.length, 1);
      assert.equal(w.sent[0].chatId, id);
      assert.deepEqual(heldIds(d), [], 'sent');
      // A file on the next message of the same chat does not make it a new chat again.
      await d.attach(); await d.settle(100);
      assert.deepEqual(heldIds(d), [], 'a second message with a file');
      await newChat(d);
      await type(d, 'Another matter'); await pressEnter(d); await d.settle(300);
      await d.goTo('#/chat'); await d.reload();
      await type(d, 'A third one'); await pressEnter(d); await d.settle(300);
      assert.equal(w.sent.length, 3);
      assert.equal(new Set(w.sent.map((s) => s.chatId)).size, 3, 'three chats');
    });
  });
}

test('an upload that ends after the chat was sent, or after New chat, does not make it a new chat again', async () => {
  for (const meanwhile of [starter, newChat]) {
    const w = filesWorld();
    w.hold = [];
    await onNewChat(w, async (d) => {
      const input = d.q('input[type="file"]');
      Object.defineProperty(input, 'files', { value: [new d.w.File(['hello'], 'soup.txt', { type: 'text/plain' })], configurable: true });
      await d.act(async () => { input.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
      await d.waitFor(() => w.hold.length === 1, { what: 'the upload' });
      await meanwhile(d); await d.settle(200);
      await d.act(async () => { w.hold[0](); }); await d.settle(1200);
      assert.deepEqual(heldIds(d), []);
    });
  }
});

test('every way to send within a chat lets go of it: message, retry (also after "Shorten it"), continue, regenerate, edit, a card\'s answer, a task and its retry', async () => {
  const said = { role: 'user', content: 'Plan the beds' };
  const card = { v: 1, uiId: 'ui_1', fallback: 'Which bed?' };
  const last = (chat) => chat.messages[chat.messages.length - 1].id;
  const ways = [
    ['message', { role: 'assistant', content: 'Leeks.' }, (c) => c.send('And then?')],
    ['retry', { role: 'assistant', content: 'Lee', stopped: true }, (c) => c.retry(last(c))],
    ['continue', { role: 'assistant', content: 'Lee', stopped: true }, (c) => c.continueReply()],
    ['regenerate', { role: 'assistant', content: 'Leeks.' }, (c) => c.regenerate(last(c))],
    ['edit', { role: 'assistant', content: 'Leeks.' }, (c) => c.editAndRerun(c.messages[0].id, 'Plan two beds')],
    ['answer', { role: 'assistant', content: 'Leeks.', ui: card }, (c) => c.answerUi(last(c), { uiId: 'ui_1', nodeId: 'n', event: 'yes', value: {} }, 'Yes')],
    ['task', { role: 'assistant', content: 'Leeks.' }, (c) => c.sendTask('Fix it', 'synthetic/repo', 'p1'), true],
    ['task again', { role: 'assistant', content: 'Leeks.' }, (c) => c.rerunTask('Fix it', 'synthetic/repo'), true],
  ];
  for (const [way, reply, press, task] of ways) {
    const id = `way-${way.replace(' ', '-')}`;
    const handler = (rel) => (rel === '/api/workspace' ? { projects: [{ id: 'p1', name: 'Garden', files: [], memories: [], chats: [chatRow(id, 'Beds')] }], freeChats: [] } : rel === '/api/features' ? { flags: { generativeUi: true } } : rel.endsWith('/history') ? { history: [said, reply], revision: 'r' } : rel.startsWith('/api/tool-approvals') ? { pending: [] } : undefined);
    await withDom(server, { hash: `#/chat/${id}`, handler }, async (d) => {
      const inner = global.fetch; const asked = [];
      global.fetch = (input, init = {}) => {
        if (!/\/api\/chat$/.test(String(input))) return inner(input, init);
        asked.push(JSON.parse(init.body));
        return Promise.resolve(new Response('data: {"type":"delta","text":"Good."}\n\ndata: {"type":"done"}\n\n', { status: 200, headers: { 'content-type': 'text/event-stream' } }));
      };
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      const { clearChatStreams } = await d.ssr('/src/v2/data/chat-streams.ts'); clearChatStreams();
      const { useChat } = await d.ssr('/src/v2/data/use-chat.ts');
      const { WorkspaceProvider, useWorkspace } = await d.ssr('/src/v2/data/workspace.tsx');
      let chat;
      const Probe = () => { const row = useWorkspace().chats.find((c) => c.id === id) ?? null; chat = useChat(id, row, true, 'p1'); return null; };
      try {
        await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Probe)));
        await d.waitFor(() => chat.messages.length === 2 && chat.genUi, { what: `${way}: the chat` });
        d.w.localStorage.setItem(HELD, JSON.stringify({ user: 'u1', chats: [{ chatId: id, contextId: 'x', items: [{ name: 'soup.txt', path: 'soup.txt', image: false }] }, { chatId: 'other', contextId: 'y', items: [{ name: 'plan.txt', path: 'plan.txt', image: false }] }] }));
        await d.act(async () => { await press(chat); }); await d.settle(100);
        assert.deepEqual(heldIds(d), ['other'], `${way}: this one goes, another unsent one stays`);
        assert.ok(asked.length === 1, `${way}: sent (${asked.length})${task ? ' as a task' : ''}`);
      } finally { clearChatStreams(); }
    });
  }
});
