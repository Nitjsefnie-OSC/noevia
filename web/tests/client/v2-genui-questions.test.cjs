'use strict';
// Question cards, the parts added to format 1 (rule book tests/fixtures/genui/spec-v1/README.md): a recommended option is shown first and
// changes nothing else, "Something else…" opens a field in place, and several questions in one card share one Send. What the drawn card
// sends is compared with the shared answer fixtures the server checks. jsdom through Vite SSR with a fetch stub (v2-dom-harness).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const h = require('./v2-genui-helpers.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const reply = (spec) => h.sse({ type: 'meta', model: 'm' }, { type: 'delta', text: 'A question.' }, { type: 'ui', uiId: 'ui_q', v: 1, spec, fallback: 'x', index: 0 }, { type: 'done', model: 'm' });
const thanks = () => h.sse({ type: 'meta', model: 'm' }, { type: 'delta', text: 'Thanks.' }, { type: 'done', model: 'm' });
const answers = (d) => h.chatPosts(d).filter((r) => r.body && r.body.uiAnswer);
async function withCard(spec, fn, chat) {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: chat || ((b, n) => (n === 1 ? reply(spec) : thanks())) }) }, async (d) => {
    await h.mountChat(d);
    await h.sendText(d, 'ask me');
    await fn(d, await h.until(d, () => h.card(d, 'q'), 'the card'));
  });
}
const radio = (c, label) => [...c.querySelectorAll('label')].find((l) => l.textContent.startsWith(label)).querySelector('input');
const sendOf = (c) => [...c.querySelectorAll('button.bg-brand')];
const sent = async (d, name) => {
  const f = h.answerFixture(name);
  await h.until(d, () => answers(d).length === 1, 'the answer');
  assert.deepEqual(answers(d)[0].body.uiAnswer, { uiId: 'ui_q', ...f.answer }, `the same answer as the fixture ${name}`);
};

test('recommended: shown first with the word, in the order of the card for the rest; the answer carries the option\'s own id', async () => {
  const spec = { v: 1, nodes: [{ type: 'choices', id: 'pick', mode: 'single', options: [{ id: 'a', label: 'Tea' }, { id: 'b', label: 'Coffee' }, { id: 'c', label: 'Water', recommended: true }] }] };
  await withCard(spec, async (d, c) => {
    assert.deepEqual([...c.querySelectorAll('button[aria-pressed]')].map((b) => b.textContent), ['WaterRecommended', 'Tea', 'Coffee']);
    assert.equal(c.querySelectorAll('button.bg-brand').length, 0, 'a tap answers, so there is no Send');
    await d.click(h.buttonText(d, 'q', 'Water'));
    await h.until(d, () => answers(d).length === 1, 'the answer');
    assert.deepEqual(answers(d)[0].body.uiAnswer.value, { selected: ['c'] });
    assert.equal(answers(d)[0].body.message, 'Water', 'the word is not part of the answer');
  });
});

