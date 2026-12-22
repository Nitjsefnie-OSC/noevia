'use strict';
// Generative UI in chat, W3 (plan agents/plans/2026-12-01-web-generative-ui-in-chat.md §4.5, §5, §10 "Replay"): a saved chat shows each card
// again with how it was answered (from the user turn that answered it), an unanswered last card stays answerable, a card in a stored
// Regenerate answer comes back with it, a corrupt stored spec shows its fallback, an old chat with no card renders the same with the switch
// on or off, a merge keeps `ui` and `uiAnswer`, the spec is saved only while the switch is on, and the model reads a card as its text.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const h = require('./v2-genui-helpers.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const ask = { role: 'user', content: 'Which layout?' };
const withCard = (kind, extra = {}) => ({ role: 'assistant', content: 'Pick one.', model: 'm', ui: h.savedUi(kind), ...extra });
const answered = { role: 'user', content: 'Picked: Spill to RAM', uiAnswer: { uiId: 'ui_choices', nodeId: 'pick', event: 'choice', value: { selected: ['b'] } } };
const after = { role: 'assistant', content: 'Spill it is.', model: 'm' };
const noChat = () => h.json({ error: 'not in this test' }, 500);
/** A module of the client, or null when this build has none (fail-before reads that as an assertion, not a crash). */
const load = (d, p) => d.ssr(p).catch(() => null);

test('an answered card comes back answered and locked after a reload, from the user turn that answered it', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ saved: [ask, withCard('choices'), answered, after], chat: noChat }) }, async (d) => {
    await h.mountChat(d);
    await h.until(d, () => h.card(d, 'choices'), 'the saved card');
    assert.equal(h.statusOf(d, 'choices'), 'You picked Spill to RAM');
    assert.notEqual(d.w.document.activeElement, h.foldOf(d, 'choices'), 'a reload never moves focus to the card');
    await h.unfold(d, 'choices');
    assert.equal(h.lockedOpen(d, 'choices'), true);
    assert.equal(h.buttonText(d, 'choices', 'Spill to RAM').getAttribute('aria-pressed'), 'true');
    assert.equal(d.qa('[data-chat-announcer]')[0].textContent, '', 'a loaded card is not announced');
    assert.equal(h.chatPosts(d).length, 0);
  });
});

test('an unanswered card on the last reply stays answerable after a reload; one with a turn after it reads "Not answered"', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ saved: [ask, withCard('choices')], chat: noChat }) }, async (d) => {
    await h.mountChat(d);
    await h.until(d, () => h.card(d, 'choices'), 'the saved card');
    assert.equal(h.buttonsOf(d, 'choices').filter((b) => b.disabled).length, 0, 'open');
    assert.equal(h.statusOf(d, 'choices'), '');
  });
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ saved: [ask, withCard('choices'), { role: 'user', content: 'Something else' }, after], chat: noChat }) }, async (d) => {
    await h.mountChat(d);
    await h.until(d, () => h.statusOf(d, 'choices') === 'Not answered', 'the stale card');
    await h.unfold(d, 'choices');
    assert.equal(h.lockedOpen(d, 'choices'), true);
  });
});

test('a card kept in a stored Regenerate answer comes back when that answer is shown', async () => {
  const user = { ...ask, answers: [{ content: 'Pick one.', senderLabel: 'm', ui: h.savedUi('choices') }, { content: 'Plain answer.', senderLabel: 'm' }], answer: 1 };
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ saved: [user, { role: 'assistant', content: 'Plain answer.', model: 'm' }], chat: noChat }) }, async (d) => {
    await h.mountChat(d);
    await h.until(d, () => d.text().includes('Plain answer.'), 'the shown answer');
    assert.equal(d.qa('[data-genui]').length, 0, 'the shown answer has no card');
    await d.click(d.qa('button[aria-label="Previous answer"]')[0]);
    await h.until(d, () => h.card(d, 'choices'), 'the card of the stored answer');
    assert.equal(h.buttonsOf(d, 'choices').filter((b) => b.disabled).length, 0, 'it is the last reply again, so it can be answered');
  });
});

test('a corrupt stored spec shows the fallback text, never a broken card', async () => {
  const corrupt = { role: 'assistant', content: 'Pick one.', model: 'm', ui: { v: 1, uiId: 'ui_choices', spec: { v: 1, nodes: [{ type: 'choices', id: 'pick', mode: 'single', options: [{ id: 'a', label: '<b>x</b>' }] }] }, fallback: h.FALLBACK.choices } };
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ saved: [ask, corrupt], chat: noChat }) }, async (d) => {
    await h.mountChat(d);
    const fb = await h.until(d, () => d.qa('[data-genui="fallback"]')[0], 'the fallback');
    assert.equal(fb.textContent, h.FALLBACK.choices);
    assert.equal(d.qa('[data-genui="ui_choices"]').length, 0);
  });
});

test('a chat saved while the switch was off (no spec) shows its card as text with the switch on', async () => {
  const textOnly = { role: 'assistant', content: 'Pick one.', model: 'm', ui: { v: 1, uiId: 'ui_choices', fallback: h.FALLBACK.choices } };
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ saved: [ask, textOnly], chat: noChat }) }, async (d) => {
    await h.mountChat(d);
    const fb = await h.until(d, () => d.qa('[data-genui="fallback"]')[0], 'the fallback');
    assert.equal(fb.textContent, h.FALLBACK.choices);
  });
});

