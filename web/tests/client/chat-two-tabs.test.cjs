'use strict';
// #4639, #4638: one chat open in two tabs (or on two devices). Nothing either of them wrote may be lost, and nothing may be there twice.
// The real save code of the page with a small stand-in server; made-up messages. jsdom through Vite SSR (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const user = (content, more) => ({ role: 'user', content, ...more });
const reply = (content, more) => ({ role: 'assistant', content, ...more });
const contents = (list) => list.map((h) => h.content);
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
const DONE = [{ type: 'delta', text: 'Noted.' }, { type: 'done', model: 'm' }];

/** A server with one chat, c1, at a revision this tab has not seen. `beforeSave` may hold a save back. */
function store(history) {
  const s = { history, revision: 'r2', saves: 0, posts: 0, archived: 0, beforeSave: async () => {}, chat: async () => sse(...DONE) };
  s.write = (next) => { s.history = next; s.revision = `r${Number(s.revision.slice(1)) + 1}`; };
  s.handler = async (rel, method, body) => {
    if (rel === '/api/chat') return s.chat(body);
    if (rel.startsWith('/api/chats/c1/') && rel !== '/api/chats/c1/history') return { ok: true };
    if (rel !== '/api/chats/c1/history') return undefined;
    if (method === 'GET') return { history: s.history, revision: s.revision, ...(s.archived ? { archived: s.archived } : {}) };
    s.posts += 1;
    await s.beforeSave(body);
    if (body.baseRevision !== s.revision) return json({ history: s.history, revision: s.revision }, 409);
    s.saves += 1;
    s.write(body.history);
    return { ok: true, revision: s.revision };
  };
  return s;
}
/** A tab that still shows `history`. `send` runs a message through the real stream and save code. */
async function withTab(s, history, fn) {
  await withDom(server, { handler: s.handler }, async (d) => {
    const streams = await d.ssr('/src/v2/data/chat-streams.ts');
    const { messageFromEntry } = await d.ssr('/src/shared/transcript-variants.ts');
    streams.resetChatStreams();
    streams.retainChatViewer('c1'); // the chat is open, so its messages stay after the reply
    const loaded = history.map((h, i) => messageFromEntry(h, `m${i}`));
    await fn({
      streams, d, loaded,
      shown: () => streams.getChatStreamMessages('c1'),
      send: (text, more = {}) => streams.startChatStream({
        chatId: 'c1', home: null, getChat: () => null, modelChoice: null, text, fallbackMessages: loaded, initialRevision: 'r1',
        initialSaveQueue: Promise.resolve(), upsertChat: async () => {}, patchChat: async () => {}, ...more,
      }),
      saved: async (n) => { await d.waitFor(() => s.saves >= n, { what: `${n} saves` }); await d.settle(30); },
    });
  });
}
const answersOf = (h) => contents(h.answers ?? []);

const OLD = 'a long old answer that goes on for a while';

test('#4639: an answer regenerated on another device stays stored after an older tab has sent two messages', async () => {
  for (const [what, answers] of [
    ['stored as an answer', [OLD, 'short new']],
    // The server appends the reply of a kept turn itself: it is the reply, but not in the list of answers yet.
    ['only appended by the server', [OLD]],
  ]) {
    const s = store([user('q', { answers: answers.map((content) => ({ content })), answer: 1 }), reply('short new')]);
    await withTab(s, [user('q'), reply(OLD)], async (tab) => {
      await tab.send('first');
      await tab.saved(2);
      await tab.send('second');
      await tab.saved(4);
      assert.deepEqual(contents(s.history), ['q', OLD, 'first', 'Noted.', 'second', 'Noted.'], what);
      assert.deepEqual(answersOf(s.history[0]).sort(), [OLD, 'short new'].sort(), `${what}: both answers are stored, each once`);
      assert.equal(s.history[0].answers[s.history[0].answer].content, OLD, `${what}: the switcher names the answer on screen`);
      const { selectAnswer } = await tab.d.ssr('/src/shared/transcript-variants.ts');
      const other = answersOf(s.history[0]).indexOf('short new');
      assert.equal(selectAnswer(tab.shown(), 0, other)[1].content, 'short new', `${what}: the new answer can be chosen`);
    });
  }
});

