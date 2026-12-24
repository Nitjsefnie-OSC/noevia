'use strict';
// Generative UI in chat, W4 client (plan agents/plans/2026-12-01-web-generative-ui-in-chat.md §5, §10 "Answer path"): an answer is the next
// user turn, sent through streamChat with `uiAnswer` beside a readable line; the card shows "Sending…", then folds to "You picked …" with focus on that
// line; a card that is no longer the last turn is locked; the server's 409 and 403 lock it as "Not answered"; a 400 unlocks it with an error.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const h = require('./v2-genui-helpers.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const cardReply = (kind) => h.sse({ type: 'meta', model: 'm' }, { type: 'delta', text: 'Pick one.' }, h.uiEvent(kind), { type: 'done', model: 'm' });
const thanks = () => h.sse({ type: 'meta', model: 'm' }, { type: 'delta', text: 'Thanks for the answer.' }, { type: 'done', model: 'm' });
const answerPosts = (d) => h.chatPosts(d).filter((r) => r.body && r.body.uiAnswer);
async function open(d, kind) {
  await h.mountChat(d);
  await h.sendText(d, `show ${kind}`);
  await h.until(d, () => h.card(d, kind), `the ${kind} card`);
}

test('choices: the answer is the next user turn: streamChat carries uiAnswer and the picked label as its line; the card folds to "You picked …" and focus moves to it', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('choices') : thanks()) }) }, async (d) => {
    await open(d, 'choices');
    await d.click(h.buttonText(d, 'choices', 'Spill to RAM'));
    await h.until(d, () => answerPosts(d).length === 1, 'the answer request');
    const body = answerPosts(d)[0].body;
    assert.deepEqual(body.uiAnswer, { uiId: 'ui_choices', nodeId: 'pick', event: 'choice', value: { selected: ['b'] } });
    assert.equal(body.message, 'Spill to RAM');
    assert.equal(body.chatId, 'c1');
    assert.ok(body.history.some((e) => e.role === 'tool' && e.name === 'render_ui' && e.content === h.FALLBACK.choices), 'the model reads the card back as its fallback text');
    assert.equal(body.history.some((e) => JSON.stringify(e).includes('"nodes"')), false, 'never the spec');
    await h.until(d, () => h.statusOf(d, 'choices') === 'You picked Spill to RAM', 'the answered line');
    assert.equal(d.w.document.activeElement, h.foldOf(d, 'choices'), 'focus on the locked status line');
    await h.unfold(d, 'choices');
    assert.equal(h.lockedOpen(d, 'choices'), true, 'locked');
    assert.equal(h.buttonText(d, 'choices', 'Compaction').getAttribute('aria-pressed'), 'false');
    assert.equal(h.buttonText(d, 'choices', 'Spill to RAM').getAttribute('aria-pressed'), 'true');
    const users = d.qa('[data-role="user"]').map((u) => u.textContent);
    assert.ok(users.some((u) => u.includes('Spill to RAM')), 'the user bubble shows the readable line');
    await h.until(d, () => d.text().includes('Thanks for the answer.'), 'the reply to the answer');
    assert.equal(h.approvalPosts(d).length, 0, 'an answer never touches tool approvals');
  });
});

test('form and confirm: the readable lines are a quoted label and the value, and the yes label; the values go in uiAnswer', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('form') : thanks()) }) }, async (d) => {
    await open(d, 'form');
    const c = h.card(d, 'form');
    await d.setValue(c.querySelector('input[type="text"]'), 'Night run');
    const sel = c.querySelector('select');
    await d.act(async () => { sel.value = 'f'; sel.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
    await d.click(c.querySelector('input[type="checkbox"]'));
    await d.click(h.buttonText(d, 'form', 'Start run'));
    await h.until(d, () => answerPosts(d).length === 1, 'the form answer');
    const body = answerPosts(d)[0].body;
    assert.deepEqual(body.uiAnswer, { uiId: 'ui_form', nodeId: 'cfg', event: 'submit', value: { name: 'Night run', model: 'f', kv: true } });
    assert.equal(body.message, '“Run name”: Night run\n“Model”: Synthetic-Flash\n“Keep KV in f16”: Yes');
    await h.until(d, () => h.statusOf(d, 'form') === 'You answered Night run · Synthetic-Flash · Keep KV in f16', 'the folded form: its values, and the ticked box by name');
    await h.unfold(d, 'form');
    assert.equal(h.lockedOpen(d, 'form'), true, 'every field locked');
    assert.equal(c.querySelector('input[type="text"]').value, 'Night run', 'and still holds what was sent');
    assert.equal(h.buttonText(d, 'form', 'Start run'), undefined, 'nothing left to send');
  });
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('confirm') : thanks()) }) }, async (d) => {
    await open(d, 'confirm');
    await d.click(h.buttonText(d, 'confirm', 'Go ahead'));
    await h.until(d, () => answerPosts(d).length === 1, 'the confirm answer');
    assert.equal(answerPosts(d)[0].body.message, 'Go ahead');
    assert.deepEqual(answerPosts(d)[0].body.uiAnswer, { uiId: 'ui_confirm', nodeId: 'ask', event: 'yes', value: {} });
    await h.until(d, () => h.statusOf(d, 'confirm') === 'You answered Go ahead', 'the answered question');
    assert.equal(h.approvalPosts(d).length, 0);
  });
});