test('an old chat with no card renders byte-identical with the switch on and off', async () => {
  const old = [ask, { role: 'assistant', content: 'A **plain** answer.', model: 'm' }, { role: 'user', content: 'Thanks' }, after];
  const html = async (flag) => {
    let out = '';
    await withDom(server, { hash: '#/chat/c1', handler: h.world({ flag, saved: old, chat: noChat }) }, async (d) => {
      await h.mountChat(d);
      await h.until(d, () => d.text().includes('Spill it is.'), 'the old chat');
      await d.settle(150);
      out = d.qa('[data-role]').map((n) => n.outerHTML).join('\n');
    });
    return out;
  };
  const on = await html(true);
  const off = await html(false);
  assert.ok(on.length > 0);
  assert.equal(on, off);
});

test('pure: entries keep ui and uiAnswer through a save and a load; the spec is saved only with the switch on', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: noChat }) }, async (d) => {
    const g = await load(d, '/src/shared/genui-answer.ts');
    assert.ok(g && typeof g.withUiAnswers === 'function' && typeof g.setGenUiSwitch === 'function', 'the genui-answer module');
    const tv = await d.ssr('/src/shared/transcript-variants.ts');
    const msgs = [ask, withCard('choices'), answered, after].map((e, i) => tv.messageFromEntry(e, `m${i}`));
    assert.deepEqual(msgs[1].ui, h.savedUi('choices'));
    assert.deepEqual(msgs[2].uiAnswer, answered.uiAnswer);
    const paired = g.withUiAnswers(msgs);
    assert.deepEqual(paired[1].uiAnswered, answered.uiAnswer, 'withUiAnswers pairs the card with its answering turn');
    assert.equal(paired[0], msgs[0], 'messages without a card keep their identity');
    g.setGenUiSwitch(true);
    const on = tv.entriesFor(msgs);
    assert.deepEqual(on[1].ui, h.savedUi('choices'));
    assert.deepEqual(on[2].uiAnswer, answered.uiAnswer);
    g.setGenUiSwitch(false);
    const off = tv.entriesFor(msgs);
    assert.deepEqual(off[1].ui, { v: 1, uiId: 'ui_choices', fallback: h.FALLBACK.choices }, 'switch off: the card is kept as its text');
    assert.equal(tv.entriesFor([tv.messageFromEntry({ role: 'user', content: 'x', ui: h.savedUi('choices') }, 'u')])[0].ui, undefined, 'a user turn never carries a card');
    assert.equal(tv.messageFromEntry({ role: 'assistant', content: 'x', ui: { uiId: 'not-a-card-id', fallback: 'x' } }, 'a').ui, undefined, 'a malformed card id is dropped');
    assert.equal(tv.messageFromEntry({ role: 'user', content: 'x', uiAnswer: { uiId: 'ui_x', nodeId: 'n', event: 'approve', value: {} } }, 'u').uiAnswer, undefined, 'an unknown answer event is dropped');
  });
});

test('pure: mergeTranscripts keeps ui and uiAnswer; modelHistory adds the render_ui note after the reply', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: noChat }) }, async (d) => {
    const { mergeTranscripts } = await d.ssr('/src/shared/transcript-merge.ts');
    const theirs = [ask, withCard('choices'), answered, after];
    const ours = [ask, withCard('choices')];
    const merged = mergeTranscripts(theirs, ours);
    assert.deepEqual(merged[1].ui, h.savedUi('choices'));
    assert.deepEqual(merged[2].uiAnswer, answered.uiAnswer);
    const forked = mergeTranscripts([ask, withCard('choices'), answered], [ask, withCard('choices'), { role: 'user', content: 'Other' }]);
    assert.ok(forked.some((e) => e.uiAnswer), 'a merge of two tabs keeps the answer turn');
    assert.ok(forked.every((e) => e.role !== 'assistant' || !e.content.startsWith('Pick') || e.ui), 'and the card');
    const { modelHistory } = await d.ssr('/src/shared/applied-writes.ts');
    const tv = await d.ssr('/src/shared/transcript-variants.ts');
    const hist = modelHistory(theirs.map((e, i) => tv.messageFromEntry(e, `m${i}`)));
    assert.deepEqual(hist.map((e) => e.role), ['user', 'assistant', 'tool', 'user', 'assistant']);
    assert.deepEqual(hist[2], { role: 'tool', name: 'render_ui', content: h.FALLBACK.choices });
  });
});

test('#342 with the switch off, an old card with no fallback and no reply text says it is unavailable, not that it failed', async () => {
  const bare = { role: 'assistant', content: '', model: 'm', ui: { v: 1, uiId: 'ui_choices', spec: h.SPECS.choices } };
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ flag: false, saved: [ask, bare], chat: noChat }) }, async (d) => {
    await h.mountChat(d);
    const fb = await h.until(d, () => d.qa('[data-genui="fallback"]')[0], 'the plain line for the card');
    assert.equal(fb.textContent, 'This interactive component is not available here.');
    assert.equal(d.qa('[data-genui="ui_choices"]').length, 0, 'no card');
  });
});
