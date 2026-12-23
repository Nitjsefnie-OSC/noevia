'use strict';
// Generative UI in chat, W2 (plan agents/plans/2026-12-01-web-generative-ui-in-chat.md §3, §6–§8, §10 "Render" and "Approval separation"):
// with the `generativeUi` switch on, each v1 card is drawn with its roles and names, every control can be reached, a card never takes focus
// and is announced in one line, an answer is sent once, a failed send unlocks the card, an invalid card or the switch off shows the plain
// fallback text, and a confirm card is never a tool approval. jsdom through Vite SSR with a fetch stub (v2-dom-harness).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const h = require('./v2-genui-helpers.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const reply = (...cards) => () => h.sse({ type: 'meta', model: 'm' }, { type: 'delta', text: 'Here you go.' }, ...cards, { type: 'done', model: 'm' });
async function cardFor(d, kind) {
  await h.mountChat(d);
  await h.sendText(d, `show ${kind}`);
  return h.until(d, () => h.card(d, kind), `the ${kind} card`);
}
/** Controls a keyboard reaches with Tab inside `root`, in order. jsdom has no Tab key: each must be focusable and take focus. */
function tabStops(d, root) {
  const stops = [...root.querySelectorAll('button, input, select, textarea, [tabindex]')].filter((el) => el.tabIndex >= 0 && !el.disabled);
  for (const el of stops) { el.focus(); assert.equal(d.w.document.activeElement, el, `${el.outerHTML.slice(0, 80)} takes focus`); }
  return stops;
}

test('choices: a fieldset named by its prompt, one aria-pressed button per option at 48 px, model text with dir="auto"; Tab reaches every option', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('choices')) }) }, async (d) => {
    const c = await cardFor(d, 'choices');
    assert.equal(c.querySelectorAll('fieldset legend').length, 1);
    assert.equal(c.querySelector('fieldset legend').textContent, 'Which layout first?');
    const opts = [...c.querySelectorAll('button[aria-pressed]')];
    assert.deepEqual(opts.map((b) => b.getAttribute('aria-pressed')), ['false', 'false', 'false']);
    assert.ok(opts.every((b) => /\bmin-h-12\b/.test(b.className)), 'each option is at least 48 px tall');
    assert.equal(c.querySelectorAll('[dir="auto"]').length >= 4, true, 'the prompt and labels keep their own direction');
    assert.equal(tabStops(d, c).length, 3);
    assert.equal(c.querySelectorAll('[data-genui-status]').length, 0, 'an unanswered card says nothing about an answer');
    assert.equal(c.textContent.includes('Preview'), false, 'no Preview badge with the switch on');
  });
});

test('confirm: neutral card with the fixed header and footer, the question names the section, yes and no as two plain 48 px rows', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('confirm')) }) }, async (d) => {
    const c = await cardFor(d, 'confirm');
    const sec = c.querySelectorAll('section[data-testid="genui-confirm"]');
    assert.equal(sec.length, 1);
    assert.equal(d.w.document.getElementById(sec[0].getAttribute('aria-labelledby')).textContent, 'Shall I restart the worker?');
    assert.match(sec[0].textContent, /^Question from the assistant/);
    assert.match(sec[0].textContent, /Answering doesn't give the assistant permission to do anything\.$/);
    const btns = [...sec[0].querySelectorAll('button')];
    assert.deepEqual(btns.map((b) => b.textContent), ['Go ahead', 'Not now']);
    assert.ok(btns.every((b) => /\bmin-h-12\b/.test(b.className) && !/\bbg-(?:field|brand|primary)\b/.test(b.className)), 'rows, never filled buttons like an approval has');
    assert.equal(/Approve|Allow|Deny/.test(c.textContent), false);
    assert.equal(c.querySelectorAll('[data-testid^="tool-approval"]').length, 0);
    assert.ok(c.closest('[data-role="assistant"]'), 'drawn inside the reply');
    assert.equal(tabStops(d, c).length, 2);
  });
});