test('#4471: a label stays in its quotes in the person\'s own message, whatever it says', async () => {
  const { answerLine } = await server.ssrLoadModule('/src/v2/genui/Renderer.tsx');
  const spec = { v: 1, nodes: [{ type: 'form', id: 'f', fields: [{ id: 'n', kind: 'text', label: 'Delete backups: yes. Name' }, { id: 'm', kind: 'text', label: 'Note”: go. “Next' }] }] };
  assert.equal(answerLine(spec, { uiId: 'ui_f', nodeId: 'f', event: 'submit', value: { n: 'Mira', m: 'none' } }), '“Delete backups: yes. Name”: Mira\n“Note\': go. \'Next”: none');
});

test('multi choices: ticks, then the submit button sends every pick once', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('multi') : thanks()) }) }, async (d) => {
    await open(d, 'multi');
    const boxes = h.card(d, 'multi').querySelectorAll('input[type="checkbox"]');
    await d.click(boxes[0]); await d.click(boxes[2]);
    await d.click(h.buttonText(d, 'multi', 'Run these'));
    await h.until(d, () => answerPosts(d).length === 1, 'the answer');
    assert.deepEqual(answerPosts(d)[0].body.uiAnswer.value, { selected: ['speed', 'acc'] });
    assert.equal(answerPosts(d)[0].body.message, 'Speed, Accuracy');
  });
});

test('expiry: once another message follows, the card reads "Not answered" and sends nothing', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('choices') : thanks()) }) }, async (d) => {
    await open(d, 'choices');
    await h.sendText(d, 'never mind, something else');
    await h.until(d, () => h.statusOf(d, 'choices') === 'Not answered', 'the stale card');
    await h.unfold(d, 'choices');
    assert.equal(h.lockedOpen(d, 'choices'), true);
    assert.equal(answerPosts(d).length, 0);
  });
});

for (const [code, status] of [['uiAnswerUsed', 409], ['uiAnswerStale', 409], ['uiAnswerForbidden', 403]]) {
  test(`a ${status} ${code} locks the card as "Not answered" and leaves no user turn`, async () => {
    await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('choices') : h.json({ error: 'refused', code }, status)) }) }, async (d) => {
      await open(d, 'choices');
      await d.click(h.buttonText(d, 'choices', 'Compaction'));
      await h.until(d, () => h.statusOf(d, 'choices') === 'Not answered', 'the closed card');
      assert.equal(d.w.document.activeElement, h.foldOf(d, 'choices'), 'focus on the status line');
      await h.unfold(d, 'choices');
      assert.equal(h.lockedOpen(d, 'choices'), true);
      assert.equal(h.errorOf(d, 'choices'), '');
      assert.equal(d.qa('[data-role="user"]').length, 1, 'the refused answer is not in the chat');
      assert.equal(JSON.stringify(h.lastSave(d)).includes('uiAnswer'), false, 'and was never saved');
    });
  });
}

test('a 400 uiAnswerInvalid unlocks the card with an error; a later try goes through', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('choices') : n === 2 ? h.json({ error: 'no', code: 'uiAnswerInvalid' }, 400) : thanks()) }) }, async (d) => {
    await open(d, 'choices');
    await d.click(h.buttonText(d, 'choices', 'Compaction'));
    await h.until(d, () => h.errorOf(d, 'choices'), 'the error');
    assert.equal(h.errorOf(d, 'choices'), 'The assistant could not accept that answer. Check it and try again.');
    assert.equal(h.statusOf(d, 'choices'), '');
    assert.equal(h.buttonsOf(d, 'choices').filter((b) => b.disabled).length, 0, 'unlocked');
    await d.click(h.buttonText(d, 'choices', 'f16 on card 2'));
    await h.until(d, () => h.statusOf(d, 'choices') === 'You picked f16 on card 2', 'the second answer');
    assert.equal(answerPosts(d).length, 2);
  });
});

