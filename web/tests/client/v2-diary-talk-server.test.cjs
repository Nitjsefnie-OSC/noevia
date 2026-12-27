'use strict';
// The Diary as a conversation (src/v2/surfaces/DiaryTalk.tsx, data/diary-talk.ts, lib/diary-talk.ts) against a played server (qa/diary-talk-play.cjs). What the server says or doesn't, words of other days, and the first review's probes.
// Above all: words he has sent are never gone from the page, whatever breaks and in whatever order; and "Saved" is there only after the server said so. Made-up text only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { pad, localDay, shift, gate, answerOf, diary, saved, say, yest, ID1, onPage, json, world, play } = require('./v2-diary-talk-kit.cjs');

test('nobody can say: the last answer holds, over a reload too, and it is asked again', async () => {
  for (const last of ['on', 'off']) {
    const p = play({ first: last === 'on', why: 'off' }), net = { rest: world({ files: {} }).handler }, base = answerOf(p, net);
    let down = false, asked = 0;
    await onPage({ hash: '#/diary', handler: (u, m, b) => { if (u === '/api/chat' && b?.probe) { asked += 1; if (down) return json({ error: 'x' }, 403); } return base(u, m, b); } }, async (t) => {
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

for (const status of [403, 500, 502]) test(`A1 the question "can you?" answered with ${status}`, async () => {
  const p = play(), net = { rest: world({ files: {} }).handler }, base = answerOf(p, net);
  await onPage({ hash: '#/diary', handler: (u, m, b) => (u === '/api/chat' && b?.probe ? json({ error: 'locked' }, status) : base(u, m, b)) }, async (t) => {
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

// The model can be busy with somebody else (Novie, a chat, Code): the server waits for it and says so, for five minutes at most.
const BUSY = /The model is busy with something else\. Your answer comes as soon as it’s free\./, ALL_BUSY = /Your words are saved\. The model was busy the whole time\./, WRITTEN = /being written/, NO_MODEL = /isn’t running|No answer came/;
const stopKey = (t) => t.qa('.composer button').find((b) => /stop/i.test(b.getAttribute('aria-label') ?? ''));

test('the model is busy: his words are saved at once, it is said quietly, he can go on writing, and the answer comes when it is free', async () => {
  const p = play(), free = gate(); p.st.next.push({ busy: free.wait });
  await diary(p, async (t) => {
    await t.write('While she works.');
    const note = await t.waitFor(() => t.q('[data-model-busy]'));
    assert.match(note.textContent, BUSY); assert.ok(saved(t)); assert.doesNotMatch(say(t), WRITTEN); assert.doesNotMatch(say(t), NO_MODEL); assert.equal(t.q('[data-no-answer], [role=alert]'), null);
    await t.setValue(t.box(), 'And one more thing.'); assert.equal(t.box().value, 'And one more thing.'); assert.ok(stopKey(t));
    free.open();
    await t.waitFor(() => t.q('[data-summary-fold]'));
    assert.equal(t.q('[data-model-busy]'), null); assert.match(t.answers()[0], /That is a made-up answer/); assert.equal(t.box().value, 'And one more thing.'); assert.equal(t.sent().length, 1);
  });
});

test('Stop while the model is busy ends the waiting', async () => {
  const p = play(), free = gate(); p.st.next.push({ busy: free.wait });
  await diary(p, async (t) => {
    await t.write('Never mind.');
    await t.waitFor(() => t.q('[data-model-busy]')); await t.click(stopKey(t));
    await t.waitFor(() => t.q('[data-stopped]'));
    assert.equal(t.q('[data-model-busy]'), null); assert.ok(saved(t)); assert.equal(p.st.writes.length, 1);
    await t.write('The next one.'); await t.waitFor(() => t.q('[data-summary-fold]')); assert.deepEqual(t.bubbles(), ['Never mind.', 'The next one.']);
  });
});

for (const queued of [false, true]) test(`the model was busy the whole time${queued ? ', and the storage is away' : ''}: said so, also after a reload and on another device, never that it is not there; Try again gets the answer`, async () => {
  const p = play(); p.st.next.push({ queued, busy: new Promise((r) => { setTimeout(r, 150); }), fail: { code: 'busyModel' } });
  const line = queued ? /Your words are kept\. The model was busy the whole time\./ : ALL_BUSY;
  const shown = async (t) => { const n = await t.waitFor(() => t.q('[data-no-answer=busyModel]')); assert.match(n.textContent, line); assert.doesNotMatch(say(t), NO_MODEL); assert.doesNotMatch(say(t), BUSY); assert.doesNotMatch(n.textContent, /The server is busy/); };
  await diary(p, async (t) => {
    await t.write('All day long.'); await shown(t);
    await t.reload(); await shown(t);
    await t.device(); await shown(t);
    const again = [...t.q('[data-no-answer=busyModel]').querySelectorAll('button')]; assert.equal(again.length, 1); await t.click(again[0]);
    await t.waitFor(() => t.answers()[0]?.includes('That is a made-up answer')); assert.equal(new Set(t.sent().map((b) => b.exchangeId)).size, 1); assert.deepEqual(t.bubbles(), ['All day long.']);
  });
});

for (const recordSays of [true, false]) for (const how of ['reload', 'device']) test(`the model is busy, then ${how === 'reload' ? 'a reload' : 'another device'} (${recordSays ? 'the record says it' : 'only the line says it'}): the same, with Stop, asked once`, async () => {
  const p = play(), free = gate(); p.st.next.push({ busy: free.wait, recordSays, every: recordSays ? 60_000 : 60 });
  await diary(p, async (t) => {
    await t.write('Seen from elsewhere.'); await t.waitFor(() => t.q('[data-model-busy]'));
    await t[how]();
    assert.match((await t.waitFor(() => t.q('[data-model-busy]'))).textContent, BUSY);
    await t.waitFor(() => stopKey(t));
    // Listening begins with what is known: it doesn't turn into "being written" in between.
    if (recordSays) { await t.settle(150); assert.match(t.q('[data-model-busy]')?.textContent ?? '', BUSY); assert.doesNotMatch(say(t), WRITTEN); }
    free.open(); await t.waitFor(() => t.answers()[0]?.includes('That is a made-up answer')); assert.equal(p.st.asked.length, 1); assert.equal(t.q('[data-model-busy]'), null); assert.deepEqual(t.bubbles(), ['Seen from elsewhere.']);
  });
});

for (const taken of ['', 'modelTook']) test(`X1 the model has taken the request (a status ${taken ? 'with another code' : 'without a code'}): no longer "busy", it is being written`, async () => {
  const p = play(), free = gate(), word = gate(); p.st.next.push({ busy: free.wait, taken, hold: { answer: word.wait } });
  await diary(p, async (t) => {
    await t.write('Now it is my turn.'); await t.waitFor(() => t.q('[data-model-busy]'));
    free.open(); await t.waitFor(() => !t.q('[data-model-busy]'));
    assert.match(say(t), WRITTEN); assert.doesNotMatch(say(t), BUSY); assert.ok(saved(t)); assert.ok(stopKey(t));
    // After a reload the record no longer says it.
    await t.reload(); await t.waitFor(() => stopKey(t)); assert.match(say(t), WRITTEN); assert.equal(t.q('[data-model-busy]'), null);
    word.open(); await t.waitFor(() => t.q('[data-summary-fold]')); assert.equal(p.st.asked.length, 1);
  });
});

test('X1 the model becomes free between the reading of the day and the listening: the newer record counts', async () => {
  const p = play(), free = gate(), word = gate(); p.st.next.push({ busy: free.wait, every: 60_000, hold: { answer: word.wait } });
  await diary(p, async (t) => {
    await t.write('Just then.'); await t.waitFor(() => t.q('[data-model-busy]'));
    await t.reload(); await t.waitFor(() => t.q('[data-model-busy]')); assert.equal(stopKey(t), undefined, 'not listening yet'); free.open();
    await t.waitFor(() => stopKey(t)); assert.equal(t.q('[data-model-busy]'), null); assert.match(say(t), WRITTEN);
    word.open(); await t.waitFor(() => t.q('[data-summary-fold]'));
  });
});
