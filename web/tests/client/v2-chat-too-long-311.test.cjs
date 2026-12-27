'use strict';
// #311: a chat the server will not save more of. noevia-rs#941 refuses a history save with 413 "this chat is too long, start a new chat" when
// the chat's oldest entries cannot be archived or its newest entry alone is over the cap. Saving again sends the same transcript and is
// refused the same way, so the chat says so once, offers Start a new chat, takes no more messages and saves nothing more.
// The turn itself is never refused for length (noevia-rs transcript.rs `append_reply`: "a reply ... is never refused"), so there is no
// turn-path case. jsdom through Vite SSR with a fetch stub (not a real browser: layout is checked by qa/v2-chat-too-long-311.cjs).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const TOO_LONG = 'This chat is too long to save more. Start a new chat to keep going.';
const CHAT = { id: 'c1', title: 'Garden log', updatedAt: 1, createdAt: 1 };
const EARLIER = [{ role: 'user', content: 'Earlier' }, { role: 'assistant', content: 'Earlier answer' }];
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });

/** `answers` are the history-save replies in order; the last one repeats. */
function world(answers) {
  const w = { saves: [] };
  w.handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [CHAT] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: EARLIER, revision: 'r1' };
    if (rel === '/api/chats/c1/history' && method === 'POST') {
      w.saves.push(body);
      const answer = answers[Math.min(w.saves.length - 1, answers.length - 1)];
      return typeof answer === 'function' ? answer(body) : answer;
    }
    if (rel === '/api/chat') return sse({ type: 'delta', text: 'Noted.' }, { type: 'done', model: 'm' });
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return w;
}
const tooLong = () => json({ error: 'this chat is too long, start a new chat' }, 413);
const saved = (n) => () => ({ ok: true, revision: `r${n}` });

async function screen(d) {
  (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.waitFor(() => /Earlier answer/.test(d.text()), { what: 'the saved chat' });
}
const chatPosts = (d) => d.requests.filter((r) => r.url === '/api/chat' && r.method === 'POST');
/** Send a message and wait until its reply has streamed in (the same on any build). */
async function send(d, text) {
  const before = chatPosts(d).length;
  await d.setValue(d.q('textarea[aria-label="Message"]'), text);
  await d.click(d.q('button[aria-label="Send"]'));
  await d.waitFor(() => chatPosts(d).length > before && /Noted\./.test(d.text()) && !d.q('button[aria-label="Stop generating"]'), { what: `the reply to "${text}"` });
  await d.settle(300);
}
const startButton = (d) => d.qa('[role="status"] button').find((b) => b.textContent.trim() === 'Start a new chat');

test('saveChatHistory reads 413 as "too long", once: no retry, no thrown error', async () => {
  await withDom(server, { handler: (rel) => (rel === '/api/chats/c9/history' ? tooLong() : undefined) }, async (d) => {
    const { saveChatHistory } = await d.ssr('/src/shared/api.ts');
    const result = await saveChatHistory('c9', [{ role: 'user', content: 'x' }], 'r1');
    assert.deepEqual(result, { ok: false, tooLong: true });
    assert.equal(d.requests.filter((r) => r.url === '/api/chats/c9/history').length, 1, 'one request, no retry');
  });
});

test('a 413 on save: the chat says it is too long, offers Start a new chat, blocks the composer, and tried exactly one save', async () => {
  const w = world([tooLong]);
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    await send(d, 'One more note');
    assert.match(d.text(), new RegExp(TOO_LONG.replace(/\./g, '\\.')), 'the too-long note shows');
    assert.ok(startButton(d), 'Start a new chat is offered with it');
    assert.doesNotMatch(d.text(), /did not save/, 'not the generic save error');
    assert.equal(w.saves.length, 1, `one save, not retried and not re-sent when the reply finished (${w.saves.length})`);
    const composer = d.q('textarea[aria-label="Message"]').closest('[inert]');
    assert.ok(composer, 'the composer is blocked');
  });
});