test('something else: the last row opens a named field in place with focus in it; Escape closes it; a blank answer cannot be sent; Enter sends it', async () => {
  const f = h.answerFixture('002-own-words-instead-of-a-pick');
  await withCard(f.spec, async (d, c) => {
    const row = h.buttonText(d, 'q', 'Something else…') || [...c.querySelectorAll('[data-genui-other]')][0];
    assert.equal([...c.querySelectorAll('fieldset > *')].pop(), row, 'the last row');
    await d.click(row);
    const field = c.querySelector('input');
    assert.ok(field, 'the field');
    assert.equal(d.w.document.activeElement, field, 'focus is in it');
    assert.equal(field.getAttribute('aria-label'), 'Your own answer: Which edition?');
    assert.equal(field.maxLength, 200);
    assert.equal(answers(d).length, 0, 'opening it answers nothing');
    const go = () => h.buttonText(d, 'q', 'Send');
    assert.equal(go().disabled, true, 'nothing to send yet');
    assert.equal(/bg-brand/.test(go().className), false, 'one answer: not the accent Send');
    await d.setValue(field, '   ');
    assert.equal(go().disabled, true, 'spaces are no answer');
    await d.act(async () => { field.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    assert.equal(c.querySelectorAll('input').length, 0, 'Escape closes it');
    assert.equal(d.w.document.activeElement, c.querySelector('[data-genui-other]'), 'and focus is back on the row');
    await d.click(c.querySelector('[data-genui-other]'));
    await d.setValue(c.querySelector('input'), ' A poster ');
    await d.act(async () => { c.querySelector('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
    await sent(d, '002-own-words-instead-of-a-pick');
    assert.equal(answers(d)[0].body.message, 'A poster');
    await h.until(d, () => h.statusOf(d, 'q') === 'You picked A poster', 'the folded line');
    await h.unfold(d, 'q');
    assert.equal(h.lockedOpen(d, 'q'), true);
    assert.equal(c.querySelector('[data-genui-other]').textContent, 'Your own answer: Which edition?A poster', 'their words as text, no leftover field');
    assert.equal(c.querySelectorAll('input').length, 0);
    assert.equal(h.buttonText(d, 'q', 'Send'), undefined);
  });
});

test('several questions: radios that only mark, one accent Send that waits for every answer, one message for all of them', async () => {
  const f = h.answerFixture('004-three-questions-one-message');
  await withCard(f.spec, async (d, c) => {
    assert.equal(sendOf(c).length, 1, 'one Send, in the accent colour');
    assert.equal(sendOf(c)[0].textContent, 'Send to the shop');
    assert.equal(sendOf(c)[0].disabled, true);
    const count = () => c.querySelector('[data-genui-count]').textContent;
    assert.equal(count(), '0 of 3 answered');
    assert.deepEqual([...c.querySelectorAll('input[type="radio"]')].map((x) => x.name).filter((x, i, a) => a.indexOf(x) === i).length, 2, 'one radio group per question');
    await d.click(radio(c, 'Digital')); await d.click(radio(c, 'Print'));
    assert.equal(radio(c, 'Digital').checked, false);
    assert.equal(radio(c, 'Print').checked, true);
    assert.equal(answers(d).length, 0, 'a pick sends nothing by itself');
    await d.click(c.querySelectorAll('[data-genui-other] input')[1]);
    assert.equal(count(), '1 of 3 answered', 'an open but blank own answer does not count');
    await d.setValue(c.querySelector('input[data-slot="input"]'), '75 copies');
    await d.click(radio(c, 'Heavier cover')); await d.click(radio(c, 'Folded in half'));
    assert.equal(count(), '3 of 3 answered');
    await d.click(sendOf(c)[0]);
    await sent(d, '004-three-questions-one-message');
    assert.equal(answers(d)[0].body.message, 'Print\n75 copies\nHeavier cover, Folded in half', 'their answers alone, one line per question');
    await h.until(d, () => h.statusOf(d, 'q') === 'You picked Print · 75 copies · Heavier cover · Folded in half', 'the folded line');
    assert.equal(d.w.document.activeElement, h.foldOf(d, 'q'));
    await h.unfold(d, 'q');
    assert.equal(h.lockedOpen(d, 'q'), true);
    assert.equal(radio(c, 'Print').checked, true);
    assert.equal(c.querySelectorAll('[data-genui-count]').length, 0, 'nothing left to send');
  });
});

test('a question that reads like an answer never ends up in the person\'s own message, now or in a later turn', async () => {
  const f = h.answerFixture('006-a-question-that-reads-like-an-answer');
  await withCard(f.spec, async (d, c) => {
    await d.click(radio(c, 'Small')); await d.click(radio(c, 'Gloss'));
    await d.click(sendOf(c)[0]);
    await sent(d, '006-a-question-that-reads-like-an-answer');
    assert.equal(answers(d)[0].body.message, 'Small\nGloss');
    await h.until(d, () => h.statusOf(d, 'q').startsWith('You picked'), 'the folded line');
    await h.sendText(d, 'and now?');
    await h.until(d, () => h.chatPosts(d).length === 3, 'the next turn');
    const mine = h.chatPosts(d)[2].body.history.filter((e) => e.role === 'user').map((e) => e.content);
    assert.ok(mine.includes('Small\nGloss'), JSON.stringify(mine));
    assert.equal(mine.some((x) => x.includes('delete')), false, 'the question is not replayed as the person\'s words');
  });
});

test('several questions: a refused send keeps every pick and the typed text; a second try goes through', async () => {
  const f = h.answerFixture('004-three-questions-one-message');
  await withCard(f.spec, async (d, c) => {
    await d.click(radio(c, 'Print')); await d.click(c.querySelectorAll('[data-genui-other] input')[1]);
    await d.setValue(c.querySelector('input[data-slot="input"]'), '75 copies');
    await d.click(radio(c, 'Heavier cover'));
    await d.click(sendOf(c)[0]);
    await h.until(d, () => h.errorOf(d, 'q'), 'the error');
    assert.equal(radio(c, 'Print').checked, true);
    assert.equal(c.querySelector('input[data-slot="input"]').value, '75 copies');
    await d.click(sendOf(c)[0]);
    await h.until(d, () => h.statusOf(d, 'q').startsWith('You picked Print'), 'the second try');
  }, (b, n) => (n === 1 ? reply(f.spec) : n === 2 ? h.json({ error: 'boom' }, 500) : thanks()));
});

test('a saved answer to several questions, and a damaged one, come back without a crash', async () => {
  const f = h.answerFixture('004-three-questions-one-message');
  const saved = (value) => [{ role: 'user', content: 'ask' }, { role: 'assistant', content: 'Q', model: 'm', ui: { v: 1, uiId: 'ui_q', spec: f.spec, fallback: 'x' } }, { role: 'user', content: 'x', uiAnswer: { uiId: 'ui_q', nodeId: 'edition', event: 'choices', value } }, { role: 'assistant', content: 'ok', model: 'm' }];
  for (const [value, line] of [[f.answer.value, 'You picked Print · 75 copies · Heavier cover · Folded in half'], [{ edition: null, copies: { selected: 'c50' }, extras: { selected: [7, 'fold'], other: 9 } }, 'You picked Folded in half']]) {
    await withDom(server, { hash: '#/chat/c1', handler: h.world({ saved: saved(value), chat: thanks }) }, async (d) => {
      await h.mountChat(d);
      await h.until(d, () => h.statusOf(d, 'q'), 'the folded card');
      assert.equal(h.statusOf(d, 'q'), line);
    });
  }
});
