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

function answerOf(p, net) {
  return async (url, method, body) => {
    if (net.down) throw new TypeError('Failed to fetch');
    if (net.status && url === '/api/chat' && !body.probe) return json({ error: 'x', code: net.code }, net.status);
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
    const sent = () => dom.requests.filter((r) => r.url === '/api/chat' && !r.body.probe && !r.body.stop && !r.body.read).map((r) => r.body);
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
    assert.deepEqual(t.bubbles(), [words], 'from the file alone, to the last space');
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
    await t.waitFor(() => p.st.writes.length === 1 && t.q('[data-words=saved]'), { what: 'the second try' });
    const [a, b] = t.sent();
    assert.equal(a.exchangeId, b.exchangeId);
    assert.equal(a.entryTime, b.entryTime);
    assert.equal(p.st.writes.length, 1);
    assert.deepEqual(t.bubbles(), ['A line that breaks.']);
  });
});

for (const cut of ['saved', 'answer']) test(`the line breaks after the words were saved (${cut}): the page listens again, and nothing is written or asked twice`, async () => {
  const p = play(), rest = gate();
  p.st.next.push({ cut, answer: 'The whole made-up answer.', hold: { rest: rest.wait } });
  let cried = 0;
  await diary(p, async (t) => {
    const eye = new t.w.MutationObserver(() => { if (t.q('[data-not-saved]')) cried += 1; }); eye.observe(t.w.document.body, { childList: true, subtree: true });
    await t.write('Still here.');
    await t.waitFor(() => saved(t));
    await t.settle(200);
    assert.deepEqual(t.bubbles(), ['Still here.']);
    assert.ok(!t.q('[data-no-answer]'), 'nothing is called failed while the server goes on');
    rest.open();
    await t.waitFor(() => t.answers()[0]?.includes('The whole made-up answer.'), { what: 'the rest of the answer' });
    eye.disconnect(); assert.equal(cried, 0, 'never, not even for a moment, called not saved');
    assert.equal(p.st.writes.length, 1); assert.equal(p.st.asked.length, 1);
    assert.equal(new Set(t.sent().map((b) => b.exchangeId + b.entryTime)).size, 1);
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

for (const reload of [false, true]) test(`the session ends in the middle, in the real order; the same account comes back ${reload ? 'after a reload' : 'without a reload'}: the words go out with the same id and time, what was typed is there`, async () => {
  const p = play(), net = {}, y = yest();
  await diary(p, async (t) => {
    const device = await t.ssr('/src/shared/account-device-state.ts');
    device.claimDeviceState('u1');
    t.w.sessionStorage.setItem(`noevia.v2.diary.talk:u1:${y}`, 'Half typed.');
    t.w.sessionStorage.setItem('noevia.v2.diary.draft:u1:2026-11-20', 'x');
    t.w.addEventListener('noevia:unauthorized', () => device.clearDeviceState({ keepDiary: true }), { once: true });
    net.status = 401;
    await t.write('Signed out meanwhile.');
    const note = await t.waitFor(() => t.q('[data-not-saved=signedOut]'));
    assert.match(note.textContent, /wait in this tab.*same account/);
    assert.deepEqual(t.bubbles(), ['Signed out meanwhile.']);
    assert.equal(t.w.sessionStorage.getItem('noevia.v2.diary.draft:u1:2026-11-20'), 'x', 'and so does an unsaved page');
    assert.ok(!JSON.stringify({ ...t.w.localStorage }).includes('Signed out'), 'never in localStorage');
    await t.write('Not taken.');
    assert.equal(t.box().value, 'Not taken.', 'a talk whose session is over takes no words');
    await t.setValue(t.box(), '');
    await t.settle(3500); assert.equal(t.sent().length, 1, 'nothing goes out while nobody is signed in');
    await t.mount(null); if (reload) t.data.forgetTalks();
    net.status = 0; device.claimDeviceState('u1'); await t.show(); await t.ready();
    await t.waitFor(() => p.st.writes.length === 1);
    assert.deepEqual(t.bubbles(), ['Signed out meanwhile.']);
    assert.equal(new Set(t.sent().map((b) => b.exchangeId + b.entryTime)).size, 1);
    assert.ok(t.q(`[data-waiting="${y}"]`), 'and the half-typed words of another day are named');
    await t.waitFor(() => !t.q('.composer .stop')); await t.write('After signing in.');
    await t.waitFor(() => p.st.writes.length === 2);
  }, { net });
});

test('for another account there is nothing, and nothing is sent', async () => {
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
    await t.waitFor(() => t.answers()[0]?.includes('It has two parts.') && !t.q('.composer .stop'));
    assert.equal(t.sent().length, 1);
    await t.write('And another.');
    await t.waitFor(() => p.st.writes.length === 2, { what: 'the second one while the first summary is still made' });
    assert.deepEqual(t.bubbles(), ['Pressed twice.', 'And another.']);
    assert.ok(t.sent().every((b) => !('history' in b) && !('sessionId' in b)), 'the talk before is the server\'s to add');
    assert.deepEqual(p.st.asked[1].history, ['Pressed twice.']);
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
    await t.act(async () => { t.w.dispatchEvent(new t.w.Event('focus')); });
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

for (const why of ['serviceTooOld', 'off']) test(`the server says no (${why}): the Diary as it was, nothing sent; only a service that is too old is mentioned`, async () => {
  const p = play({ first: false, why }), net = { rest: world({ files: {} }).handler };
  await withDom(server, { hash: '#/diary', handler: answerOf(p, net) }, async (t) => {
    (await t.ssr('/src/v2/data/diary-talk.ts')).forgetTalks();
    (await t.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { DiarySurface } = await t.ssr('/src/v2/surfaces/Diary.tsx');
    await t.mount(t.React.createElement(DiarySurface));
    await t.waitFor(() => t.q('[data-diary-writing]'));
    assert.ok(!t.q('[data-diary-talk]') && !t.q('[data-back-talk]'));
    assert.equal(!!t.q('[data-diary-old]'), why === 'serviceTooOld');
    assert.ok(!t.requests.some((r) => r.url === '/api/chat' && !r.body.probe));
  });
});

test('over midnight: the words belong to the day of the press, the evening stays above them', async () => {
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
      await t.reload();
      await t.waitFor(() => t.bubbles().length === 1);
      assert.deepEqual(t.bubbles(), ['After midnight.'], 'after a reload the day shows its own');
    });
  } finally { global.Date = RealDate; }
});

test('nobody can say: the last answer holds, over a reload too, and it is asked again', async () => {
  for (const last of ['on', 'off']) {
    const p = play({ first: last === 'on', why: 'off' }), net = { rest: world({ files: {} }).handler }, base = answerOf(p, net);
    let down = false, asked = 0;
    await withDom(server, { hash: '#/diary', handler: (u, m, b) => { if (u === '/api/chat' && b?.probe) { asked += 1; if (down) return json({ error: 'x' }, 403); } return base(u, m, b); } }, async (t) => {
      const data = await t.ssr('/src/v2/data/diary-talk.ts');
      data.forgetTalks(); (await t.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      const { DiarySurface } = await t.ssr('/src/v2/surfaces/Diary.tsx');
      const here = () => (last === 'on' ? t.q('[data-diary-talk]') : t.q('[data-diary-writing]'));
      await t.mount(t.React.createElement(DiarySurface, { key: 1 })); await t.waitFor(here);
      down = true; await t.mount(null); data.forgetTalks();
      await t.mount(t.React.createElement(DiarySurface, { key: 2 }));
      assert.ok(here(), 'at once'); await t.settle(200); assert.ok(here(), 'and after a 403');
      const n = asked; await t.act(async () => { t.w.dispatchEvent(new t.w.Event('focus')); }); await t.settle(50);
      assert.equal(asked, n + 1);
    });
  }
});

test('the answers cannot be loaded, the file can: his words and the summaries, and that sentence; no "No answer came"', async () => {
  const y = yest(), p = play({ days: { [y]: [{ xid: ID1, time: '09:12', me: 'In the file.', assistant: 'S.' }, { xid: ID1.replace(/1$/, '2'), time: '09:13', me: 'No note.', assistant: '' }] } });
  p.st.refuseRecords = 500;
  await diary(p, async (t) => {
    await t.click(t.q('[data-day-before]')); await t.waitFor(() => t.bubbles().length === 2);
    assert.ok(t.q('[data-answers-missing]'));
    assert.ok(t.q('[data-summary]'));
    assert.ok(!t.q('[data-no-answer]'));
  });
});

for (const status of [403, 429, 503]) test(`the whole day refused (${status}): the newest hundred answers all the same, the older ones neither missing nor called a summary without a word`, async () => {
  const y = yest(), p = play(), id = (n) => `00000000-0000-4000-8000-${pad(n).padStart(12, '0')}`;
  p.st.days[y] = Array.from({ length: 101 }, (_, i) => ({ xid: id(i), time: '09:12', me: `Words ${i}.`, assistant: 'Note.' }));
  for (let i = 0; i < 101; i += 1) p.st.records.set(id(i), { id: id(i), day: y, kind: 'capture', save: 'words-first', state: 'complete', message: `Words ${i}.`, entryTime: `${y}T09:12:00+00:00`, startedAt: i, words: { state: 'saved' }, answer: { state: 'complete', by: 'companion' }, summary: { state: 'saved', text: 'Note.' }, content: `Whole ${i}.` });
  p.st.refuseWhole = status;
  await diary(p, async (t) => {
    await t.click(t.q('[data-day-before]')); await t.waitFor(() => t.bubbles().length === 101 && t.answers()[100]?.includes('Whole 100.'));
    assert.ok(t.q('[data-answers-missing]'));
    assert.equal(t.qa('[data-summary]').length, 1);
    assert.match(t.q('[data-summary]').textContent, /whole answer couldn.t be loaded/);
  });
});

for (const step of [{ wordsFail: 'busy' }, { refuse: { status: 503, code: 'busy' } }]) test(`the Diary is busy for a moment (${Object.keys(step)[0]}): said quietly, and it goes on by itself with the same id and time`, async () => {
  const p = play(); p.st.next.push(step);
  await diary(p, async (t) => {
    await t.write('One moment.');
    const note = await t.waitFor(() => t.q('[data-not-saved=busy]'));
    assert.match(note.textContent, /Just a moment\. Not saved yet/); assert.ok(!note.querySelector('button')); assert.ok(!saved(t));
    await t.waitFor(() => p.st.writes.length === 1);
    assert.deepEqual(t.bubbles(), ['One moment.']);
    assert.equal(new Set(t.sent().map((b) => b.exchangeId + b.entryTime)).size, 1);
  });
});

test('while nothing runs the server is asked rarely, and not at all from a tab nobody sees', async () => {
  const p = play(); p.st.next.push({ summary: null });
  await diary(p, async (t) => {
    await t.write('Without a summary.'); await t.waitFor(() => t.q('[data-summary-failed]')); await t.settle(300);
    const reads = () => t.requests.filter((r) => r.body?.read).length, n = reads();
    const RealTimeout = global.setTimeout, asked = [];
    await t.settle(5000);
    assert.equal(reads(), n, 'not within five seconds');
    global.setTimeout = (run, ms, ...a) => { if (ms >= 10_000) { asked.push(ms); return RealTimeout(() => undefined, 0); } return RealTimeout(run, ms, ...a); };
    try {
      const talk = t.data.diaryTalkOf('u1', localDay());
      for (let i = 0; i < 6; i += 1) await t.act(async () => { await talk.read(); });
      assert.ok(asked.slice(0, 2).every((ms) => ms >= 15_000)); assert.equal(asked.at(-1), 60_000);
      Object.defineProperty(t.w.document, 'visibilityState', { value: 'hidden', configurable: true });
      const before = asked.length; await t.act(async () => { await talk.read(); }); assert.equal(asked.length, before);
    } finally { global.setTimeout = RealTimeout; }
  });
});

test('a day of more than a hundred messages has every whole answer', async () => {
  const y = yest(), p = play(), id = (n) => `00000000-0000-4000-8000-${pad(n).padStart(12, '0')}`;
  p.st.days[y] = Array.from({ length: 120 }, (_, i) => ({ xid: id(i), time: '09:12', me: `Words ${i}.`, assistant: 'Note.' }));
  for (let i = 0; i < 120; i += 1) p.st.records.set(id(i), { id: id(i), day: y, kind: 'capture', save: 'words-first', state: 'complete', message: `Words ${i}.`, entryTime: `${y}T09:12:00+00:00`, startedAt: i, words: { state: 'saved' }, answer: { state: 'complete', by: 'companion' }, summary: { state: 'saved', text: 'Note.' }, content: `Whole ${i}.` });
  await diary(p, async (t) => {
    await t.click(t.q('[data-day-before]')); await t.waitFor(() => t.bubbles().length === 120);
    assert.equal(t.qa('[data-summary]').length, 0);
    assert.ok(t.answers()[0].includes('Whole 0.'));
  });
});

test('words of another day go out on opening, and the day is named until they are safe; what was only typed is named too', async () => {
  const p = play(), y = yest(), z = shift(localDay(), -2), words = gate();
  p.st.next.push({ hold: { words: words.wait } });
  await diary(p, async (t) => {
    await t.waitFor(() => t.q(`[data-waiting="${y}"]`));
    assert.match(t.q(`[data-waiting="${y}"]`).textContent, /are not saved yet/);
    assert.match(t.q(`[data-waiting="${z}"]`).textContent, /unsaved words/);
    words.open();
    await t.waitFor(() => t.q(`[data-waited="${y}"]`), { what: 'that they are saved' });
    assert.equal(p.st.writes[0].day, y);
    assert.equal(t.sent()[0].entryTime, `${y}T21:00:00+00:00`, 'the time of the press');
    await t.click(t.q(`[data-waiting="${z}"] button`));
    await t.waitFor(() => t.box()?.value === 'Half a page.');
  }, { start: (dom) => { dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, JSON.stringify([{ id: '11111111-1111-4111-8111-111111111111', day: y, words: 'Said yesterday.', at: 1, entryTime: `${y}T21:00:00+00:00`, state: 'unsaved', code: 'offline' }])); dom.w.sessionStorage.setItem(`noevia.v2.diary.talk:u1:${z}`, 'Half a page.'); } });
});

test('Try again after he corrected his words: the message as it was sent, asked with the words as they stand now', async () => {
  const p = play(); p.st.next.push({ answer: '' });
  await diary(p, async (t) => {
    await t.write('Frist.'); await t.waitFor(() => t.q('[data-no-answer]')); await t.settle(200);
    const talk = t.data.diaryTalkOf('u1', localDay());
    assert.equal(await talk.edit(talk.get().turns[0], 'First.', ''), 'saved'); await t.settle(200);
    await t.click(t.byText('[data-no-answer] button', 'Try again'));
    await t.waitFor(() => p.st.asked.length === 2);
    assert.equal(t.sent()[1].message, 'Frist.'); assert.equal(p.st.asked[1].words, 'First.');
    assert.deepEqual(t.bubbles(), ['First.']);
  });
});

test('Edit is not offered where it would fail or rewrite an old entry', async () => {
  const y = yest(), p = play({ days: { [y]: [{ raw: '### Morning\n\n**Me:** No id.\n\n**Assistant:** A thought.\n' }, { raw: `### Evening\n\n**Me:** Old.\n\n**Claude:** A thought.\n\n<!-- xid:${ID1} -->\n` }, { xid: ID1.replace(/1$/, '2'), time: '21:00', me: 'New.', assistant: 'S.' }] } });
  await diary(p, async (t) => {
    await t.click(t.q('[data-day-before]')); await t.waitFor(() => t.bubbles().length === 3);
    const offered = [];
    for (const b of t.qa('[data-turn-menu]')) {
      await t.act(async () => { b.dispatchEvent(new t.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
      await t.waitFor(() => t.byText('[role=menuitem]', 'Copy')); offered.push(!!t.byText('[role=menuitem]', 'Edit'));
      await t.act(async () => { t.w.document.activeElement.dispatchEvent(new t.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); }); await t.settle(20);
    }
    assert.deepEqual(offered, [false, false, true]);
  });
});

// The independent review's probes (Dec 26).
const say = (t) => t.text().replace(/\s+/g, ' ');
const yest = () => shift(localDay(), -1);
const ID1 = '00000000-0000-4000-8000-000000000001';
for (const status of [403, 500, 502]) test(`A1 the question "can you?" answered with ${status}`, async () => {
  const p = play(), net = { rest: world({ files: {} }).handler }, base = answerOf(p, net);
  await withDom(server, { hash: '#/diary', handler: (u, m, b) => (u === '/api/chat' && b?.probe ? json({ error: 'locked' }, status) : base(u, m, b)) }, async (t) => {
    (await t.ssr('/src/v2/data/diary-talk.ts')).forgetTalks(); (await t.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { DiarySurface } = await t.ssr('/src/v2/surfaces/Diary.tsx');
    await t.mount(t.React.createElement(DiarySurface)); await t.waitFor(() => t.q('[data-diary-talk]')); await t.settle(300);
    assert.ok(!t.q('[data-diary-old]'), 'SAYS: ' + t.q('[data-diary-old]')?.textContent);
  });
});
test('A2 session ends (as SessionGate does it), same account signs in, no reload: his words', async () => {
  const p = play(), net = {};
  await diary(p, async (t) => {
    const log = [];
    const dev = await t.ssr('/src/shared/account-device-state.ts');
    dev.claimDeviceState('u1');
    t.w.addEventListener('noevia:unauthorized', () => dev.clearDeviceState());
    net.status = 401;
    await t.write('Words at the end of the session.'); await t.settle(200);
    log.push(['after 401', t.q('[data-not-saved]')?.textContent, 'outboxes in tab', Object.keys(t.w.sessionStorage).filter((k) => /outbox/.test(k)).length]);
    net.status = 0; await t.mount(null); dev.claimDeviceState('u1'); await t.show(); await t.ready(); await t.settle(400);
    log.push(['signed in again', t.bubbles(), t.qa('[data-words]').map((n) => n.dataset.words), 'writes', p.st.writes.length]);
    await t.write('A new message after signing in.'); await t.settle(4500);
    log.push(['new message', t.bubbles(), t.qa('[data-words]').map((n) => n.dataset.words), 'box', t.box().value, 'writes', p.st.writes.length, 'kept in tab', Object.values({ ...t.w.sessionStorage }).some((v) => v.includes('A new message'))]);
    await t.reload(); await t.ready(); await t.settle(400);
    log.push(['after a reload', t.bubbles(), 'writes', p.st.writes.length]);
    assert.ok(p.st.writes.some((w) => w.me === 'A new message after signing in.'), 'NEW MESSAGE LOST ' + JSON.stringify(log));
  }, { net });
});
test('A3 words not yet saved on yesterday, then a reload on today', async () => {
  const p = play(), y = yest();
  await diary(p, async (t) => {
    await t.settle(1500);
    assert.ok(p.st.writes.length === 1 || /Said yesterday|not saved/i.test(t.text()), 'NOT SENT, NOT MENTIONED: ' + say(t).slice(0, 250));
  }, { start: (dom) => { dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, JSON.stringify([{ id: '11111111-1111-4111-8111-111111111111', day: y, words: 'Said yesterday.', at: Date.now() - 6e7, entryTime: `${y}T21:00:00+00:00`, state: 'unsaved', code: 'offline' }])); } });
});
test('A3b typed and not sent yesterday, then a reload on today', async () => {
  const p = play(), y = yest();
  await diary(p, async (t) => { await t.settle(300); assert.ok(/nsaved/.test(t.text()) || t.box().value, 'NOT MENTIONED'); }, { start: (dom) => { dom.w.sessionStorage.setItem(`noevia.v2.diary.talk:u1:${y}`, 'Half a page typed yesterday.'); } });
});
test('A4 closing the tab with unsaved words asks first', async () => {
  const p = play(), net = {};
  await diary(p, async (t) => {
    net.down = true; await t.write('Only in this tab.'); await t.waitFor(() => t.q('[data-not-saved]'));
    const ev = new t.w.Event('beforeunload', { cancelable: true }); t.w.dispatchEvent(ev);
    assert.ok(ev.defaultPrevented, 'NO QUESTION: the only copy goes with the tab');
  }, { net });
});
test('A6 an old record that was interrupted', async () => {
  const y = yest(), p = play({ days: { [y]: [{ xid: ID1, time: '09:12', me: 'An old one.', assistant: 'The saved summary.' }] } });
  p.st.records.set(ID1, { id: ID1, day: y, kind: 'capture', state: 'uncertain', message: 'An old one.', startedAt: 1, content: 'The whole old answer.' });
  await diary(p, async (t) => { await t.click(t.q('[data-day-before]')); await t.waitFor(() => t.bubbles().length === 1); await t.settle(200); assert.ok(!/You stopped/.test(t.text()), 'SAYS: ' + t.answers()[0]); });
});
test('A8 his words changed, then Try again for the missing answer', async () => {
  const p = play(); p.st.next.push({ answer: '' }, { answer: 'Now.' });
  await diary(p, async (t) => {
    await t.write('Frist.'); await t.waitFor(() => t.q('[data-no-answer]')); await t.settle(200);
    const talk = t.data.diaryTalkOf('u1', localDay());
    assert.equal(await talk.edit(talk.get().turns[0], 'First.', ''), 'saved'); await t.settle(200);
    await t.click(t.byText('[data-no-answer] button', 'Try again')); await t.settle(1200);
    assert.ok(t.answers()[0].includes('Now.'), 'TRY AGAIN DOES NOTHING: asked ' + p.st.asked.length + ', says ' + t.answers()[0]);
  });
});
test('A9 a line of his that begins with **Novie:**', async () => {
  const p = play(), words = 'I dreamt of her.\n**Novie:** come here, she said.\nThen I woke.';
  await diary(p, async (t) => { await t.write(words); await t.waitFor(() => t.q('[data-summary-fold]')); await t.settle(300); assert.equal(JSON.stringify(t.bubbles()), JSON.stringify([words])); });
});
test('A10 an entry without an id offers Edit', async () => {
  const y = yest(), p = play({ days: { [y]: [{ raw: '### Morning\n\n**Me:** No id here.\n\n**Claude:** A thought.\n' }] } });
  await diary(p, async (t) => { await t.click(t.q('[data-day-before]')); await t.waitFor(() => t.bubbles().length === 1); const talk = t.data.diaryTalkOf('u1', y), turn = talk.get().turns[0]; assert.ok(!turn.block || await talk.edit(turn, 'Changed.', turn.summary) === 'saved', 'EDIT IS OFFERED AND ALWAYS FAILS'); });
});
test('A12 the records cannot be read, the file can', async () => {
  const y = yest(), p = play({ days: { [y]: [{ xid: ID1, time: '09:12', me: 'In the file.', assistant: 'S.' }] } });
  const h = p.handle; p.handle = (u, m, b) => (/exchanges/.test(u) ? { status: 500, json: { error: 'x' } } : h(u, m, b));
  await diary(p, async (t) => { await t.click(t.q('[data-day-before]')); await t.settle(500); assert.equal(JSON.stringify(t.bubbles()), '["In the file."]', 'SAYS ' + say(t).slice(0, 200)); });
});
test('A13 the list of a day he talked on', async () => {
  const p = play();
  await diary(p, async (t) => {
    await t.write('Talked today.'); await t.waitFor(() => t.q('[data-summary-fold]'));
    await t.click(t.q('[data-diary-calendar]')); await t.settle(200); await t.click(t.q('[data-journal-list]')); await t.settle(500);
    assert.ok(!t.q('[data-diary-phase=elsewhere]'), 'THE NOTICE STANDS THERE: ' + t.q('[data-diary-writing]')?.textContent);
  });
});
test('A14 a half-made change whose words were changed elsewhere, after a reload', async () => {
  const p = play();
  await diary(p, async (t) => {
    await t.write('First.'); await t.waitFor(() => t.q('[data-summary-fold]')); await t.settle(200);
    const id = t.sent()[0].exchangeId, b = t.q('[data-turn-menu]');
    await t.act(async () => { b.dispatchEvent(new t.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
    await t.click(await t.waitFor(() => t.byText('[role=menuitem]', 'Edit'))); await t.setValue(t.q('[data-turn-edit] textarea'), 'A long half-made change.');
    p.entry(id).me = 'Changed on the phone.'; await t.reload(); await t.waitFor(() => t.bubbles().length === 1); await t.settle(200);
    assert.ok(t.text().includes('A long half-made change.') || t.q('[data-turn-edit] textarea')?.value === 'A long half-made change.', 'HIS CHANGE IS GONE WITHOUT A WORD');
  });
});

// The second reading's probes, and what they led to.
const OID = '11111111-1111-4111-8111-111111111111';
const box1 = (day, words, extra = {}) => JSON.stringify([{ id: OID, day, words, at: 1, entryTime: `${day}T21:00:00+00:00`, state: 'unsaved', code: 'offline', ...extra }]);
test('B1 he presses Stop on one device; the other one, about to listen, does not have the answer made again', async () => {
  const p = play(), today = localDay();
  p.st.days[today] = [{ xid: OID, time: '09:00', me: 'From the phone.', assistant: '' }];
  const rec = { id: OID, day: today, kind: 'capture', save: 'words-first', state: 'running', message: 'From the phone.', entryTime: `${today}T09:00:00+00:00`, startedAt: 1, words: { state: 'saved' }, answer: { state: 'running' }, summary: { state: 'none' }, content: 'Half' };
  p.st.records.set(OID, rec); const h = p.handle;
  p.handle = (u, m, b) => { const out = h(u, m, b); if (b?.read) queueMicrotask(() => { rec.state = 'failed'; rec.answer = { state: 'stopped', code: 'stopped' }; }); return out; }; // stopped on the phone right after this page has read the day
  await diary(p, async (t) => { await t.waitFor(() => t.bubbles().length === 1); await t.settle(1500); assert.equal(p.st.asked.length, 0, 'THE STOPPED ANSWER IS MADE AGAIN'); });
});
test('B2 words of another day that only wait on the server are not called saved', async () => {
  const p = play(), y = yest(); p.st.next.push({ queued: true });
  await diary(p, async (t) => { await t.waitFor(() => t.sent().length === 1); await t.settle(400); const d = t.q(`[data-waited="${y}"]`); assert.ok(!d, 'SAYS: ' + d?.textContent + ' | in the file: ' + p.st.writes.length); },
    { start: (dom) => dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, box1(y, 'Said yesterday.')) });
});
test('B3 words of two other days: once each, on their own day, also when he opens one of them meanwhile', async () => {
  const p = play(), y = yest(), z = shift(localDay(), -3), g = gate(); p.st.next.push({ hold: { words: g.wait } }, { hold: { words: g.wait } });
  await diary(p, async (t) => {
    await t.waitFor(() => t.sent().length === 2); await t.click(t.q('[data-day-before]')); await t.settle(100); g.open(); await t.waitFor(() => p.st.writes.length === 2); await t.settle(500);
    assert.equal(JSON.stringify(p.st.writes.map((w) => [w.day, w.me]).sort()), JSON.stringify([[z, 'Older.'], [y, 'Said yesterday.']])); assert.equal(p.st.asked.length, 2);
  }, { start: (dom) => { dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, box1(y, 'Said yesterday.')); dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${z}`, box1(z, 'Older.', { id: OID.replace(/^1/, '2') })); } });
});
test('B4 the switch goes off while words wait: he can put them away once he has them elsewhere', async () => {
  const p = play({ first: false, why: 'off' }), y = yest(), net = { rest: world({ files: {} }).handler };
  await withDom(server, { hash: '#/diary', handler: answerOf(p, net) }, async (t) => {
    (await t.ssr('/src/v2/data/diary-talk.ts')).forgetTalks(); (await t.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    t.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, box1(y, 'Waiting.'));
    const { DiarySurface } = await t.ssr('/src/v2/surfaces/Diary.tsx'); await t.mount(t.React.createElement(DiarySurface)); await t.waitFor(() => t.q(`[data-waiting="${y}"]`));
    assert.ok([...t.q(`[data-waiting="${y}"]`).querySelectorAll('button')].some((b) => /discard|delete|away/i.test(b.textContent)), 'ONLY: ' + t.q(`[data-waiting="${y}"]`).textContent);
  });
});
test('B5 only the summary came while he was changing his words, then a reload: his change is still open', async () => {
  const p = play(), s = gate(); p.st.next.push({ hold: { summary: s.wait } });
  await diary(p, async (t) => {
    await t.write('First.'); await t.waitFor(() => t.answers()[0]?.includes('two parts')); await t.settle(300);
    const talk = t.data.diaryTalkOf('u1', localDay()); await t.act(async () => { await talk.read(); }); await t.device();
    await t.waitFor(() => t.bubbles().length === 1); await t.settle(100);
    const b = t.q('[data-turn-menu]'); await t.act(async () => { b.dispatchEvent(new t.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
    const e = await t.waitFor(() => t.byText('[role=menuitem]', 'Copy')) && t.byText('[role=menuitem]', 'Edit'); if (!e) return; await t.click(e); await t.setValue(t.q('[data-turn-edit] textarea'), 'My change.');
    s.open(); await t.settle(200); await t.reload(); await t.waitFor(() => t.bubbles().length === 1 || t.q('[data-turn-edit]')); await t.settle(300);
    assert.ok(t.q('[data-turn-edit]'), 'SAYS: ' + t.q('[data-set-aside]')?.textContent);
  });
});
test('B6 both ways to the answers fail: the file is shown', async () => {
  const y = yest(), p = play({ days: { [y]: [{ xid: ID1, time: '09:12', me: 'In the file.', assistant: 'S.' }] } }), h = p.handle;
  p.handle = (u, m, b) => (b?.read ? { status: 403, json: {} } : /exchanges/.test(u) ? { status: 500, json: {} } : h(u, m, b));
  await diary(p, async (t) => { await t.click(t.q('[data-day-before]')); await t.settle(400); assert.equal(JSON.stringify(t.bubbles()), '["In the file."]'); });
});
test('B7 there is no page any more that shows unsaved words after a sign-out', async () => {
  await withDom(server, { hash: '#/chat', handler: () => undefined }, async (t) => { assert.equal((await t.ssr('/src/v2/shell/GetIn.tsx')).WordsLeftScreen, undefined); });
});
test('listening says so, and "nothing runs" starts nothing', async () => {
  const p = play(), today = localDay();
  p.st.days[today] = [{ xid: OID, time: '09:00', me: 'From the phone.', assistant: '' }];
  const rec = { id: OID, day: today, kind: 'capture', save: 'words-first', state: 'running', message: 'From the phone.', entryTime: `${today}T09:00:00+00:00`, startedAt: 1, words: { state: 'saved' }, answer: { state: 'running' }, summary: { state: 'none' }, content: 'Half' };
  p.st.records.set(OID, rec); const h = p.handle;
  p.handle = (u, m, b) => { if (u === '/api/chat' && b?.exchangeId) { rec.state = 'failed'; rec.answer = { state: 'stopped', code: 'stopped' }; } return h(u, m, b); }; // stopped in the last gap there is
  await diary(p, async (t) => {
    await t.waitFor(() => t.q('[data-stopped]'), { what: 'how it ended' });
    assert.deepEqual(t.sent().map((b) => b.follow), [true]);
    assert.equal(p.st.asked.length, 0);
    await t.click(t.byText('[data-stopped] button', 'Try again'));
    await t.waitFor(() => p.st.asked.length === 1);
    assert.equal(t.sent().at(-1).follow, undefined, 'his own press does start it');
  });
});
test('words of another day that wait on the server are said to wait, and to be saved once the file has them', async () => {
  const p = play(), y = yest(); p.st.next.push({ queued: true });
  await diary(p, async (t) => {
    const row = await t.waitFor(() => t.q(`[data-waiting-server="${y}"]`)); assert.match(row.textContent, /kept on the server/);
    await t.waitFor(() => p.entry(OID) === null && p.st.records.get(OID).summary.state === 'saved');
    p.storageBack(); await t.act(async () => { t.w.dispatchEvent(new t.w.Event('focus')); });
    await t.waitFor(() => t.q(`[data-waited="${y}"]`));
  }, { start: (dom) => dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, box1(y, 'Said yesterday.')) });
});
test('putting words away asks first, and then they are gone from the tab', async () => {
  const p = play({ first: false, why: 'off' }), y = yest(), net = { rest: world({ files: {} }).handler }, key = `noevia.v2.diary.outbox:u1:${y}`;
  await withDom(server, { hash: '#/diary', handler: answerOf(p, net) }, async (t) => {
    (await t.ssr('/src/v2/data/diary-talk.ts')).forgetTalks(); (await t.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    t.w.sessionStorage.setItem(key, box1(y, 'Waiting.'));
    const { DiarySurface } = await t.ssr('/src/v2/surfaces/Diary.tsx'); await t.mount(t.React.createElement(DiarySurface)); await t.waitFor(() => t.q(`[data-waiting="${y}"]`));
    await t.click(t.byText(`[data-waiting="${y}"] button`, 'Discard'));
    await t.waitFor(() => t.q('[role=alertdialog]')); assert.ok(t.w.sessionStorage.getItem(key), 'not before he has said so');
    await t.click(t.byText('[role=alertdialog] button', 'Discard'));
    await t.waitFor(() => !t.q(`[data-waiting="${y}"]`)); assert.equal(t.w.sessionStorage.getItem(key), null);
  });
  const q = play(), n = { status: 403 };
  await diary(q, async (t) => {
    await t.write('Refused.'); await t.waitFor(() => t.q('[data-not-saved=locked]'));
    await t.click(t.byText('[data-not-saved] button', 'Discard')); await t.click(await t.waitFor(() => t.byText('[role=alertdialog] button', 'Discard')));
    await t.waitFor(() => t.bubbles().length === 0);
    const ev = new t.w.Event('beforeunload', { cancelable: true }); t.w.dispatchEvent(ev); assert.ok(!ev.defaultPrevented);
  }, { net: n });
});
test('busy for long: said plainly, with the button', async () => {
  const p = play(); p.st.next.push(...Array.from({ length: 9 }, () => ({ wordsFail: 'busy' })));
  await diary(p, async (t) => {
    await t.write('Patience.'); await t.waitFor(() => t.q('[data-not-saved=busy]'));
    for (let i = 0; i < 3; i += 1) { const talk = t.data.diaryTalkOf('u1', localDay()); await t.act(async () => { await talk.deliver(t.sent()[0].exchangeId); }); }
    const note = await t.waitFor(() => t.q('[data-not-saved=stillBusy]'));
    assert.match(note.textContent, /Not saved yet\. It will be tried again by itself\./); assert.ok(note.querySelector('button'));
  });
});
test('a change the server keeps until the storage is back is not called lost', async () => {
  const p = play();
  await diary(p, async (t) => {
    await t.write('Frist.'); await t.waitFor(() => t.q('[data-summary-fold]')); await t.settle(200);
    const talk = t.data.diaryTalkOf('u1', localDay()); p.st.editLater = true;
    assert.equal(await talk.edit(talk.get().turns[0], 'First.', talk.get().turns[0].summary), 'later');
  });
});
test('the browser refuses its storage: the words stay in the page, go out by themselves, and are cleared with another account', async () => {
  const p = play(); p.st.next.push({ cut: 'words' });
  await diary(p, async (t) => {
    const { safeSession } = await t.ssr('/src/shared/safe-storage.ts');
    await t.write('Only in memory.'); await t.waitFor(() => p.st.writes.length === 1);
    p.st.next.push({ cut: 'words' }); await t.settle(400); await t.write('For nobody else.'); await t.waitFor(() => t.q('[data-not-saved]'));
    assert.equal(Object.keys({ ...t.w.sessionStorage }).filter((k) => /outbox/.test(k)).length, 0);
    const device = await t.ssr('/src/shared/account-device-state.ts');
    await t.act(async () => { device.clearDeviceState({ keepDiary: true }); });
    assert.ok(safeSession.keys().some((k) => /outbox:u1/.test(k)), 'they wait for the same account');
    await t.mount(null); device.claimDeviceState('u1'); await t.show();
    await t.waitFor(() => p.st.writes.length === 2, { what: 'the words, once the same account is back' });
    assert.ok(t.bubbles().includes('For nobody else.'));
    p.st.next.push({ cut: 'words' }); await t.waitFor(() => !t.q('.composer .stop')); await t.write('For nobody else, again.'); await t.waitFor(() => t.q('[data-not-saved]'));
    await t.act(async () => { device.clearDeviceState({ keepDiary: true }); });
    device.claimDeviceState('u2'); assert.ok(!safeSession.keys().some((k) => /outbox/.test(k)));
    await t.settle(3500); assert.equal(p.st.writes.length, 2);
  }, { start: (dom) => { dom.w.Storage.prototype.setItem = () => { throw new Error('refused'); }; } });
});

test('what the file escapes is taken away again, exactly that, at every kind of line break', async () => {
  await withDom(server, { handler: () => undefined }, async (t) => {
    const { plainEntryText } = await t.ssr('/src/v2/lib/diary-talk.ts');
    assert.equal(plainEntryText('a\n\\# b\n\\## c\n\\#\n\\#tag'), 'a\n# b\n## c\n#\n\\#tag');
    assert.equal(plainEntryText('\\# first line'), '\\# first line');
    for (const br of ['\n', '\r', '\u2028', '\u2029', '\u0085', '\v', '\f', '\x1c']) assert.equal(plainEntryText(`a${br}\\# b${br}\\*\\*Me:** c`), `a${br}# b${br}**Me:** c`);
    assert.equal(plainEntryText('\\*\\*Claude:** x <\\!-- xid:1 --> <\\!-- other'), '**Claude:** x <!-- xid:1 --> <\\!-- other');
  });
});

for (const step of [{ wordsFail: 'entryGone' }, { fail: { code: 'entryGone' } }]) test(`he deleted the entry meanwhile (${Object.keys(step)[0]}): let go with a quiet sentence, no Try again, no question on closing, not sent again`, async () => {
  const p = play(), today = localDay();
  p.st.next.push({ cut: 'words' }, step); const h = p.handle;
  // What the server's record says of a deleted entry.
  p.handle = (u, m, b) => { const out = h(u, m, b); if (b?.read) for (const r of out.json.exchanges ?? []) if (r.answer.code === 'entryGone' || r.words.code === 'entryGone') r.words = { state: 'saved', code: 'entryGone' }; return out; };
  await diary(p, async (t) => {
    await t.write('Deleted on the phone.'); await t.waitFor(() => t.q('[data-not-saved]'));
    const gone = t.waitFor(() => t.q('[data-entry-gone]'), { what: 'the sentence' });
    const note = await gone; p.st.days[today] = [];
    assert.match(note.textContent, /was deleted/);
    await t.act(async () => { await t.data.diaryTalkOf('u1', today).read(); });
    assert.deepEqual(t.bubbles(), []); assert.equal(t.byText('[data-diary-talk] button', 'Try again'), undefined);
    assert.ok(!Object.keys(t.w.sessionStorage).some((k) => /outbox/.test(k)));
    const ev = new t.w.Event('beforeunload', { cancelable: true }); t.w.dispatchEvent(ev); assert.ok(!ev.defaultPrevented);
    const n = t.sent().length; await t.settle(3500); assert.equal(t.sent().length, n);
    await t.write('Something else.'); await t.waitFor(() => p.st.writes.some((w) => w.me === 'Something else.')); assert.equal(t.q('[data-entry-gone]'), null);
  });
});

// The third reading's probes.
test('S4 the server says the entry was deleted: the message is let go of, and closing the tab does not ask for ever', async () => {
  const p = play(), y = localDay(); p.st.next.push({ wordsFail: 'entryGone' }); const h = p.handle; p.handle = (u, m, b) => { const out = h(u, m, b); const r = p.st.records.get(OID); if (r && r.words.code === 'entryGone') r.words = { state: 'saved', code: 'entryGone' }; return out; };
  await diary(p, async (t) => {
    await t.waitFor(() => t.sent().length === 1); await t.settle(600); await t.act(async () => { t.w.dispatchEvent(new t.w.Event('focus')); }); await t.settle(400);
    const ev = new t.w.Event('beforeunload', { cancelable: true }); t.w.dispatchEvent(ev);
    assert.deepEqual([ev.defaultPrevented, t.w.sessionStorage.getItem(`noevia.v2.diary.outbox:u1:${y}`), t.bubbles().length], [false, null, 0], 'STILL THERE AS: ' + t.qa('[data-words]').map((n) => n.dataset.words + ' ' + n.textContent).join());
  }, { start: (dom) => dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, box1(y, 'Deleted elsewhere.')) });
});
test('S5 the account changes in the tab while words wait and the storage is off: nothing of them for the other one', async () => {
  const p = play(), net = {};
  await withDom(server, { hash: '#/chat', handler: () => undefined }, async (t) => {
    const s = await t.ssr('/src/shared/safe-storage.ts'), dev = await t.ssr('/src/shared/account-device-state.ts'), un = await t.ssr('/src/shared/diary-unsent.ts');
    t.w.Storage.prototype.setItem = () => { throw new Error('off'); }; s.safeSession.set('noevia.v2.diary.talk:u1:2026-12-26', 'made up'); s.safeSession.set('noevia.v2.diary.noteedit:u1:2026-12-26', JSON.stringify({ edit: { text: 'note' }, aside: '' }));
    dev.clearDeviceState({ keepDiary: true }); assert.equal(un.unsavedDiaryWords('u1').length, 2); assert.equal(un.unsavedDiaryWords('u2').length, 0); dev.claimDeviceState('u2'); assert.equal(un.unsavedDiaryWords().length, 0);
  });
});

// The fourth reading's probe, and both at once.
test('S6 a waiting message of ANOTHER day whose entry was deleted is not called saved', async () => {
  const p = play(), y = yest(); p.st.next.push({ wordsFail: 'entryGone' }); const h = p.handle; p.handle = (u, m, b) => { const out = h(u, m, b); const r = p.st.records.get(OID); if (r && r.words.code === 'entryGone') r.words = { state: 'saved', code: 'entryGone' }; return out; };
  await diary(p, async (t) => {
    await t.waitFor(() => t.sent().length === 1); await t.settle(700); const d = t.q(`[data-waited="${y}"]`);
    assert.equal(t.w.sessionStorage.getItem(`noevia.v2.diary.outbox:u1:${y}`), null); assert.ok(!d, 'SAYS: ' + d?.textContent + ' | in the file: ' + p.st.writes.length);
  }, { start: (dom) => dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, box1(y, 'Deleted on the phone.')) });
});
test('two messages of another day waited, one entry was deleted: both are said, each only of what is true', async () => {
  const p = play(), y = yest(), g = gate(); p.st.next.push({ wordsFail: 'entryGone' }, { hold: { words: g.wait } }); const h = p.handle; p.handle = (u, m, b) => { const out = h(u, m, b); const r = p.st.records.get(OID); if (r && r.words.code === 'entryGone') r.words = { state: 'saved', code: 'entryGone' }; return out; };
  const two = [...JSON.parse(box1(y, 'Deleted on the phone.')), ...JSON.parse(box1(y, 'Still wanted.', { id: OID.replace(/^1/, '2') }))];
  await diary(p, async (t) => {
    const gone = await t.waitFor(() => t.q(`[data-waited-gone="${y}"]`)); assert.match(gone.textContent, /^An entry from \w+ \d+ \w+ was deleted/);
    assert.match(t.q(`[data-waiting="${y}"]`).textContent, /not saved yet/); assert.equal(t.q(`[data-waited="${y}"]`), null);
    g.open(); await t.waitFor(() => t.q(`[data-waited="${y}"]`));
    assert.ok(t.q(`[data-waited-gone="${y}"]`)); assert.equal(p.st.writes.length, 1); assert.equal(p.st.writes[0].me, 'Still wanted.');
  }, { start: (dom) => dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, JSON.stringify(two)) });
});

test('the page has an old token (403 "Invalid CSRF token"): said truly, with Reload and no trying by itself; after the reload the words go out with the same id and time', async () => {
  const p = play(); p.st.next.push({ refuse: { status: 403 } }); const h = p.handle;
  p.handle = (u, m, b) => { const out = h(u, m, b); if (out?.status === 403) out.json = { error: 'Invalid CSRF token.' }; return out; };
  await diary(p, async (t) => {
    await t.write('Old token.'); const note = await t.waitFor(() => t.q('[data-not-saved=reload]'));
    assert.match(note.textContent, /has to be loaded again/); assert.ok(t.byText('[data-not-saved] button', 'Reload')); assert.equal(t.byText('[data-not-saved] button', 'Try again'), undefined);
    await t.settle(3500); assert.equal(t.sent().length, 1);
    await t.reload(); await t.waitFor(() => p.st.writes.length === 1);
    assert.equal(new Set(t.sent().map((b) => b.exchangeId + b.entryTime)).size, 1); assert.deepEqual(t.bubbles(), ['Old token.']);
  });
});

for (const at of ['answer', 'summary']) test(`the words never reached the file, found out at the ${at}: "Not saved yet" with Try again, here, after a reload and on another device; never deleted, never hidden`, async () => {
  const p = play(); p.st.next.push({ notSaved: at });
  await diary(p, async (t) => {
    const says = async (where) => {
      const note = await t.waitFor(() => t.q('[data-not-saved=notSaved]'), { what: where });
      assert.match(note.textContent, /Not saved yet/, where); assert.ok(t.byText('[data-not-saved] button', 'Try again'), where);
      assert.deepEqual(t.bubbles(), ['Never written.'], where); assert.ok(!saved(t) && !t.q('[data-entry-gone]') && !t.q('[data-summary-failed]'), where);
      if (at === 'summary') await t.waitFor(() => t.answers()[0]?.includes('That is a made-up answer.'), { what: `the answer, ${where}` });
    };
    await t.write('Never written.'); await says('here'); await t.act(async () => { t.w.dispatchEvent(new t.w.Event('focus')); }); await t.settle(300); await says('after the day was read again');
    const first = t.sent()[0], n = t.sent().length; await t.settle(3500); assert.equal(t.sent().length, n, 'not by itself');
    await t.reload(); await says('after a reload'); await t.device(); await says('on another device');
    assert.equal(p.st.writes.length, 0);
    await t.click(t.byText('[data-not-saved] button', 'Try again'));
    await t.waitFor(() => t.q('[data-summary-fold]')); assert.equal(p.st.writes.length, 1); assert.deepEqual(t.bubbles(), ['Never written.']);
    const last = t.sent().at(-1); assert.deepEqual([last.exchangeId, last.entryTime, last.message], [first.exchangeId, first.entryTime, first.message]);
    assert.equal(p.st.asked.length, 1 + (at === 'answer' ? 1 : 0), 'an answer that is there is not made again');
  });
});

test('the words never reached the file: said from the line itself when the day cannot be read, and a refused second try does not call them saved', async () => {
  const p = play(), g = gate(); p.st.next.push({ notSaved: 'answer', hold: { words: g.wait } }, { refuse: { status: 500 } });
  await diary(p, async (t) => {
    await t.write('Never written.'); await t.waitFor(() => t.sent().length === 1); p.st.refuseReads = 503; g.open();
    await t.waitFor(() => t.q('[data-not-saved=notSaved]'), { timeout: 3000, what: 'it, without a read' }); assert.ok(!t.q('[data-no-answer]'));
    await t.click(t.byText('[data-not-saved] button', 'Try again')); await t.waitFor(() => t.sent().length === 2); await t.settle(300);
    assert.ok(t.q('[data-not-saved]')); assert.ok(!t.q('[data-no-answer]') && !saved(t)); assert.ok(!/Your words are saved/.test(t.text())); assert.deepEqual(t.bubbles(), ['Never written.']);
  });
});

// The sixth reading's probes, and what follows from them.
const failRec = (p, id, code) => { const r = p.st.records.get(id); r.words = { state: 'failed', code }; r.state = 'failed'; };
test('T1 old token and the browser keeps nothing: Reload is not offered as if the words stayed', async () => {
  const p = play(); p.st.next.push({ refuse: { status: 403 } }); const h = p.handle; p.handle = (u, m, b) => { const out = h(u, m, b); if (out?.status === 403) out.json = { error: 'invalid CSRF token' }; return out; };
  await diary(p, async (t) => { await t.write('Only in memory.'); const n = await t.waitFor(() => t.q('[data-not-saved=reload]')); const ev = new t.w.Event('beforeunload', { cancelable: true }); t.w.dispatchEvent(ev); assert.ok(ev.defaultPrevented, 'the browser asks');
    assert.ok(!/stay in this tab/.test(n.textContent) || n.querySelector('[data-copy]') || [...n.querySelectorAll('button')].some((b) => /copy/i.test(b.textContent)), 'SAYS: ' + n.textContent); }, { start: (dom) => { dom.w.Storage.prototype.setItem = () => { throw new Error('refused'); }; } });
});
test('T2 words this tab knows as waiting on the server, and the server finds out they were never written', async () => {
  const p = play(); p.st.next.push({ queued: true });
  await diary(p, async (t) => { await t.write('Waited in vain.'); await t.waitFor(() => [...p.st.records.values()][0]?.summary.state === 'saved', { what: 'the summary' }); await t.settle(200); failRec(p, t.sent()[0].exchangeId, 'notSaved'); await t.act(async () => { await t.data.diaryTalkOf('u1', localDay()).read(); }); await t.settle(100);
    assert.ok(t.q('[data-not-saved]'), 'SAYS: ' + t.qa('[data-words]').map((n) => n.dataset.words + ' ' + n.textContent).join() + ' | ' + t.q('[data-diary-talk]')?.textContent.slice(0, 300)); assert.ok(t.byText('[data-not-saved] button', 'Try again')); });
});
test('T3 the same on another day, seen from today', async () => {
  const p = play(), y = yest(); p.st.next.push({ queued: true });
  await diary(p, async (t) => { await t.waitFor(() => p.st.records.get(OID)?.summary.state === 'saved', { what: 'the summary', timeout: 5000 }); await t.settle(300); assert.ok(t.q(`[data-waiting-server="${y}"]`), 'it waits: ' + t.w.sessionStorage.getItem(`noevia.v2.diary.outbox:u1:${y}`)); failRec(p, OID, 'notSaved'); await t.act(async () => { await t.data.diaryTalkOf('u1', y).read(); }); await t.settle(200);
    assert.ok(!t.q(`[data-waiting-server="${y}"]`), 'SAYS: ' + t.q(`[data-waiting-server="${y}"]`)?.textContent); assert.ok(t.q(`[data-waiting="${y}"]`), 'he is told'); }, { start: (dom) => dom.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, box1(y, 'Said yesterday.')) });
});
test('T4 a real locked account is never taken for an old token', async () => {
  for (const json of [{ error: 'forbidden' }, { error: 'This account is locked.', code: 'locked' }, { error: 'This needs a signed-in browser session.', code: 'browser_session_required' }, {}]) {
    const p = play(); p.st.next.push({ refuse: { status: 403 } }); const h = p.handle; p.handle = (u, m, b) => { const out = h(u, m, b); if (out?.status === 403) out.json = json; return out; };
    await diary(p, async (t) => { await t.write('Refused.'); await t.waitFor(() => t.q('[data-not-saved]')); assert.equal(t.q('[data-not-saved]').dataset.notSaved, 'locked', JSON.stringify(json)); });
  }
});
test('T5 old token, reloaded three times and once in a second tab: one entry, one question to the model', async () => {
  const p = play(); let old = true; const h = p.handle; p.handle = (u, m, b) => (old && u === '/api/chat' && b?.exchangeId && !b.stop ? { status: 403, json: { error: 'invalid CSRF token' } } : h(u, m, b));
  await diary(p, async (t) => { await t.write('Once.'); await t.waitFor(() => t.q('[data-not-saved=reload]')); await t.reload(); await t.waitFor(() => t.q('[data-not-saved=reload]')); const box = { ...t.w.sessionStorage }; old = false; await t.reload(); await t.reload(); await t.waitFor(() => p.st.writes.length === 1); await t.waitFor(() => t.q('[data-summary-fold]'));
    for (const [k, v] of Object.entries(box)) t.w.sessionStorage.setItem(k, v); await t.reload(); await t.settle(800); assert.deepEqual([p.st.writes.length, p.st.asked.length, t.bubbles().length], [1, 1, 1]); });
});
test('T6 Try again for an answer with an old token says what helps', async () => {
  const p = play(); p.st.next.push({ fail: { code: 'modelFailed' } }, { refuse: { status: 403 } }); const h = p.handle; p.handle = (u, m, b) => { const out = h(u, m, b); if (out?.status === 403) out.json = { error: 'invalid CSRF token' }; return out; };
  await diary(p, async (t) => { await t.write('No answer.'); await t.waitFor(() => t.byText('[data-no-answer] button', 'Try again')); await t.settle(100); await t.click(t.byText('[data-no-answer] button', 'Try again')); await t.waitFor(() => t.sent().length === 2); await t.settle(300); assert.ok(!t.q('[data-not-saved]')); assert.match(t.text(), /loaded again|reload/i, 'SAYS: ' + t.q('[data-no-answer]')?.textContent); });
});
test('waited in vain: the outbox itself holds the words as unsaved again, over a reload, and Try again saves them with the same id', async () => {
  const p = play(); p.st.next.push({ queued: true });
  await diary(p, async (t) => {
    await t.write('Waited in vain.'); await t.waitFor(() => [...p.st.records.values()][0]?.summary.state === 'saved'); await t.settle(200);
    const id = t.sent()[0].exchangeId; failRec(p, id, 'notSaved'); await t.act(async () => { await t.data.diaryTalkOf('u1', localDay()).read(); });
    const box = () => JSON.parse(t.w.sessionStorage.getItem(`noevia.v2.diary.outbox:u1:${localDay()}`))[0]; assert.deepEqual([box().state, box().code], ['unsaved', 'notSaved']);
    const ev = new t.w.Event('beforeunload', { cancelable: true }); t.w.dispatchEvent(ev); assert.ok(ev.defaultPrevented, 'and closing asks');
    await t.reload(); await t.waitFor(() => t.q('[data-not-saved=notSaved]')); await t.click(t.byText('[data-not-saved] button', 'Try again'));
    await t.waitFor(() => p.st.writes.length === 1); assert.equal(t.sent().at(-1).exchangeId, id);
  });
});
test('the token is refused again after a reload: "Sign in again" with Copy instead of another Reload; after the sign-in the words go out', async () => {
  const p = play(); let old = true; const h = p.handle; p.handle = (u, m, b) => (old && u === '/api/chat' && b?.exchangeId && !b.stop ? { status: 403, json: { error: 'invalid CSRF token' } } : h(u, m, b));
  await diary(p, async (t) => {
    const device = await t.ssr('/src/shared/account-device-state.ts'); device.claimDeviceState('u1'); let signIn = 0;
    t.w.addEventListener('noevia:sign-in-again', () => { signIn += 1; device.clearDeviceState({ keepDiary: true }); });
    await t.write('Once.'); await t.waitFor(() => t.byText('[data-not-saved] button', 'Reload')); assert.equal(t.byText('[data-not-saved] button', 'Copy'), undefined);
    await t.reload(); const b = await t.waitFor(() => t.byText('[data-not-saved] button', 'Sign in again'));
    assert.match(t.q('[data-not-saved]').textContent, /didn.t help/); assert.ok(t.byText('[data-not-saved] button', 'Copy')); assert.equal(t.byText('[data-not-saved] button', 'Reload'), undefined);
    await t.click(b); assert.equal(signIn, 1); old = false;
    await t.mount(null); device.claimDeviceState('u1'); await t.show(); await t.waitFor(() => p.st.writes.length === 1);
    assert.equal(new Set(t.sent().map((x) => x.exchangeId + x.entryTime)).size, 1); assert.equal(t.w.sessionStorage.getItem('noevia.v2.diary-token-refused'), null);
  });
});
test('old token and the browser keeps nothing: the sentence says so and tells him to copy first', async () => {
  const p = play(); p.st.next.push({ refuse: { status: 403 } }); const h = p.handle; p.handle = (u, m, b) => { const out = h(u, m, b); if (out?.status === 403) out.json = { error: 'invalid CSRF token' }; return out; };
  await diary(p, async (t) => {
    await t.write('Only in memory.'); const n = await t.waitFor(() => t.q('[data-not-saved=reload]')); assert.match(n.textContent, /won.t keep your words for it\. Copy them first\./); assert.ok(!/stay in this tab/.test(n.textContent));
    let copied = ''; Object.defineProperty(t.w.navigator, 'clipboard', { value: { writeText: async (x) => { copied = x; } }, configurable: true }); await t.click(t.byText('[data-not-saved] button', 'Copy')); assert.equal(copied, 'Only in memory.');
  }, { start: (dom) => { dom.w.Storage.prototype.setItem = () => { throw new Error('refused'); }; } });
});

// The seventh reading's probe.
test('U3 the reload helped: the mark is gone, and a refusal much later asks for a reload first again', async () => {
  const p = play(); let old = true; const h = p.handle; p.handle = (u, m, b) => (old && u === '/api/chat' && b?.exchangeId && !b.stop ? { status: 403, json: { error: 'invalid CSRF token' } } : h(u, m, b));
  await diary(p, async (t) => { await t.write('One.'); await t.waitFor(() => t.byText('[data-not-saved] button', 'Reload')); old = false; await t.reload(); await t.waitFor(() => p.st.writes.length === 1); await t.waitFor(() => t.q('[data-summary-fold]')); await t.settle(200);
    const mark = t.w.sessionStorage.getItem('noevia.v2.diary-token-refused'); old = true; await t.write('Two.'); const n = await t.waitFor(() => t.q('[data-not-saved=reload]')); assert.ok(mark === null && /has to be loaded again/.test(n.textContent), `mark ${mark}; SAYS: ${n.textContent}`); });
});