/** `send` in a stale tab whose first save is held back until `during` has run. */
async function heldSave(stored, own, during, { chat, more } = {}) {
  const s = store(stored);
  if (chat) s.chat = chat;
  let letGo;
  const held = new Promise((resolve) => { letGo = resolve; });
  s.beforeSave = () => held;
  const out = { s };
  await withTab(s, own, async (tab) => {
    const sent = tab.send('mine', more?.(tab));
    await tab.d.waitFor(() => s.posts === 1, { what: 'the first save on its way' });
    await during(tab, sent);
    letGo();
    await tab.saved(2);
    out.shown = tab.shown();
    out.replyId = out.shown.find((m) => m.content === 'Noted.')?.id;
  });
  return out;
}
const EARLIER = [user('q'), reply('a')];
const ELSEWHERE = user('from the other tab');

test('#4638: a reply that finishes while its message is still being saved keeps the message from another tab', async () => {
  const { s, shown } = await heldSave([...EARLIER, ELSEWHERE], EARLIER, (tab, sent) => sent);
  const all = ['q', 'a', ELSEWHERE.content, 'mine', 'Noted.'];
  assert.deepEqual(contents(s.history), all, 'stored');
  assert.deepEqual(contents(shown), all, 'on screen');
});

test('#4638: Stop while the message is still being saved keeps the message from another tab', async () => {
  const { s, shown } = await heldSave([...EARLIER, ELSEWHERE, reply('its answer')], EARLIER, (tab) => tab.streams.stopChatStream('c1'), { chat: () => new Promise(() => {}) });
  const all = ['q', 'a', ELSEWHERE.content, 'its answer', 'mine', ''];
  assert.deepEqual(contents(s.history), all, 'stored');
  assert.equal(s.history.at(-1).stopped, true);
  assert.deepEqual(contents(shown), all, 'on screen');
});

test('#4638: two messages sent before the first save is answered: every message once, in order', async () => {
  const { s, shown } = await heldSave([...EARLIER, ELSEWHERE], EARLIER, async (tab, sent) => { await sent; await tab.send('mine again'); });
  const all = ['q', 'a', ELSEWHERE.content, 'mine', 'Noted.', 'mine again', 'Noted.'];
  assert.deepEqual(contents(shown), all, 'on screen');
  assert.deepEqual(contents(s.history), all, 'stored');
});

test('#4638: a new answer that comes while its question is still being saved: both answers and the other tab\'s message stay', async () => {
  const { s, shown } = await heldSave([user('mine'), reply('old'), ELSEWHERE], [user('mine'), reply('old')], (tab, sent) => sent, {
    more: (tab) => ({ base: [], turn: { variantOf: { kind: 'answer', user: tab.loaded[0], reply: tab.loaded[1] } } }),
  });
  assert.deepEqual(contents(s.history), ['mine', 'Noted.', ELSEWHERE.content], 'the new answer stands under its question');
  assert.deepEqual(answersOf(s.history[0]), ['old', 'Noted.']);
  assert.equal(s.history[0].answer, 1);
  assert.deepEqual(contents(shown), ['mine', 'Noted.', ELSEWHERE.content]);
});

test('#4581: in an archived chat, a message whose save failed is never left out, however the server\'s copy begins', async () => {
  const saved = [user('q1', { at: 1 }), reply('a1'), user('q2', { at: 2 }), reply('a2')];
  const own = [...saved, user('asked last', { at: 3 }), reply('Done.')];
  const theirs = [reply('Done.'), user('from the other tab', { at: 9 }), reply('its answer')];
  // The reply "Done." is the only thing the two copies share, so everything before it looks archived.
  for (const [what, known, left] of [
    ['a message the server never had', saved, ['asked last', 'mine']],
    ['only messages the server has had', own, ['mine']],
  ]) {
    const s = store(theirs);
    s.archived = 3;
    await withTab(s, own, async (tab) => {
      const { rememberServerCopy } = await tab.d.ssr('/src/v2/data/server-copy.ts');
      rememberServerCopy('c1', known);
      await tab.send('mine');
      // The first save gives way to the one that holds the reply, so one save is enough.
      await tab.d.waitFor(() => s.saves >= 1 && !tab.streams.getChatStreamSnapshot('c1').streaming && s.history.at(-1).content === 'Noted.', { what: `${what}: the reply saved` });
      const mine = s.history.filter((h) => h.role === 'user').map((h) => h.content);
      for (const text of [...left, 'from the other tab']) assert.equal(mine.filter((c) => c === text).length, 1, `${what}: ${text}`);
      if (known === own) assert.deepEqual(contents(s.history), [...contents(theirs), 'mine', 'Noted.'], `${what}: nothing archived comes back`);
    });
  }
});