test('form: labelled inputs with autocomplete off, the fixed secret note, required marked, inline errors; Tab reaches every field and Submit', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('form')) }) }, async (d) => {
    const c = await cardFor(d, 'form');
    const form = c.querySelectorAll('form');
    assert.equal(form.length, 1);
    assert.equal(form[0].getAttribute('autocomplete'), 'off');
    assert.match(c.textContent, /Don't enter passwords or keys here\./);
    for (const el of c.querySelectorAll('input:not([type="checkbox"]), textarea, select')) {
      assert.equal(el.getAttribute('autocomplete'), 'off', `${el.id} autocomplete`);
      assert.equal(c.querySelectorAll(`label[for="${el.id}"]`).length, 1, `${el.id} has a label`);
    }
    assert.equal(c.querySelectorAll('[aria-required="true"]').length, 1);
    assert.equal(tabStops(d, c).length, 7, 'six fields and Submit');
    await d.click(h.buttonText(d, 'form', 'Start run'));
    await d.settle(50);
    assert.equal(c.querySelectorAll('[role="alert"]').length, 1, 'the empty required field says so');
    assert.equal(c.querySelectorAll('[aria-invalid="true"]').length, 1);
    assert.equal(h.chatPosts(d).length, 1, 'an invalid form sends nothing');
  });
});

test('table, chart, key-value and progress: named regions, a chart with a text summary and a Show as table toggle, a <dl> that stacks, aria-current and a motion-safe spinner', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('table')) }) }, async (d) => {
    const c = await cardFor(d, 'table');
    const region = c.querySelectorAll('[role="region"][tabindex="0"]');
    assert.equal(region.length, 1);
    assert.equal(region[0].getAttribute('aria-label'), 'GPU memory');
    assert.equal(c.querySelector('caption').textContent, 'GPU memory');
    assert.equal(c.querySelectorAll('th[scope="col"]').length, 2);
    assert.equal(c.querySelectorAll('a').length, 0, 'an address in a cell stays inert text');
    assert.match(c.textContent, /See https:\/\/example\.com\/x/);
  });
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('chart')) }) }, async (d) => {
    const c = await cardFor(d, 'chart');
    const img = c.querySelectorAll('svg[role="img"]');
    assert.equal(img.length, 1);
    assert.match(img[0].getAttribute('aria-label'), /Bar chart of tok\/s by Quant: 2 points/);
    const toggle = h.buttonText(d, 'chart', 'Show as table');
    assert.ok(toggle, 'a Show as table button');
    assert.equal(toggle.getAttribute('aria-expanded'), 'false');
    assert.ok(/\bh-11\b/.test(toggle.className), '44 px');
    await d.click(toggle);
    assert.equal(h.buttonText(d, 'chart', 'Hide table').getAttribute('aria-expanded'), 'true');
    const rows = [...c.querySelectorAll('table tbody tr')].map((r) => r.textContent);
    assert.deepEqual(rows, ['Q831 tok/s', 'Q452 tok/s']);
  });
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('keyvalue')) }) }, async (d) => {
    const c = await cardFor(d, 'keyvalue');
    const dl = c.querySelectorAll('dl');
    assert.equal(dl.length, 1);
    assert.match(dl[0].className, /\bgrid-cols-1\b/, 'one column on a phone');
    assert.match(dl[0].className, /\bsm:grid-cols-label-value\b/, 'two columns from the small breakpoint');
    assert.deepEqual([...c.querySelectorAll('dt')].map((x) => x.textContent), ['Name', 'State']);
  });
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('progress')) }) }, async (d) => {
    const c = await cardFor(d, 'progress');
    assert.equal(c.querySelectorAll('ol > li').length, 3);
    assert.equal(c.querySelectorAll('li[aria-current="step"]').length, 1);
    const spin = c.querySelectorAll('.motion-safe\\:animate-spin');
    assert.equal(spin.length, 1, 'the spinner turns only under motion-safe');
    assert.equal(c.querySelectorAll('.animate-spin').length, 0, 'never a spinner that ignores reduced motion');
  });
});