test('after a 413, another send in that chat sends nothing and saves nothing', async () => {
  const w = world([tooLong]);
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    await send(d, 'One more note');
    const posts = chatPosts(d).length;
    const saves = w.saves.length;
    // jsdom does not honour `inert`, so this reaches the send path: the data layer refuses it too.
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'And another');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(400);
    assert.equal(chatPosts(d).length, posts, 'no turn was sent');
    assert.equal(w.saves.length, saves, 'no save was posted');
    assert.doesNotMatch(d.text(), /And another/, 'the message was not added to the chat');
  });
});

test('Start a new chat opens a new, empty chat that takes a message', async () => {
  const w = world([tooLong]);
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    await send(d, 'One more note');
    const start = startButton(d);
    assert.ok(start, 'Start a new chat is offered');
    await d.click(start);
    await d.waitFor(() => d.w.location.hash === '#/chat' && !/Earlier answer/.test(d.text()), { what: 'the new chat' });
    assert.doesNotMatch(d.text(), /too long to save more/);
    const composer = d.q('textarea[aria-label="Message"]');
    assert.ok(composer, 'the new chat has a composer');
    assert.equal(d.qa('[inert]').some((n) => n.contains(composer)), false, 'and it is not blocked');
  });
});

test('no regression: a busy (503) save is still retried once, and a conflict (409) still merges', async () => {
  const busy = world([() => new Response('{}', { status: 503, headers: { 'Retry-After': '0' } }), saved(2)]);
  await withDom(server, { hash: '#/chat/c1', handler: busy.handler }, async (d) => {
    await screen(d);
    await send(d, 'Busy note');
    await d.waitFor(() => busy.saves.length >= 3, { what: 'the retried save and the reply save' });
    assert.deepEqual(busy.saves[0], busy.saves[1], 'the 503 retry sends the same save once');
    assert.doesNotMatch(d.text(), /too long to save more|did not save/);
  });
  const other = { role: 'user', content: 'Written on another device' };
  const conflict = world([() => json({ history: [...EARLIER, other], revision: 'r9' }, 409), saved(10)]);
  await withDom(server, { hash: '#/chat/c1', handler: conflict.handler }, async (d) => {
    await screen(d);
    await send(d, 'Conflicting note');
    await d.waitFor(() => conflict.saves.length >= 2, { what: 'the merged save' });
    const merged = conflict.saves[1];
    assert.equal(merged.baseRevision, 'r9', 'the merge saves against the server copy');
    assert.ok(merged.history.some((h) => h.content === 'Written on another device'), 'the other device\'s entry is kept');
    assert.ok(merged.history.some((h) => h.content === 'Conflicting note'), 'this device\'s entry is kept');
    assert.doesNotMatch(d.text(), /too long to save more|did not save/);
  });
});