test('#4638: what the page knows of the saved chat and does not show yet is on screen from its next save on', async () => {
  const s = store([...EARLIER, ELSEWHERE]);
  await withTab(s, EARLIER, async (tab) => {
    const { rememberServerCopy } = await tab.d.ssr('/src/v2/data/server-copy.ts');
    rememberServerCopy('c1', s.history, 'r2'); // read for its revision, while the screen still showed the chat before
    await tab.send('mine', { initialRevision: 'r2' });
    await tab.saved(2);
    const all = ['q', 'a', ELSEWHERE.content, 'mine', 'Noted.'];
    assert.equal(s.posts, 2, 'no save was refused');
    assert.deepEqual(contents(s.history), all, 'stored');
    assert.deepEqual(contents(tab.shown()), all, 'on screen');
  });
});

test('Edit and re-run with the same text makes another version, Regenerate and Retry stay the same message', async () => {
  const q = user('q', { mid: 'first', at: 5 });
  for (const [what, more, mids] of [
    ['edit', (tab) => ({ base: [], turn: { variantOf: { kind: 'branch', user: tab.loaded[0], tail: [tab.loaded[1]] } } }), 2],
    ['regenerate', (tab) => ({ base: [], turn: { variantOf: { kind: 'answer', user: tab.loaded[0], reply: tab.loaded[1] } } }), 1],
    ['retry', (tab) => ({ base: [], turn: { again: tab.loaded[0] } }), 1],
  ]) {
    const s = store([q, reply('a')]);
    await withTab(s, [q, reply('a')], async (tab) => {
      await tab.send('q', more(tab));
      await tab.d.waitFor(() => s.history.at(-1).content === 'Noted.', { what });
      const [first] = s.history;
      const versions = [first, ...(first.branches ?? []).filter((_, n) => n !== first.branch)];
      assert.equal(new Set(versions.map((v) => v.mid)).size, mids, `${what}: ${versions.map((v) => v.mid)}`);
      assert.equal(versions.length, mids, what);
      assert.ok(versions.some((v) => v.mid === 'first'), `${what}: the first mark is still there`);
    });
  }
});

test('#4581: what the server is known to have had: by mark, with every text of the turn', async () => {
  await withDom(server, {}, async (d) => {
    const { rememberServerCopy, serverHad, serverCopyAt, forgetServerCopies } = await d.ssr('/src/v2/data/server-copy.ts');
    rememberServerCopy('c2', [user('ok'), reply('one'), user('dated', { at: 5, answers: [{ content: 'x' }] })], 'r1');
    assert.deepEqual([user('ok'), user('ok', { at: 7 }), user('dated', { at: 5 }), user('dated', { at: 7 })].map((m) => serverHad('c2', m)), [true, false, true, false]);
    assert.deepEqual([['one'], ['one', 'two']].map((texts) => serverHad('c2', user('ok'), texts)), [true, false], 'an answer it never had');
    assert.equal(serverHad('c3', user('ok')), false, 'another chat');
    assert.equal(serverCopyAt('c2', 'r1').length, 3);
    assert.equal(serverCopyAt('c2', 'r0'), null, 'another revision');
    forgetServerCopies();
    assert.equal(serverHad('c2', user('ok')), false, 'signed out');
  });
});

test('an edited chat is saved with what followed its shown version, for a page from before; not once the chat has an archive', async () => {
  const chat = [user('new', { at: 5, branches: [{ content: 'old', tail: [reply('old answer')] }, { content: 'new', at: 5, tail: [] }], branch: 1 }), reply('new answer')];
  for (const [archive, tail] of [[false, ['new answer', 'more', 'Noted.']], [true, []]]) {
    const s = store(chat);
    await withTab(s, chat, async (tab) => {
      if (archive) (await tab.d.ssr('/src/v2/data/server-copy.ts')).noteArchive('c1');
      await tab.send('more', { initialRevision: 'r2' });
      await tab.saved(2);
      assert.deepEqual(contents(s.history), ['new', 'new answer', 'more', 'Noted.']);
      assert.deepEqual(contents(s.history[0].branches[1].tail), tail);
      assert.deepEqual(contents(s.history[0].branches[0].tail), ['old answer']);
    });
  }
});