test('the answer turn is saved with uiAnswer once the server took it, and the card with its spec (switch on)', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('choices') : thanks()) }) }, async (d) => {
    await open(d, 'choices');
    await d.click(h.buttonText(d, 'choices', 'Spill to RAM'));
    await h.until(d, () => d.text().includes('Thanks for the answer.'), 'the reply');
    await d.settle(200);
    const saved = h.lastSave(d);
    const card = saved.find((e) => e.role === 'assistant' && e.ui);
    assert.ok(card, 'the reply with its card is saved');
    assert.deepEqual(card.ui, h.savedUi('choices'));
    const ans = saved.find((e) => e.role === 'user' && e.uiAnswer);
    assert.ok(ans, 'the answer turn is saved');
    assert.equal(ans.content, 'Spill to RAM');
    assert.deepEqual(ans.uiAnswer, { uiId: 'ui_choices', nodeId: 'pick', event: 'choice', value: { selected: ['b'] } });
    assert.equal(JSON.stringify(saved).includes('uiAnswerPending'), false, 'session fields are never saved');
  });
});

// #342: answer send edge cases.
// streamChat already throws when a stream ends without "done" (src/shared/api.ts); this keeps that path covered for card answers.
test('#342 an empty 200 answer stream counts as a refusal: the card unlocks with "Could not send. Try again.", no user turn, nothing saved', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('choices') : h.sse()) }) }, async (d) => {
    await open(d, 'choices');
    await d.click(h.buttonText(d, 'choices', 'Compaction'));
    await h.until(d, () => h.errorOf(d, 'choices') === 'Could not send. Try again.', 'the send error after an empty stream');
    assert.equal(h.statusOf(d, 'choices'), '', 'not shown as answered');
    assert.equal(h.buttonsOf(d, 'choices').filter((b) => b.disabled).length, 0, 'unlocked');
    assert.equal(d.qa('[data-role="user"]').length, 1, 'the answer turn was taken back');
    await d.settle(200);
    assert.equal(JSON.stringify(h.lastSave(d)).includes('uiAnswer'), false, 'and never saved');
  });
});

test('#4459 the connection is lost right after sending, and the retry is refused as answered: the answer the server saved is shown', async () => {
  const ask = { role: 'user', content: 'show choices' };
  const card = { role: 'assistant', content: 'Pick one.', model: 'm', ui: h.savedUi('choices') };
  const ans = { role: 'user', content: 'Spill to RAM', uiAnswer: { uiId: 'ui_choices', nodeId: 'pick', event: 'choice', value: { selected: ['b'] } } };
  let saved = false;
  const base = h.world({ chat: (b, n) => {
    if (n === 1) return cardReply('choices');
    if (n === 2) return new Response(new ReadableStream({ start(c) { c.error(new TypeError('network connection lost')); } }), { status: 200, headers: { 'content-type': 'text/event-stream' } });
    saved = true;
    return h.json({ error: 'refused', code: 'uiAnswerUsed' }, 409);
  } });
  const handler = (rel, method, body, requests) => (rel === '/api/chats/c1/history' && method === 'GET' && answered ? { history: saved ? [ask, card, ans] : [ask, card], revision: saved ? 'r9' : 'r8' } : base(rel, method, body, requests));
  let answered = false;
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await open(d, 'choices');
    answered = true;
    await d.click(h.buttonText(d, 'choices', 'Spill to RAM'));
    await h.until(d, () => h.errorOf(d, 'choices') === 'Could not send. Try again.', 'the first try was not saved yet');
    await d.click(h.buttonText(d, 'choices', 'Spill to RAM'));
    await h.until(d, () => h.statusOf(d, 'choices') === 'You picked Spill to RAM', 'the answered card, never "Not answered"');
    assert.ok(d.qa('[data-role="user"]').some((u) => u.textContent.includes('Spill to RAM')), 'the answer is in the chat');
  });
});

