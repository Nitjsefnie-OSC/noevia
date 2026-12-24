'use strict';
// The app's own small sentences are friendly, and each is only said when it is true.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('hello: "back" only to somebody who has been here; "me too" only while a chat model is awake; not known is not said', async () => {
  await withDom(server, {}, async (d) => {
    const { greeting } = await d.ssr('/src/v2/surfaces/Chat.tsx'); const { t } = await d.ssr('/src/v2/i18n/index.ts'); await d.ssr('/src/v2/i18n/chat/index.ts');
    assert.deepEqual(greeting(t, 'Mira', true, null, 9), { hello: 'Hey Mira.', more: 'Good to have you back.' });
    assert.deepEqual(greeting(t, 'Mira', false, true, 9), { hello: 'Hey Mira.', more: '' }, 'the first time');
    assert.equal(greeting(t, 'Mira', null, true, 9).more, '\u00a0', 'room is kept until the chats are known, so nothing moves');
    assert.deepEqual(greeting(t, 'Mira', true, true, 1), { hello: 'Still up, Mira?', more: 'Me too.' });
    assert.deepEqual(greeting(t, 'Mira', true, false, 1), { hello: 'Still up, Mira?', more: '' }, 'asleep or not reachable');
    assert.equal(greeting(t, 'Mira', true, null, 1).more, '\u00a0');
    for (const h of [5, 23]) assert.equal(greeting(t, 'Mira', true, true, h).hello, 'Hey Mira.');
  });
});

for (const [name, rows, want] of [
  ['a chat model in memory', [{ name: 'a', labels: [], loaded: true, chatCapable: true }], true],
  ['one that was put to sleep', [{ name: 'a', labels: [], loaded: true, status: 'sleeping', chatCapable: true }], false],
  ['only one that is not for chats', [{ name: 'a', labels: [], loaded: true, chatCapable: false }], false],
  ['a list that cannot be read', null, false],
]) test(`on the page at 1 AM: ${name}: ${want ? 'Me too' : 'nothing more'}`, async () => {
  const real = Date.prototype.getHours;
  await withDom(server, { hash: '#/chat', handler: (rel) => (rel === '/api/models/installed' ? (rows ?? json({ error: 'no' }, 500)) : rel === '/api/workspace' ? { projects: [], freeChats: [] } : json({}, 404)) }, async (d) => {
    Date.prototype.getHours = () => 1;
    try {
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
      const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
      await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface))); await d.settle(120);
      assert.match(d.q('.greet h1').textContent, /^Still up/);
      assert.equal((d.q('[data-greet-more]')?.textContent ?? '').trim(), want ? 'Me too.' : '');
    } finally { Date.prototype.getHours = real; }
  });
});