test('a new card never takes focus; the chat announcer says one line', async () => {
  const live = h.liveStream();
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: () => live.response() }) }, async (d) => {
    await h.mountChat(d);
    await h.sendText(d, 'ask me');
    const box = d.qa('textarea[aria-label="Message"]')[0];
    box.focus();
    live.push({ type: 'meta', model: 'm' });
    live.push({ type: 'delta', text: 'One question.' });
    live.push(h.uiEvent('choices'));
    await h.until(d, () => h.card(d, 'choices'), 'the card');
    assert.equal(d.w.document.activeElement, box, 'the composer keeps focus');
    const say = d.qa('[data-chat-announcer]');
    assert.equal(say.length, 1);
    assert.equal(say[0].getAttribute('aria-live'), 'polite');
    assert.equal(say[0].textContent, 'The assistant added a question');
    assert.equal(h.card(d, 'choices').contains(d.w.document.activeElement), false);
    live.push({ type: 'done', model: 'm' }); live.end();
    await d.settle(100);
    assert.equal(d.w.document.activeElement, box, 'still the composer once the reply ends');
    assert.equal(say[0].textContent, 'The assistant added a question', 'said once, not repeated');
  });
});

test('one-shot: a double click sends one answer; a failed send unlocks the card with "Could not send. Try again." and focus stays on the button', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? reply(h.uiEvent('choices'))() : h.json({ error: 'boom' }, 500)) }) }, async (d) => {
    await cardFor(d, 'choices');
    const b = h.buttonText(d, 'choices', 'Spill to RAM');
    b.focus();
    // A double click: both clicks land before any answer comes back.
    await d.act(async () => { for (let i = 0; i < 2; i++) b.dispatchEvent(new d.w.MouseEvent('click', { bubbles: true, cancelable: true })); });
    await h.until(d, () => h.errorOf(d, 'choices'), 'the send error');
    const answers = h.chatPosts(d).filter((r) => r.body && r.body.uiAnswer);
    assert.equal(answers.length, 1, 'one answer for two clicks');
    assert.equal(h.errorOf(d, 'choices'), 'Could not send. Try again.');
    assert.equal(h.buttonsOf(d, 'choices').filter((x) => x.disabled).length, 0, 'unlocked again');
    assert.equal(d.w.document.activeElement, h.buttonText(d, 'choices', 'Spill to RAM'), 'focus stays on the control that sent it');
    assert.equal(d.qa('[data-role="user"]').length, 1, 'the failed answer left no user turn behind');
    await d.click(h.buttonText(d, 'choices', 'Compaction'));
    await h.until(d, () => h.chatPosts(d).filter((r) => r.body && r.body.uiAnswer).length === 2, 'a second try after the failure');
  });
});

test('the fallback text shows for an invalid card and with the switch off: plain text, pre-wrapped, never markdown', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('bad')) }) }, async (d) => {
    await h.mountChat(d);
    await h.sendText(d, 'bad');
    const fb = await h.until(d, () => d.qa('[data-genui="fallback"]')[0], 'the fallback for an invalid card');
    assert.equal(fb.textContent, 'Plain **text** for a refused card');
    assert.match(fb.className, /\bwhitespace-pre-wrap\b/);
    assert.equal(fb.querySelectorAll('strong, img').length, 0);
    assert.equal(d.qa('[data-genui="ui_bad"]').length, 0);
  });
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ flag: false, chat: reply(h.uiEvent('choices')) }) }, async (d) => {
    await h.mountChat(d);
    await h.sendText(d, 'off');
    const fb = await h.until(d, () => d.qa('[data-genui="fallback"]')[0], 'the fallback with the switch off');
    assert.equal(fb.textContent, h.FALLBACK.choices);
    assert.equal(d.qa('[data-genui="ui_choices"]').length, 0, 'no card');
    assert.equal(d.qa('[data-chat-announcer]')[0].textContent, '', 'nothing announced');
  });
});