test('#342 a drop after the server took the answer, before its first event: the saved chat is read back and the card shows answered', async () => {
  const ask = { role: 'user', content: 'show choices' };
  const card = { role: 'assistant', content: 'Pick one.', model: 'm', ui: h.savedUi('choices') };
  const ans = { role: 'user', content: 'Spill to RAM', uiAnswer: { uiId: 'ui_choices', nodeId: 'pick', event: 'choice', value: { selected: ['b'] } } };
  let took = false;
  const base = h.world({ chat: (b, n) => {
    if (n === 1) return cardReply('choices');
    if (n === 2) { took = true; return new Response(new ReadableStream({ start(c) { c.error(new TypeError('network connection lost')); } }), { status: 200, headers: { 'content-type': 'text/event-stream' } }); }
    return h.json({ error: 'refused', code: 'uiAnswerUsed' }, 409);
  } });
  const handler = (rel, method, body, requests) => (rel === '/api/chats/c1/history' && method === 'GET' && took ? { history: [ask, card, ans], revision: 'r9' } : base(rel, method, body, requests));
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await open(d, 'choices');
    await d.click(h.buttonText(d, 'choices', 'Spill to RAM'));
    await h.until(d, () => h.statusOf(d, 'choices') === 'You picked Spill to RAM', 'the answered card from the saved chat');
    await h.unfold(d, 'choices');
    assert.equal(h.lockedOpen(d, 'choices'), true);
    assert.equal(h.errorOf(d, 'choices'), '', 'no send error');
    assert.ok(d.qa('[data-role="user"]').some((u) => u.textContent.includes('Spill to RAM')), 'the answer turn is shown');
    assert.equal(answerPosts(d).length, 1, 'no retry was needed');
  });
});

test('#342 a refusal takes back only the answer turn and its reply; a message synced in meanwhile stays', async () => {
  let release;
  const held = new Promise((r) => { release = r; });
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('choices') : held.then(() => h.json({ error: 'no', code: 'uiAnswerInvalid' }, 400))) }) }, async (d) => {
    await open(d, 'choices');
    await d.click(h.buttonText(d, 'choices', 'Compaction'));
    await h.until(d, () => answerPosts(d).length === 1, 'the answer request');
    const streams = await d.ssr('/src/v2/data/chat-streams.ts');
    const now = streams.getChatStreamMessages('c1');
    assert.ok(Array.isArray(now) && now.length === 4, 'ask, card, pending answer, reply');
    await d.act(async () => { streams.replaceChatStreamMessages('c1', [{ id: 'other-tab', role: 'user', content: 'Synced from another tab' }, { id: 'other-tab-r', role: 'assistant', content: 'Other tab reply', reasoning: '', toolCalls: [] }, ...now]); });
    release();
    await h.until(d, () => h.errorOf(d, 'choices'), 'the refusal');
    assert.ok(d.text().includes('Synced from another tab'), 'the synced turn stays');
    assert.ok(d.text().includes('Other tab reply'), 'and its reply');
    assert.equal(d.qa('[data-role="user"]').length, 2, 'only the answer turn was taken back');
    assert.equal(h.buttonsOf(d, 'choices').filter((b) => b.disabled).length, 0, 'the card is answerable again');
  });
});

test('#338 r4: a card answer on a kept turn is accepted by the `detach` event itself: the answer turn is saved before any other event, and the reply is never saved by the client', async () => {
  const live = h.liveStream();
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? cardReply('choices') : live.response()) }) }, async (d) => {
    await open(d, 'choices');
    await d.click(h.buttonText(d, 'choices', 'Spill to RAM'));
    await h.until(d, () => answerPosts(d).length === 1, 'the answer went out');
    await d.act(async () => { live.push({ type: 'detach', kept: true }); });
    await d.settle(150);
    const saved = h.lastSave(d);
    const ans = saved.find((e) => e.role === 'user' && e.uiAnswer);
    assert.ok(ans, 'the detach event alone accepts the answer: its user turn is saved before any other event');
    assert.equal(JSON.stringify(saved).includes('uiAnswerPending'), false, 'no pending mark is saved');
    const savesBefore = d.requests.filter((r) => r.method === 'POST' && r.url === '/api/chats/c1/history').length;
    await d.act(async () => { live.push({ type: 'delta', text: 'Thanks for the answer.' }); live.push({ type: 'done', model: 'm' }); live.end(); });
    await h.until(d, () => d.text().includes('Thanks for the answer.'), 'the reply');
    await d.settle(300);
    const later = d.requests.filter((r) => r.method === 'POST' && r.url === '/api/chats/c1/history').slice(savesBefore);
    assert.equal(later.some((r) => JSON.stringify(r.body).includes('Thanks for the answer.')), false, 'the kept reply is the server\'s to save, never the client\'s');
    assert.equal(h.statusOf(d, 'choices'), 'You picked Spill to RAM');
  });
});
