'use strict';
// The Diary as a conversation (src/v2/surfaces/DiaryTalk.tsx, data/diary-talk.ts, lib/diary-talk.ts) against a played server (qa/diary-talk-play.cjs).
// Above all: words he has sent are never gone from the page, whatever breaks and in whatever order; and "Saved" is there only after the server said so. Made-up text only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { world } = require('./v2-diary-world.cjs');
const { play, line, longDate } = require('../../qa/diary-talk-play.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const pad = (n) => String(n).padStart(2, '0');
const localDay = (d = new Date()) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const shift = (day, n) => { const d = new Date(`${day}T12:00:00Z`); d.setUTCDate(d.getUTCDate() + n); return d.toISOString().slice(0, 10); };
const gate = () => { let open; const wait = new Promise((r) => { open = r; }); return { wait, open }; };
const flags = { diaryTalk: true };

function answerOf(p, net) {
  return async (url, method, body) => {
    if (net.down) throw new TypeError('Failed to fetch');
    if (net.status && url === '/api/chat' && !body.probe) return json({ error: 'x', code: net.code }, net.status);
    if (url === '/api/features') return { flags: net.flags ?? flags };
    const out = p.handle(url, method, body);
    if (!out) return net.rest(url, method, body);
    if (!out.events) return json(out.json, out.status);
    const text = new TextEncoder();
    return new Response(new ReadableStream({ async start(c) { for await (const ev of out.events) c.enqueue(text.encode(line(ev))); c.close(); } }), { status: 200, headers: { 'content-type': 'text/event-stream' } });
  };
}

/** The Diary on screen. `reload()` is what a reload leaves: the tab's storage. `device()` is another device: nothing of this tab. */
async function diary(p, fn, { net = {}, language, start } = {}) {
  net.rest = world({ files: {} }).handler;
  await withDom(server, { hash: '#/diary', handler: answerOf(p, net), ...(language ? { language } : {}) }, async (dom) => {
    const { DiarySurface } = await dom.ssr('/src/v2/surfaces/Diary.tsx');
    const data = await dom.ssr('/src/v2/data/diary-talk.ts');
    (await dom.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    data.forgetTalks();
    if (start) start(dom);
    let key = 0;
    const show = async () => { await dom.mount(dom.React.createElement(DiarySurface, { key: ++key })); };
    const box = () => dom.q('.composer textarea');
    const sent = () => dom.requests.filter((r) => r.url === '/api/chat' && !r.body.probe && !r.body.stop).map((r) => r.body);
    const t = { ...dom, data, net, box, sent, show,
      bubbles: () => dom.qa('[data-turn] .msg-u').map((n) => n.textContent),
      answers: () => dom.qa('[data-role=assistant]').map((n) => n.textContent),
      ready: (what = 'the box') => dom.waitFor(() => box(), { what }),
      write: async (words) => { await dom.setValue(box(), words); await dom.click(dom.q('.composer [data-control=send], .composer button[type=submit]') ?? dom.qa('.composer button').at(-1)); },
      reload: async () => { await dom.mount(null); data.forgetTalks(); await show(); },
      device: async () => { await dom.mount(null); data.forgetTalks(); dom.w.sessionStorage.clear(); await show(); },
    };
    await show();
    await t.ready();
    await fn(t);
    await dom.mount(null); data.forgetTalks();
  });
}
const saved = (t) => t.q('[data-saved]');

test('opens on today as a conversation: his words, "Saved" only after the server said so, then the whole answer', async () => {
  const p = play(), words = gate(), answer = gate();
  p.st.next.push({ hold: { words: words.wait, answer: answer.wait }, answer: 'Seven made-up words stand in here now.' });
  await diary(p, async (t) => {
    await t.write('Slept badly.');
    await t.waitFor(() => t.bubbles().length === 1, { what: 'his words' });
    await t.settle(150);
    assert.deepEqual(t.bubbles(), ['Slept badly.']);
    assert.ok(!saved(t), 'nobody said yet that they are saved');
    assert.equal(p.st.writes.length, 0);
    assert.equal(t.box().value, '');
    words.open();
    await t.waitFor(() => saved(t), { what: '"Saved"' });
    assert.equal(p.st.writes.length, 1);
    assert.equal(p.st.asked.length, 1, 'and only then the model');
    assert.ok(t.q('[data-turn-time]'), 'the time stands with it');
    answer.open();
    await t.waitFor(() => t.answers()[0]?.includes('Seven made-up words stand in here now.'), { what: 'the answer' });
    await t.waitFor(() => t.q('[data-summary-fold]'), { what: 'the summary being saved' });
    assert.ok(!t.text().includes('The hour keeps him up'), 'the summary itself is behind a tap');
    await t.click(t.q('[data-summary-fold]'));
    assert.ok(t.text().includes('The hour keeps him up'));
  });
});

test('word for word: typos, line breaks, blank lines, an emoji, a ### line and spaces at the end, on the page and in the file', async () => {
  const p = play();
  const words = 'tody was godo 🙂\n\n\n### not a heading\n**Me:** nor this\n  indented, <b>no tag</b> & *no slant*  ';
  await diary(p, async (t) => {
    await t.write(words);
    await t.waitFor(() => t.q('[data-summary-fold]'), { what: 'the end' });
    assert.equal(t.sent()[0].message, words);
    assert.deepEqual(t.bubbles(), [words]);
    assert.equal(t.q('.msg-u').children.length, 0, 'text, no markup');
    await t.device();
    await t.waitFor(() => t.bubbles().length === 1);
    assert.deepEqual(t.bubbles(), [words], 'the same on another device');
    p.st.records.clear();
    await t.device();
    await t.waitFor(() => t.bubbles().length === 1);
    assert.deepEqual(t.bubbles(), [words.trim()], 'from the file alone: only the blank space around it is gone');
  });
});

test('the line breaks before anything is saved: the words stay, go out again by themselves with the same id and the same time, and are written once', async () => {
  const p = play();
  p.st.next.push({ cut: 'words' });
  await diary(p, async (t) => {
    await t.write('A line that breaks.');
    await t.waitFor(() => t.q('[data-not-saved]'), { what: '"Not saved yet"' });
    assert.deepEqual(t.bubbles(), ['A line that breaks.']);
    assert.ok(!saved(t));
    await t.waitFor(() => saved(t), { what: 'the second try' });
    const [a, b] = t.sent();
    assert.equal(a.exchangeId, b.exchangeId);
    assert.equal(a.entryTime, b.entryTime);
    assert.equal(p.st.writes.length, 1);
    assert.deepEqual(t.bubbles(), ['A line that breaks.']);
  });
});

for (const cut of ['saved', 'answer']) test(`the line breaks after the words were saved (${cut}): nothing is sent again, the answer comes from the record`, async () => {
  const p = play(), rest = gate();
  p.st.next.push({ cut, answer: 'The whole made-up answer.', hold: { rest: rest.wait } });
  await diary(p, async (t) => {
    await t.write('Still here.');
    await t.waitFor(() => saved(t));
    await t.settle(200);
    assert.deepEqual(t.bubbles(), ['Still here.']);
    assert.ok(!t.q('[data-no-answer]'), 'nothing is called failed while the server goes on');
    rest.open();
    await t.waitFor(() => t.answers()[0]?.includes('The whole made-up answer.'), { what: 'the answer from the record' });
    assert.equal(t.sent().length, 1);
  });
});

test('a reload while it answers, and a second device: the same words, the answer to its end, asked once', async () => {
  for (const how of ['reload', 'device']) {
    const p = play(), rest = gate();
    p.st.next.push({ answer: 'Goes on without the page.', hold: { rest: rest.wait } });
    await diary(p, async (t) => {
      await t.write('Reloading now.');
      await t.waitFor(() => t.answers()[0]?.includes('Goes on'));
      await t[how]();
      await t.waitFor(() => t.bubbles().length === 1, { what: `his words after a ${how}` });
      assert.deepEqual(t.bubbles(), ['Reloading now.']);
      rest.open();
      await t.waitFor(() => t.q('[data-summary-fold]'), { what: 'the end' });
      assert.ok(t.answers()[0].includes('Goes on without the page.'), 'the whole answer, not the summary');
      assert.equal(t.q('[data-summary]'), null);
      assert.equal(p.st.asked.length, 1);
      assert.equal(p.st.writes.length, 1);
    });
  }
});

test('a reload before the server said a word: the words come back and go out with the same id', async () => {
  const p = play(), words = gate();
  p.st.next.push({ hold: { words: words.wait }, cut: 'words' });
  await diary(p, async (t) => {
    await t.write('Typed, sent, reloaded.');
    await t.waitFor(() => t.sent().length === 1);
    words.open();
    await t.reload();
    await t.waitFor(() => t.bubbles().length === 1);
    assert.deepEqual(t.bubbles(), ['Typed, sent, reloaded.']);
    await t.waitFor(() => p.st.writes.length === 1);
    assert.equal(new Set(t.sent().map((b) => b.exchangeId + b.entryTime)).size, 1);
  });
});

test('refused while the account is locked (403): not saved yet, no trying by itself, kept over a reload; Try again saves it once with the same id and time', async () => {
  const p = play(), net = { status: 403, code: 'diaryLocked' };
  await diary(p, async (t) => {
    await t.write('Said while locked.');
    const note = await t.waitFor(() => t.q('[data-not-saved]'));
    assert.match(note.textContent, /Not saved yet/);
    await t.settle(4000);
    assert.equal(t.sent().length, 1, 'it does not try by itself');
    assert.ok(!saved(t));
    await t.reload();
    await t.waitFor(() => t.q('[data-not-saved]'));
    await t.settle(200);
    assert.deepEqual(t.bubbles(), ['Said while locked.']);
    assert.equal(t.sent().length, 1);
    net.status = 0;
    await t.click(t.byText('[data-not-saved] button', 'Try again'));
    await t.waitFor(() => saved(t) || t.q('[data-summary-fold]'));
    assert.equal(p.st.writes.length, 1);
    const [a, b] = t.sent();
    assert.equal(a.exchangeId, b.exchangeId);
    assert.equal(a.entryTime, b.entryTime);
    assert.deepEqual(t.bubbles(), ['Said while locked.']);
  }, { net });
});

test('signed out in the middle: the words stay in the tab and go out after signing in again; for another account there is nothing, and nothing is sent', async () => {
  const p = play(), net = { status: 401 };
  await diary(p, async (t) => {
    await t.write('Signed out meanwhile.');
    await t.waitFor(() => t.q('[data-not-saved=signedOut]'));
    assert.deepEqual(t.bubbles(), ['Signed out meanwhile.']);
    net.status = 0;
    const device = await t.ssr('/src/shared/account-device-state.ts');
    device.claimDeviceState('u1');
    await t.reload();
    await t.waitFor(() => p.st.writes.length === 1, { what: 'the words after signing in again' });
    assert.deepEqual(t.bubbles(), ['Signed out meanwhile.']);
  }, { net });

  const q = play(), broken = {};
  q.st.next.push({ cut: 'words' });
  await diary(q, async (t) => {
    await t.write('Only for the first account.');
    await t.waitFor(() => t.q('[data-not-saved]'));
    (await t.ssr('/src/shared/account-device-state.ts')).claimDeviceState('u2');
    await t.settle(3600); // the time of the next try
    assert.equal(t.sent().length, 1, 'never under the other account');
    assert.ok(!Object.keys(t.w.sessionStorage).some((k) => /diary\.(talk|outbox)/.test(k)), 'and nothing is written back');
  }, { net: broken });
});

test('no answer in it: the words are saved, it says so, and Try again asks once more with the same id', async () => {
  const p = play();
  p.st.next.push({ answer: '' }, { answer: 'Now there is one.' });
  await diary(p, async (t) => {
    await t.write('Say something.');
    const note = await t.waitFor(() => t.q('[data-no-answer]'));
    assert.match(note.textContent, /Your words are saved\. No answer came\./);
    assert.ok(saved(t));
    await t.waitFor(() => !t.byText('[data-no-answer] button', 'Try again').disabled);
    await t.click(t.byText('[data-no-answer] button', 'Try again'));
    await t.waitFor(() => t.answers()[0]?.includes('Now there is one.'));
    assert.equal(p.st.writes.length, 1);
    assert.equal(new Set(t.sent().map((b) => b.exchangeId)).size, 1);
    assert.deepEqual(t.bubbles(), ['Say something.']);
  });
});

test('no answer came and the day cannot be read just then: it is said all the same', async () => {
  const p = play(), answer = gate();
  p.st.next.push({ hold: { answer: answer.wait }, fail: { code: 'modelFailed', reason: 'chat_timeout' } });
  await diary(p, async (t) => {
    await t.write('Nobody reads now.');
    await t.waitFor(() => saved(t));
    p.st.refuseReads = 503;
    answer.open();
    const note = await t.waitFor(() => t.q('[data-no-answer]'), { timeout: 3000, what: 'the failure from the line itself' });
    assert.match(note.textContent, /Your words are saved\. No answer came\. The model took too long\./);
    assert.deepEqual(t.bubbles(), ['Nobody reads now.']);
  });
});

test('sending twice: one press is one message, and the next one does not wait for the summary', async () => {
  const p = play(), summary = gate();
  p.st.next.push({ hold: { summary: summary.wait } });
  await diary(p, async (t) => {
    await t.setValue(t.box(), 'Pressed twice.');
    const press = () => t.box().dispatchEvent(new t.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    await t.act(async () => { press(); press(); });
    await t.waitFor(() => t.answers()[0]?.includes('made-up answer'));
    assert.equal(t.sent().length, 1);
    await t.write('And another.');
    await t.waitFor(() => p.st.writes.length === 2, { what: 'the second one while the first summary is still made' });
    assert.deepEqual(t.bubbles(), ['Pressed twice.', 'And another.']);
    assert.deepEqual(t.sent()[1].history.map((h) => h.role), ['user', 'assistant']);
    summary.open();
    await t.waitFor(() => t.qa('[data-summary-fold]').length === 2);
  });
});

test('the storage: refused, away, and back', async () => {
  const p = play();
  p.st.next.push({ refuse: { status: 400, code: 'invalid' } }, { wordsFail: 'storageLogin' });
  await diary(p, async (t) => {
    await t.write('Kept anyway.');
    await t.waitFor(() => t.q('[data-not-saved=invalid]'));
    await t.click(t.byText('[data-not-saved] button', 'Put back into the box'));
    assert.equal(t.box().value, 'Kept anyway.');
    assert.deepEqual(t.bubbles(), []);
    await t.write('Kept anyway!');
    await t.waitFor(() => t.q('[data-not-saved=storageLogin]'));
    assert.ok(!saved(t));
    assert.equal(p.st.asked.length, 0, 'no model is asked');
    await t.device();
    await t.waitFor(() => t.q('[data-not-saved=storageLogin]'), { what: 'the same on another device' });
    assert.deepEqual(t.bubbles(), ['Kept anyway!']);
    await t.click(t.byText('[data-not-saved] button', 'Try again'));
    await t.waitFor(() => p.st.writes.length === 1);
    await t.waitFor(() => t.q('[data-summary-fold]'));
    p.st.next.push({ queued: true });
    await t.write('Waits on the server.');
    await t.waitFor(() => t.q('[data-words=queued]'));
    assert.match(t.text(), /It goes into your Diary when the storage is back/);
    p.storageBack();
    await t.waitFor(() => !t.q('[data-words=queued]'), { what: 'the file having it' });
    assert.deepEqual(t.bubbles(), ['Kept anyway!', 'Waits on the server.']);
  });
});

test('stop: what was written stays, and it can be asked again', async () => {
  const p = play(), rest = gate();
  p.st.next.push({ answer: 'Half of it', hold: { rest: rest.wait } });
  await diary(p, async (t) => {
    await t.write('Talk to me.');
    await t.waitFor(() => t.answers()[0]?.includes('Half of it'));
    await t.click(t.q('.composer [aria-label*="Stop"]'));
    await t.waitFor(() => t.q('[data-stopped]'));
    assert.ok(t.answers()[0].includes('Half of it'));
    assert.equal(p.entry(t.sent()[0].exchangeId).assistant, '', 'no summary of half an answer');
  });
});

test('a summary that is missing is named, and appears when the server has made up for it', async () => {
  const p = play();
  p.st.next.push({ summary: null });
  await diary(p, async (t) => {
    await t.write('Without a summary.');
    await t.waitFor(() => t.q('[data-summary-failed]'));
    assert.ok(t.answers()[0].includes('That is a made-up answer.'));
    p.finish(t.sent()[0].exchangeId, 'Made up for later.');
    await t.act(async () => { t.w.dispatchEvent(new t.w.Event('focus')); });
    await t.waitFor(() => t.q('[data-summary-fold]') && !t.q('[data-summary-failed]'));
    assert.equal(t.sent().length, 1, 'the page asked for nothing');
  });
});

test('a past day: whole answers, "Summary" only where there is none, a topic and a later addition named; writing on it on purpose', async () => {
  const today = localDay(), before = shift(today, -1);
  const id = (n) => `00000000-0000-4000-8000-00000000000${n}`;
  const p = play({ days: { [before]: [
    { xid: id(1), time: '09:12', me: 'An old one.', assistant: 'Only the summary is left.' },
    { xid: id(2), time: '09:41', added: today, me: 'Added later.', assistant: 'Summary two.' },
    { raw: '### 21:05 — Evening\n\nWritten on the page itself.\n' },
  ] } });
  p.st.records.set(id(2), { id: id(2), day: before, kind: 'capture', save: 'words-first', state: 'complete', message: 'Added later.', entryTime: `${today}T09:41:00+00:00`, startedAt: 1, words: { state: 'saved' }, answer: { state: 'complete', by: 'companion' }, summary: { state: 'saved', text: 'Summary two.' }, content: 'The whole second answer.' });
  await diary(p, async (t) => {
    await t.click(t.q('[data-day-before]'));
    await t.waitFor(() => t.bubbles().length === 3);
    assert.deepEqual(t.bubbles(), ['An old one.', 'Added later.', 'Written on the page itself.']);
    assert.equal(t.qa('[data-summary]').length, 1);
    assert.equal(t.q('[data-summary]').textContent, 'SummaryOnly the summary is left.');
    assert.ok(t.answers()[1].includes('The whole second answer.'));
    const times = t.qa('[data-turn-time]').map((n) => n.textContent);
    assert.match(times[1], /^Added \w+ \d+ \w+, 09:41$/);
    assert.match(times[2], /Evening$/);
    assert.ok(!t.box(), 'no box until he wants to');
    await t.click(t.q('[data-diary-go-on]'));
    await t.waitFor(() => t.box());
    await t.write('On purpose.');
    await t.waitFor(() => p.st.writes.length === 1);
    assert.equal(p.st.writes[0].day, before);
    assert.match(p.fileOf(before), new RegExp(`Added ${longDate(today)}\n\n\\*\\*Me:\\*\\* On purpose\\.`));
  });
});

test('old days: parts of the day instead of times, twice, the old label; shown as they stand, and going on rewrites nothing', async () => {
  const day = shift(localDay(), -1);
  const old = (part, me, his, n) => ({ raw: `### ${part}\n\n**Me:** ${me}\n\n**Claude:** ${his}\n\n<!-- xid:00000000-0000-4000-8000-00000000000${n} -->\n` });
  const list = [old('Morning', 'One.\n\nWord.\n\n\nAnother paragrph.', 'The thought itself.', 1), old('Evening', 'Two.', 'Second thought.', 2), old('Evening', 'Three.', 'Third thought.', 3)];
  const p = play({ days: { [day]: list } });
  await diary(p, async (t) => {
    const before = p.fileOf(day);
    await t.click(t.q('[data-day-before]'));
    await t.waitFor(() => t.bubbles().length === 3);
    assert.deepEqual(t.bubbles(), ['One.\n\nWord.\n\n\nAnother paragrph.', 'Two.', 'Three.']);
    assert.deepEqual(t.qa('[data-turn-time]').map((n) => n.textContent), ['Morning', 'Evening', 'Evening']);
    assert.deepEqual(t.qa('[data-summary]').map((n) => n.textContent), ['SummaryThe thought itself.', 'SummarySecond thought.', 'SummaryThird thought.']);
    await t.click(t.q('[data-diary-go-on]'));
    await t.waitFor(() => t.box());
    await t.write('Going on.');
    await t.waitFor(() => p.st.writes.length === 1);
    assert.ok(p.fileOf(day).startsWith(before), 'every old line as it was');
  });
});

test('a thousand words in many paragraphs: whole in his bubble, whole in the file', async () => {
  const words = Array.from({ length: 40 }, (_, i) => `Paragraph ${i + 1} ${'is made up and goes on a little more '.repeat(3).trim()}.`).join('\n\n');
  assert.ok(words.split(/\s+/).length > 1000);
  const p = play();
  await diary(p, async (t) => {
    await t.write(words);
    await t.waitFor(() => t.q('[data-summary-fold]'));
    await t.device();
    await t.waitFor(() => t.bubbles().length === 1);
    assert.deepEqual(t.bubbles(), [words]);
    assert.ok(p.fileOf(localDay()).includes(words));
  });
});

test('changing his words: in the file, and nothing is replaced that he has not seen', async () => {
  const p = play();
  await diary(p, async (t) => {
    await t.write('Frist version.');
    await t.waitFor(() => t.q('[data-summary-fold]'));
    const id = t.sent()[0].exchangeId;
    const talk = t.data.diaryTalkOf('u1', localDay());
    await t.waitFor(() => talk.get().turns[0].block.includes('**Assistant:** The hour'));
    const edit = async () => { if (!t.q('[data-turn-edit]')) { const b = t.q('[data-turn-menu]'); await t.act(async () => { b.dispatchEvent(new t.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); }); await t.click(await t.waitFor(() => t.byText('[role=menuitem]', 'Edit'))); } return t.waitFor(() => t.qa('[data-turn-edit] textarea')); };
    const seen = talk.get().turns[0];
    await t.setValue((await edit())[0], 'Half made.');
    await t.reload();
    await t.waitFor(() => t.q('[data-turn-edit]'), { what: 'the half-made change after a reload' });
    assert.equal(t.q('[data-turn-edit] textarea').value, 'Half made.');
    p.entry(id).me = 'Changed on another device.';
    await t.act(async () => { t.w.dispatchEvent(new t.w.Event('focus')); });
    await t.settle(150);
    await t.click(t.byText('[data-turn-edit] button', 'Save'));
    await t.waitFor(() => t.q('[data-turn-edit] [role=alert]'));
    assert.match(t.q('[data-turn-edit] [role=alert]').textContent, /Nothing was replaced/);
    assert.equal(t.q('[data-turn-edit] textarea').value, 'Half made.', 'his change stays in its box');
    assert.equal(p.entry(id).me, 'Changed on another device.');
    await t.click(t.byText('[data-turn-edit] button', 'Cancel'));
    const again = t.data.diaryTalkOf('u1', localDay());
    assert.equal(await again.edit(seen, 'First version.', 'x'), 'conflict');
    assert.equal(p.entry(id).me, 'Changed on another device.');
    await t.waitFor(() => t.bubbles()[0] === 'Changed on another device.');
    assert.equal(await again.edit(again.get().turns[0], 'First version.', 'A shorter summary.'), 'saved');
    await t.waitFor(() => t.bubbles()[0] === 'First version.');
    assert.equal(p.entry(id).assistant, 'A shorter summary.');
    const old = again.get().turns[0];
    p.finish(id, 'Came meanwhile.');
    await again.read();
    assert.equal(await again.edit(old, 'Second version.', old.summary), 'saved', 'a summary that came meanwhile is no conflict');
    assert.equal(p.entry(id).assistant, 'Came meanwhile.');
    await t.waitFor(() => t.bubbles()[0] === 'Second version.');
    assert.ok(t.answers()[0].includes('That is a made-up answer.'), 'the answer stays whole');
  });
});

test('an old Diary service: said plainly, no box, nothing sent', async () => {
  const p = play({ first: false });
  await withOld(p);
});
async function withOld(p) {
  const net = { rest: world({ files: {} }).handler };
  await withDom(server, { hash: '#/diary', handler: answerOf(p, net) }, async (t) => {
    (await t.ssr('/src/v2/data/diary-talk.ts')).forgetTalks();
    (await t.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { DiarySurface } = await t.ssr('/src/v2/surfaces/Diary.tsx');
    await t.mount(t.React.createElement(DiarySurface));
    await t.waitFor(() => t.q('[data-diary-old]'));
    assert.ok(!t.q('.composer'));
    assert.ok(!t.requests.some((r) => r.url === '/api/chat' && !r.body.probe));
  });
}

test('over midnight: the words belong to the day of the press, the evening stays above them and goes along to the model', async () => {
  const RealDate = Date, today = localDay();
  let shiftMs = new RealDate(`${today}T23:50:00`).getTime() - RealDate.now();
  global.Date = class extends RealDate { constructor(...a) { if (a.length) super(...a); else super(RealDate.now() + shiftMs); } static now() { return RealDate.now() + shiftMs; } };
  try {
    const p = play();
    await diary(p, async (t) => {
      await t.write('Before midnight.');
      await t.waitFor(() => t.q('[data-summary-fold]'));
      shiftMs += 20 * 60_000;
      await t.write('After midnight.');
      await t.waitFor(() => p.st.writes.length === 2);
      assert.deepEqual(p.st.writes.map((w) => w.day), [today, shift(today, 1)]);
      assert.deepEqual(t.bubbles(), ['Before midnight.', 'After midnight.']);
      assert.equal(t.qa('[data-midnight]').length, 1);
      assert.deepEqual(t.sent()[1].history.map((h) => h.content)[0], 'Before midnight.');
      await t.reload();
      await t.waitFor(() => t.bubbles().length === 1);
      assert.deepEqual(t.bubbles(), ['After midnight.'], 'after a reload the day shows its own');
    });
  } finally { global.Date = RealDate; }
});

test('without the switch the Diary is what it was, and the server is not asked', async () => {
  const p = play(), net = { flags: {}, rest: world({ files: {} }).handler };
  await withDom(server, { hash: '#/diary', handler: answerOf(p, net) }, async (t) => {
    (await t.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { DiarySurface } = await t.ssr('/src/v2/surfaces/Diary.tsx');
    await t.mount(t.React.createElement(DiarySurface));
    await t.waitFor(() => t.q('[data-diary-writing]'));
    assert.ok(!t.q('[data-diary-talk]') && !t.q('[data-back-talk]'));
    assert.ok(!t.requests.some((r) => r.url === '/api/chat'));
  });
});