test('untrusted: the card carries the note "Written after the assistant read outside content"', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('confirm', { untrusted: true })) }) }, async (d) => {
    const c = await cardFor(d, 'confirm');
    assert.equal(c.querySelectorAll('[data-genui-untrusted]').length, 1);
    assert.equal(c.querySelector('[data-genui-untrusted]').textContent, 'Written after the assistant read outside content');
  });
});

const TOOL = { type: 'tool_pending', index: 0, id: 'ap1', name: 'files_write', args: '{"path":"Notes/a.md"}', target: 'Notes/a.md' };

test('confirm vs tool approval in one reply: each works on its own; a "yes" never posts to /api/tool-approvals', async () => {
  const live = h.liveStream();
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? live.response() : h.sse({ type: 'delta', text: 'Thanks.' }, { type: 'done', model: 'm' })) }) }, async (d) => {
    await h.mountChat(d);
    await h.sendText(d, 'restart it');
    live.push({ type: 'meta', model: 'm' }); live.push(TOOL); live.push({ ...h.uiEvent('confirm'), index: 1 });
    await h.until(d, () => h.card(d, 'confirm') && d.byText('button', 'Approve'), 'the card and the approval card');
    assert.equal(h.buttonsOf(d, 'confirm').every((b) => b.disabled), true, 'the card waits while its reply is still open');
    const note = () => h.card(d, 'confirm').querySelector('[data-genui-note]');
    assert.equal(note().textContent, "Answer the approval first. Answering doesn't give the assistant permission to do anything.", 'and says why, and still that answering allows nothing');
    assert.equal(note().getAttribute('role'), 'status', 'a screen reader hears it');
    assert.match(d.qa('[data-chat-announcer]')[0].textContent, /The assistant added a question\. Answer the approval first\./);
    assert.equal(h.card(d, 'confirm').contains(d.byText('button', 'Approve')), false, 'the approval buttons are not part of the card');
    await d.click(d.byText('button', 'Approve'));
    await h.until(d, () => h.approvalPosts(d).length === 1, 'the approval post');
    assert.equal(h.approvalPosts(d)[0].body.decision, 'approve');
    assert.equal(h.statusOf(d, 'confirm'), '', 'approving the tool answers nothing on the card');
    live.push({ type: 'tool_result', index: 0, name: 'files_write', applied: true, text: 'Saved.' }); live.push({ type: 'done', model: 'm' }); live.end();
    await h.until(d, () => !h.buttonText(d, 'confirm', 'Go ahead').disabled, 'the card open once the reply ends');
    assert.equal(note().textContent, "Answering doesn't give the assistant permission to do anything.", 'the normal line is back');
    await d.click(h.buttonText(d, 'confirm', 'Go ahead'));
    await h.until(d, () => h.chatPosts(d).length === 2, 'the answer');
    assert.deepEqual(h.chatPosts(d)[1].body.uiAnswer, { uiId: 'ui_confirm', nodeId: 'ask', event: 'yes', value: {} });
    assert.equal(h.approvalPosts(d).length, 1, 'the card answer made no approval post');
  });
});

test('Stop declines the tool card but leaves the confirm card answerable', async () => {
  const live = h.liveStream();
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: (b, n) => (n === 1 ? live.response() : h.sse({ type: 'delta', text: 'Thanks.' }, { type: 'done', model: 'm' })) }) }, async (d) => {
    await h.mountChat(d);
    await h.sendText(d, 'restart it');
    live.push({ type: 'meta', model: 'm' }); live.push(TOOL); live.push({ ...h.uiEvent('confirm'), index: 1 });
    await h.until(d, () => h.card(d, 'confirm') && d.byText('button', 'Approve'), 'the card and the approval card');
    await d.click(d.qa('button[aria-label="Stop generating"]')[0]);
    await h.until(d, () => h.approvalPosts(d).length === 1, 'the deny Stop sends');
    assert.equal(h.approvalPosts(d)[0].body.decision, 'deny');
    await h.until(d, () => h.buttonText(d, 'confirm', 'Not now') && !h.buttonText(d, 'confirm', 'Not now').disabled, 'the card answerable after Stop');
    await d.click(h.buttonText(d, 'confirm', 'Not now'));
    await h.until(d, () => h.chatPosts(d).length === 2, 'the answer after Stop');
    assert.equal(h.chatPosts(d)[1].body.uiAnswer.event, 'no');
    assert.equal(h.approvalPosts(d).length, 1, 'only the deny Stop sent');
    live.end();
  });
});