test('waiting: who is before you, and a time only when there is one', async () => {
  await withDom(server, {}, async (d) => {
    const { replyWaitLine } = await d.ssr('/src/v2/lib/queue-words.ts'); const { t } = await d.ssr('/src/v2/i18n/index.ts');
    const q = (position, etaS) => replyWaitLine(t, { queue: { state: 'queued', position, etaS } });
    assert.equal(q(1, null), "You're next.");
    assert.equal(q(2, 40), 'One chat is in line before yours. About 40 s.');
    assert.equal(q(4, null), '3 chats are in line before yours.');
    assert.match(replyWaitLine(t, { processingStatusId: 'loadingModel', processingStatusDetail: { model: 'm', expectedSeconds: 30 } }), /^Just waking up\. About 30 s, then I'm all yours\.$/);
    assert.doesNotMatch(replyWaitLine(t, { processingStatusId: 'waitingEngine' }), /waking/, 'only a load is waking up');
  });
});

test('broken off or stopped: "safe" and "stays here" only when the server\'s own copy has it, "halfway" only when there is a half', async () => {
  await withDom(server, {}, async (d) => {
    const { AssistantMessage } = await d.ssr('/src/v2/surfaces/Chat.tsx'); const { rememberServerCopy } = await d.ssr('/src/v2/data/server-copy.ts');
    const prev = { id: 'u', role: 'user', content: 'Balcony?' };
    const show = async (m, chatId) => { await d.mount(d.React.createElement(AssistantMessage, { m: { id: 'a', role: 'assistant', content: '', ...m }, prev, last: true, chat: { chatId, streaming: false, saveError: null, approvalsElsewhere: { cards: [] }, retry() {}, continueReply() {} } })); return d.text(); };
    const half = { content: 'Ferns love it', interrupted: true }; const stopped = { content: 'Ferns', stopped: true };
    const row = (role, content) => ({ role, content });
    rememberServerCopy('has', [row('user', 'Balcony?'), row('assistant', 'Ferns love it')]);
    rememberServerCopy('has-stopped', [row('user', 'Balcony?'), row('assistant', 'Ferns')]);
    rememberServerCopy('shorter', [row('user', 'Balcony?'), row('assistant', 'Ferns lo')]);
    rememberServerCopy('question', [row('user', 'Balcony?')]);
    assert.match(await show(half, 'has'), /That answer broke off halfway\. Your message and this half are safe\./);
    for (const id of ['never-heard-of', 'shorter', 'question']) { const said = await show(half, id); assert.match(said, /broke off halfway\./, id); assert.doesNotMatch(said, /safe/, id); }
    const none = await show({ interrupted: true }, 'question');
    assert.match(none, /broke off before it began\./); assert.doesNotMatch(none, /safe|halfway/);
    assert.match(await show(stopped, 'has-stopped'), /Stopped\. This much stays here\./);
    assert.doesNotMatch(await show(stopped, 'question'), /stays here/);
  });
});

test('the server\'s copy is what it sent or accepted: a refused save proves nothing', async () => {
  let ok = false; const saves = [];
  await withDom(server, { handler: (rel, method, body) => { if (/\/history$/.test(rel) && method !== 'GET') { saves.push(body); return ok ? { ok: true, revision: 'r2' } : json({ error: 'no' }, 500); } return json({}, 404); } }, async (d) => {
    const { runTranscriptSave } = await d.ssr('/src/v2/data/chat-streams.ts'); const { serverHas } = await d.ssr('/src/v2/data/server-copy.ts');
    const user = { id: 'u', role: 'user', content: 'Q' }; const reply = { id: 'a', role: 'assistant', content: 'A half', interrupted: true };
    const save = () => runTranscriptSave({ chatId: 'c9', messages: [user, reply], getRevision: () => null, setRevision() {}, onMerged() {}, onError() {} }).catch(() => undefined);
    await save(); assert.equal(serverHas('c9', user, reply), false);
    ok = true; await save(); assert.ok(saves.length >= 2); assert.equal(serverHas('c9', user, reply), true);
  });
});

test('nine languages, the same places for names and numbers', () => {
  const dir = path.join(__dirname, '..', '..', 'src', 'v2', 'i18n', 'chat');
  const keys = ['greeting.hey', 'greeting.back', 'greeting.night', 'greeting.nightMore', 'line.next', 'line.beforeOne', 'line.beforeMany', 'line.about', 'interrupted.noteEmpty', 'interrupted.safe', 'stoppedKept'];
  const slots = (s) => (s.match(/\{\w+\}/g) || []).sort().join();
  const of = (f) => Object.fromEntries(keys.map((k) => [k, fs.readFileSync(path.join(dir, f), 'utf8').match(new RegExp(`"chat\\.${k.replace('.', '\\.')}": "([^"]+)"`))?.[1]]));
  const en = of('en-GB.ts'); const files = fs.readdirSync(dir).filter((f) => /^[a-z]{2}-[A-Z]{2}\.ts$/.test(f) && f !== 'en-US.ts');
  assert.equal(files.length, 9);
  for (const f of files) { const w = of(f); for (const k of keys) { assert.ok(w[k], `${f} ${k}`); assert.equal(slots(w[k]), slots(en[k]), `${f} ${k}`); } }
});