// #4581: the server's limits in small, 30 MiB for a stored chat and 32 MiB for a save. Past the first the oldest entries, one by one, go to the archive.
const CAP = 6000;
const LIMIT = 6400;
const size = (v) => Buffer.byteLength(JSON.stringify(v));
const entry = (role, text) => ({ role, content: `${text} `.padEnd(60, '.') });
const numbered = (n) => entry(n % 2 ? 'assistant' : 'user', `message ${n}`);
const contents = (list) => list.map((h) => h.content);
/** The longest chat the small server stores without archiving. */
function fullChat() {
  const chat = [];
  while (size([...chat, numbered(chat.length)]) <= CAP) chat.push(numbered(chat.length));
  return chat;
}
/** A server that holds one chat, c1. `write` is a save by another device; `onGet` may answer a read in its place. */
function smallServer(history, { archive = [], onGet = () => undefined } = {}) {
  const store = { history, archive: [...archive], revision: 'r1', saved: 0, refused: 0 };
  store.write = (next) => {
    // Entries that are archived already and sent again are left out.
    const known = next.findIndex((h) => h.content === store.history[0].content);
    const resent = known > 0 && contents(next.slice(0, known)).join() === contents(store.archive.slice(-known)).join();
    store.history = resent ? next.slice(known) : [...next];
    while (size(store.history) > CAP) store.archive.push(store.history.shift());
    store.revision = `r${Number(store.revision.slice(1)) + 1}`;
  };
  store.handler = async (rel, method, body) => {
    if (rel !== '/api/chats/c1/history') return undefined;
    const { history: stored, revision } = store;
    if (method === 'GET') return (await onGet()) ?? { history: stored, revision, ...(store.archive.length ? { archived: store.archive.length } : {}) };
    if (size(body) > LIMIT) { store.refused += 1; return tooLong(); }
    if (body.baseRevision !== revision) return json({ history: stored, revision }, 409);
    store.write(body.history);
    store.saved += 1;
    return { ok: true, revision: store.revision };
  };
  return store;
}
/** A tab that loaded `history` at revision r1 (`stale`: it can't say from the server's copy, as after a failed save); `save` sends a new message through the real save loop, `shown` is every merged copy it put on screen. */
function openTab(streams, history, { stale = false } = {}) {
  if (!stale) streams.remember('c1', history, 'r1');
  const tab = { messages: history.map((h, i) => ({ id: `m${i}`, ...h })), revision: 'r1', error: null, cancelled: false, shown: [], onMerged: () => {} };
  tab.save = (message) => {
    tab.messages = [...tab.messages, { id: message.content, mid: message.content, ...message }];
    return streams.runTranscriptSave({
      chatId: 'c1', messages: tab.messages,
      getRevision: () => tab.revision, setRevision: (r) => { tab.revision = r; },
      onMerged: (merged) => { tab.messages = merged; tab.shown.push(contents(merged)); tab.onMerged(); }, onError: (e) => { tab.error = e; },
      isCancelled: () => tab.cancelled,
    });
  };
  return tab;
}
const withStreams = (store, fn, handler = store.handler) => withDom(server, { handler }, async (d) => {
  const streams = { ...(await d.ssr('/src/v2/data/chat-streams.ts')), remember: (await d.ssr('/src/v2/data/server-copy.ts')).rememberServerCopy };
  streams.resetChatStreams();
  await fn(streams, () => d.requests.filter((r) => r.method === 'GET' && r.url === '/api/chats/c1/history').length, d);
});

test('#4581: two tabs open across an archiving: the second tab saves its new message without a reload, nothing doubled or lost', async () => {
  const old = fullChat();
  const store = smallServer(old);
  await withStreams(store, async (streams) => {
    const [first, second] = [openTab(streams, old), openTab(streams, old)];
    const [fromFirst, fromSecond] = [entry('user', 'from the first tab'), entry('user', 'from the second tab')];
    await first.save(fromFirst);
    assert.ok(store.archive.length > 0, 'the first tab\'s save archives the oldest messages');
    const kept = contents(store.history);
    await second.save(fromSecond);
    assert.equal(streams.isChatTooLong('c1'), false, 'the chat is not called too long');
    assert.deepEqual(contents([...store.archive, ...store.history]), contents([...old, fromFirst, fromSecond]), 'every message once, in order');
    assert.deepEqual(second.shown, [[...kept, fromSecond.content]], 'the second tab shows the merged copy once, never a doubled one');
    assert.equal(store.refused, 0, 'no save was too long');
    assert.equal(second.revision, store.revision, 'the second tab saved');
    assert.equal(second.error, null);
  });
});

test('#4581: another device saves twice during one save and the second time archives: the message is still saved', async () => {
  const old = fullChat().slice(0, -1);
  const store = smallServer(old);
  await withStreams(store, async (streams, reads) => {
    const tab = openTab(streams, old);
    const [one, two, mine] = ['one elsewhere', 'two elsewhere', 'from this tab'].map((text) => entry('user', text));
    store.write([...old, one]);
    assert.equal(store.archive.length, 0, 'nothing is archived yet');
    tab.onMerged = () => {
      tab.onMerged = () => {};
      assert.equal(reads(), 0, 'both copies begin alike: nothing to ask about');
      store.write([...store.history, two]);
    };
    await tab.save(mine);
    assert.equal(streams.isChatTooLong('c1'), false);
    assert.equal(store.refused, 0, 'no save was too long');
    assert.deepEqual(contents([...store.archive, ...store.history]), contents([...old, one, two, mine]), 'every message once, in order');
  });
});