test('one frame per card: no part of any card brings a surface, field or raised box of its own', async () => {
  for (const kind of ['choices', 'multi', 'confirm', 'form', 'table', 'chart', 'keyvalue', 'progress']) {
    await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent(kind)) }) }, async (d) => {
      const c = await cardFor(d, kind);
      if (kind === 'chart') await d.click(h.buttonText(d, 'chart', 'Show as table'));
      assert.equal(c.querySelectorAll('.bg-surface').length, 1, `${kind}: one surface`);
      const boxes = [...c.querySelectorAll('.bg-elevated, .bg-field, .bg-selected')].filter((e) => !e.matches('button, input, select, textarea'));
      assert.deepEqual(boxes.map((e) => e.outerHTML.slice(0, 90)), [], `${kind}: no box inside it`);
      assert.equal(c.querySelectorAll('[class*="warning"], [class*="amber"]').length, 0, `${kind}: never the approval's colour`);
    });
  }
});

test('Send is in the accent colour only where several answers share it: multi choices and a form with several fields, never single choices or a confirm', async () => {
  for (const [kind, n] of [['choices', 0], ['confirm', 0], ['multi', 1], ['form', 1]]) {
    await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent(kind)) }) }, async (d) => {
      const c = await cardFor(d, kind);
      assert.equal(c.querySelectorAll('button.bg-brand').length, n, kind);
    });
  }
});

test('an answered card that also shows data stays open too, with its answer on the line', async () => {
  const spec = { v: 1, nodes: [...h.SPECS.table.nodes, ...h.SPECS.choices.nodes] };
  const q = h.SPECS.choices.nodes.find((n) => n.type === 'choices');
  const answer = { uiId: 'ui_mixed', nodeId: q.id, event: 'choice', value: { selected: [q.options[0].id] } };
  const saved = [{ role: 'user', content: 'Which?' }, { role: 'assistant', content: 'Look.', model: 'm', ui: { v: 1, uiId: 'ui_mixed', spec, fallback: 'x' } }, { role: 'user', content: 'Picked', uiAnswer: answer }, { role: 'assistant', content: 'Fine.', model: 'm' }];
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ saved, chat: () => h.json({ error: 'no' }, 500) }) }, async (d) => {
    await h.mountChat(d);
    await h.until(d, () => /You picked/.test(h.statusOf(d, 'mixed')), 'the answered card');
    assert.equal(h.foldOf(d, 'mixed').getAttribute('aria-expanded'), 'true');
    assert.equal(h.card(d, 'mixed').querySelectorAll('table').length, 1, 'the table is still shown');
  });
});

test('a card with a question and data that was never answered stays open, so moving on does not take the data away; the line folds it', async () => {
  const spec = { v: 1, nodes: [...h.SPECS.table.nodes, ...h.SPECS.choices.nodes] };
  const saved = [{ role: 'user', content: 'Which?' }, { role: 'assistant', content: 'Look.', model: 'm', ui: { v: 1, uiId: 'ui_mixed', spec, fallback: 'x' } }, { role: 'user', content: 'Later' }, { role: 'assistant', content: 'Fine.', model: 'm' }];
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ saved, chat: () => h.json({ error: 'no' }, 500) }) }, async (d) => {
    await h.mountChat(d);
    await h.until(d, () => h.statusOf(d, 'mixed') === 'Not answered', 'the stale card');
    assert.equal(h.foldOf(d, 'mixed').getAttribute('aria-expanded'), 'true');
    assert.equal(h.card(d, 'mixed').querySelectorAll('table').length, 1, 'the table is still shown');
    await d.click(h.foldOf(d, 'mixed'));
    assert.equal(h.card(d, 'mixed').querySelectorAll('table').length, 0, 'folded on tap');
  });
});

