'use strict';
// The app's own small sentences are friendly, and each is only said when it is true.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('hello: "back" only to somebody who has been here, "still up" only at night', async () => {
  await withDom(server, {}, async (d) => {
    const { greeting } = await d.ssr('/src/v2/surfaces/Chat.tsx'); const { t } = await d.ssr('/src/v2/i18n/index.ts'); await d.ssr('/src/v2/i18n/chat/index.ts');
    assert.deepEqual(greeting(t, 'Mira', true, true, 9), { hello: 'Hey Mira.', more: 'Good to have you back.' });
    assert.deepEqual(greeting(t, 'Mira', false, true, 9), { hello: 'Hey Mira.', more: '' }, 'the first time');
    assert.equal(greeting(t, 'Mira', false, false, 9).more, '\u00a0', 'room is kept until the chats are known, so nothing moves');
    assert.deepEqual(greeting(t, 'Mira', true, true, 1), { hello: 'Still up, Mira?', more: 'Me too.' });
    assert.equal(greeting(t, 'Mira', true, true, 5).hello, 'Hey Mira.');
    assert.equal(greeting(t, 'Mira', true, true, 23).hello, 'Hey Mira.');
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

test('broken off or stopped: "safe" and "stays here" only once it is saved, "halfway" only when there is a half', async () => {
  await withDom(server, {}, async (d) => {
    const { AssistantMessage } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const show = async (m, chat) => { await d.mount(d.React.createElement(AssistantMessage, { m: { id: 'a', role: 'assistant', content: '', ...m }, last: true, chat: { streaming: false, saving: false, saveError: null, approvalsElsewhere: { cards: [] }, retry() {}, continueReply() {}, ...chat } })); return d.text(); };
    const half = { content: 'Ferns love it', interrupted: true };
    assert.match(await show(half, {}), /That answer broke off halfway\. Your message and this half are safe\./);
    for (const chat of [{ saving: true }, { saveError: 'Could not save.' }]) { const said = await show(half, chat); assert.match(said, /broke off halfway\./); assert.doesNotMatch(said, /safe/); }
    const none = await show({ interrupted: true }, {});
    assert.match(none, /broke off before it began\./); assert.doesNotMatch(none, /safe|halfway/);
    assert.match(await show({ content: 'Ferns', stopped: true }, {}), /Stopped\. This much stays here\./);
    assert.doesNotMatch(await show({ content: 'Ferns', stopped: true }, { saveError: 'x' }), /stays here/);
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