test('#4581: a first question edited elsewhere to the text of a later one is an edit, not an archiving: its new reply stays with its version', async () => {
  const old = [0, 1, 2, 3].map(numbered);
  const dated = (list, from) => list.map((h, i) => (h.role === 'user' ? { ...h, at: from + i } : h));
  const mine = entry('user', 'from this tab');
  for (const [what, own, opts] of [['no archive', old, {}], ['an archive', old, { archive: [numbered(9)] }], ['messages with a time', dated(old, 1000), {}]]) {
    const edited = [{ role: 'user', content: old[2].content, mid: 'edit', branches: [{ content: own[0].content, at: own[0].at, tail: own.slice(1) }, { content: old[2].content, mid: 'edit', tail: [entry('assistant', 'only copy')] }], branch: 1 }, entry('assistant', 'only copy')];
    const store = smallServer(edited, opts);
    await withStreams(store, async (streams, reads) => {
      const tab = openTab(streams, own);
      tab.revision = 'r0';
      await tab.save(mine);
      assert.deepEqual(contents(store.history), contents([...own, mine]), `${what}: what this tab shows, and its new message`);
      const { branches, branch } = store.history[0];
      assert.deepEqual([branch, contents(branches), contents(branches[1].tail)], [0, contents([old[0], old[2]]), contents([entry('assistant', 'only copy')])], what);
      assert.equal(reads(), 0, `${what}: nothing to ask`);
    });
  }
});

test('#4581: an archived chat that shares nothing with the tab is still too long, and what is stored stays', async () => {
  const history = fullChat().map((h) => ({ ...h, content: h.content.replace('message', 'another') }));
  const store = smallServer(history, { archive: [numbered(0)] });
  await withStreams(store, async (streams) => {
    const tab = openTab(streams, fullChat(), { stale: true });
    tab.revision = 'r0';
    await tab.save(entry('user', 'from this tab'));
    assert.equal(streams.isChatTooLong('c1'), true);
    assert.equal(store.saved, 0);
    assert.deepEqual(store.history, history);
  });
});

test('#4581: a save cancelled while it asks for the archive shows and saves nothing more', async () => {
  const old = fullChat();
  let tab;
  const store = smallServer(old, { onGet: () => { tab.cancelled = true; } });
  await withStreams(store, async (streams, reads) => {
    tab = openTab(streams, old);
    store.write([...old, entry('user', 'elsewhere')]);
    await tab.save(entry('user', 'from this tab'));
    assert.equal(reads(), 1);
    assert.equal(store.saved, 0);
    assert.deepEqual(tab.shown, []);
    assert.equal(tab.revision, 'r1');
  });
});

/** A message sent through the real chat stream, whose reply ends while the tab asks about the archive. The other device has saved since the tab
 *  loaded `old`. `kept`: the server keeps the turn and saves its reply itself, but only behind the turn's own message, which is not stored yet. */
async function replyDuringRead(old, elsewhere, { kept = false, regenerate = false } = {}) {
  let streams;
  let asked;
  const asking = new Promise((resolve) => { asked = resolve; });
  const mine = regenerate ? old.at(-2) : entry('user', 'from this tab');
  const store = smallServer(old, {
    onGet: async () => { asked(); while (streams.getChatStreamSnapshot('c1')?.streaming) await new Promise((resolve) => setTimeout(resolve, 5)); },
  });
  store.write(elsewhere);
  const out = { store, mine };
  await withStreams(store, async (loaded, reads, d) => {
    streams = loaded;
    streams.remember('c1', old, 'r1');
    streams.subscribeChatStream('c1', () => { out.shown = contents(streams.getChatStreamSnapshot('c1')?.messages ?? []).join() || out.shown; });
    await streams.startChatStream({
      chatId: 'c1', home: null, getChat: () => null, modelChoice: null, text: mine.content,
      fallbackMessages: old.map((h, i) => ({ id: `m${i}`, ...h })), initialRevision: 'r1', initialSaveQueue: Promise.resolve(),
      upsertChat: async () => {}, patchChat: async () => {},
      ...(regenerate ? { base: old.slice(0, -2), turn: { variantOf: { kind: 'answer', user: old.at(-2), reply: old.at(-1) } } } : {}),
    });
    // The page lets go of the chat once nothing is queued and nothing failed.
    await d.waitFor(() => !streams.hasChatStream('c1'), { what: 'every queued save' });
    out.tooLong = streams.isChatTooLong('c1');
  }, async (rel, method, body) => {
    if (rel !== '/api/chat') return store.handler(rel, method, body);
    await asking;
    return sse(...(kept ? [{ type: 'detach', kept: true }] : []), { type: 'delta', text: 'Noted.' }, { type: 'done', model: 'm' });
  });
  return out;
}