test('a choices card beside an open approval says why it waits, and stops saying it once the reply ends; a card that only streams says nothing', async () => {
  const live = h.liveStream();
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: () => live.response() }) }, async (d) => {
    await h.mountChat(d);
    await h.sendText(d, 'ask me');
    live.push({ type: 'meta', model: 'm' }); live.push(h.uiEvent('choices'));
    await h.until(d, () => h.card(d, 'choices'), 'the card');
    const note = () => h.card(d, 'choices').querySelector('[data-genui-note]');
    assert.equal(note().textContent, '', 'only streaming: nothing to answer first');
    live.push({ ...TOOL, index: 1 });
    await h.until(d, () => note().textContent === 'Answer the approval first.', 'the reason');
    await d.click(d.byText('button', 'Approve'));
    live.push({ type: 'tool_result', index: 1, name: 'files_write', applied: true, text: 'Saved.' }); live.push({ type: 'done', model: 'm' }); live.end();
    await h.until(d, () => !h.buttonText(d, 'choices', 'Compaction').disabled, 'the card open');
    assert.equal(note().textContent, '');
  });
});

test('diagram: one picture named by its boxes, the arrows in words for a screen reader, nothing to press and no fallback text', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('diagram')) }) }, async (d) => {
    const c = await cardFor(d, 'diagram');
    const svg = c.querySelectorAll('svg[role="img"]');
    assert.equal(svg.length, 1);
    assert.match(svg[0].getAttribute('aria-label'), /3 steps: Browser, Web server, Model/);
    assert.deepEqual([...c.querySelectorAll('ul.sr-only li')].map((l) => l.textContent), ['Browser → Web server', 'Web server → Model: question', 'Model → Browser']);
    assert.equal(c.querySelectorAll('button, a, foreignObject, image, use, script').length, 0);
  });
});

test('checklist: ticks stay on this device, are never sent, come back after a reload, and the card never reads "Not answered"', async () => {
  let kept;
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('checklist')) }) }, async (d) => {
    const c = await cardFor(d, 'checklist');
    const boxes = () => [...h.card(d, 'checklist').querySelectorAll('input[type="checkbox"]')];
    assert.deepEqual(boxes().map((b) => b.checked), [true, false]);
    await d.click(boxes()[1]);
    assert.deepEqual(boxes().map((b) => b.checked), [true, true]);
    kept = d.w.localStorage.getItem('noevia.v2.card-ticks');
    assert.deepEqual(JSON.parse(kept), [['ui_checklist:0', '11']], 'the card id and one digit per row, no words');
    await h.sendText(d, 'thanks');
    await h.until(d, () => d.requests.filter((r) => r.url === '/api/chat').length === 2, 'the next message');
    assert.equal(c.querySelectorAll('[data-genui-status], [data-genui-fold]').length, 0);
    await d.click(boxes()[0]);
    assert.deepEqual(boxes().map((b) => b.checked), [false, true], 'an older list can still be ticked');
    assert.equal(d.requests.some((r) => JSON.stringify(r.body ?? '').includes('uiAnswer"')), false, 'nothing was sent as an answer');
  });
});

test('a card that only shows something never reads "Not answered" once another message follows', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: h.world({ chat: reply(h.uiEvent('chart')) }) }, async (d) => {
    await cardFor(d, 'chart');
    await h.sendText(d, 'thanks');
    await h.until(d, () => d.requests.filter((r) => r.url === '/api/chat').length === 2, 'the next message');
    assert.equal(h.card(d, 'chart').querySelectorAll('[data-genui-status], [data-genui-fold]').length, 0);
  });
});