test('#4581: a reply that ends while the archive is asked about is saved too, and nothing the other device stored is lost', async () => {
  const full = fullChat();
  const theirs = entry('user', 'elsewhere');
  const short = [0, 1, 2, 3].map(numbered);
  const edited = [{ ...short[2], at: 9000 }, entry('assistant', 'only copy')];
  for (const [what, old, stored, all] of [
    ['an archive', full, [...full, theirs], [...full, theirs]],
    ['no archive', short, edited, [...edited, ...short]],
  ]) {
    const { store, mine, shown, tooLong: refused } = await replyDuringRead(old, stored);
    assert.equal(store.archive.length > 0, what === 'an archive');
    assert.deepEqual(contents([...store.archive, ...store.history]), [...contents([...all, mine]), 'Noted.'], `${what}: every message once, in order`);
    assert.equal(shown.endsWith(`${contents([all.at(-1), mine]).join()},Noted.`), true, `${what}: and on screen`);
    assert.equal(refused, false, what);
  }
});

test('#4581: a reply the server keeps that ends while the archive is asked about stays on screen, once', async () => {
  const full = fullChat();
  const answered = full.slice(0, full.length - full.length % 2);
  const theirs = { role: 'user', content: 'elsewhere '.padEnd(400, '.') };
  const askedBefore = [...answered.slice(0, -2), entry('user', 'from this tab'), answered.at(-1)];
  for (const [what, old, stored, regenerate, end = 'Noted.'] of [
    ['a new message', full, [...full, theirs]],
    ['a new message, asked once before', askedBefore, [...askedBefore, theirs]],
    // #4638: the new answer stands under its own question, not under the other device's message.
    ['a regenerated answer', answered, [...answered, theirs], true, `Noted.,${theirs.content}`],
    ['a regenerated answer to a question edited elsewhere', answered, [...answered.slice(0, -2), theirs], true],
  ]) {
    const { store, mine, shown, tooLong: refused } = await replyDuringRead(old, stored, { kept: true, regenerate });
    for (const h of [stored.at(-1), mine]) assert.ok(contents(store.history).includes(h.content), `${what}: ${h.content}`);
    assert.equal(shown.indexOf('Noted.'), shown.length - end.length, `${what}: the reply is shown in its place, and once`);
    assert.equal(shown.endsWith(end), true, what);
    assert.equal(refused, false, what);
  }
});

test('#4581: a task started in a stale tab of an archived chat keeps its card, once, on screen and stored', async () => {
  const old = fullChat();
  const [theirs, mine] = [entry('user', 'elsewhere'), entry('user', 'a task')];
  const store = smallServer(old);
  store.write([...old, theirs]);
  await withStreams(store, async (streams, reads, d) => {
    let shown = [];
    streams.subscribeChatStream('c1', () => { shown = streams.getChatStreamSnapshot('c1')?.messages ?? shown; });
    await streams.startTaskTurn({
      chatId: 'c1', projectId: 'p1', text: mine.content, repository: 'repo',
      fallbackMessages: old.map((h, i) => ({ id: `m${i}`, ...h })), initialRevision: 'r1', initialSaveQueue: Promise.resolve(), upsertChat: async () => {},
    });
    await d.waitFor(() => !streams.hasChatStream('c1'), { what: 'every queued save' });
    const all = [...store.archive, ...store.history];
    assert.deepEqual(contents(all.slice(0, -1)), contents([...old, theirs, mine]));
    for (const [where, list] of [['on screen', shown], ['stored', all]]) assert.deepEqual(list.map((h) => h.coworkTask?.taskId).filter(Boolean), ['t1'], where);
    assert.equal(shown.at(-1).coworkTask?.taskId, 't1');
  }, async (rel, method, body) => {
    if (rel !== '/api/chat') return store.handler(rel, method, body);
    while (store.saved === 0) await new Promise((resolve) => setTimeout(resolve, 5)); // the task starts after the merged copy is saved
    return { task: { taskId: 't1', branch: 'b', repository: 'repo' } };
  });
});
