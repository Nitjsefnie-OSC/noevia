'use strict';
// The Diary as a conversation (src/v2/surfaces/DiaryTalk.tsx, data/diary-talk.ts, lib/diary-talk.ts) against a played server (qa/diary-talk-play.cjs). The later reviews' probes, and what they led to.
// Above all: words he has sent are never gone from the page, whatever breaks and in whatever order; and "Saved" is there only after the server said so. Made-up text only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { localDay, shift, gate, answerOf, diary, saved, yest, ID1, OID, box1, failRec, onPage, json, world, play } = require('./v2-diary-talk-kit.cjs');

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
  await onPage({ hash: '#/diary', handler: answerOf(p, net) }, async (t) => {
    (await t.ssr('/src/v2/data/diary-talk.ts')).forgetTalks(); (await t.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    t.w.sessionStorage.setItem(`noevia.v2.diary.outbox:u1:${y}`, box1(y, 'Waiting.'));
    const { DiarySurface } = await t.ssr('/src/v2/surfaces/Diary.tsx'); await t.mount(t.React.createElement(DiarySurface)); await t.waitFor(() => t.q(`[data-waiting="${y}"]`));
    assert.ok([...t.q(`[data-waiting="${y}"]`).querySelectorAll('button')].some((b) => /discard|delete|away/i.test(b.textContent)), 'ONLY: ' + t.q(`[data-waiting="${y}"]`).textContent);
  });
});

test('B5 only the summary came while he was changing his words, then a reload: his change is still open', async () => {
  const p = play(), s = gate(); p.st.next.push({ hold: { summary: s.wait } });
  try {
    await diary(p, async (t) => {
      const seen = (state) => Object.defineProperty(t.w.document, 'visibilityState', { value: state, configurable: true });
      await t.write('First.'); await t.waitFor(() => t.answers()[0]?.includes('two parts')); await t.settle(300);
      const talk = t.data.diaryTalkOf('u1', localDay()); await t.act(async () => { await talk.read(); });
      // The other device begins to listen 300 ms after it has read the day, and from then on offers no "Edit" until the summary is there. In a page out of view it
      // doesn't begin, so he is in the menu first however slow the machine is.
      seen('hidden'); await t.device(); await t.waitFor(() => t.bubbles().length === 1);
      const b = t.q('[data-turn-menu]'); await t.act(async () => { b.dispatchEvent(new t.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
      await t.click(await t.waitFor(() => t.byText('[role=menuitem]', 'Edit'), { what: '"Edit" in the menu' })); await t.setValue(t.q('[data-turn-edit] textarea'), 'My change.');
      const asked = t.requests.length; seen('visible'); await t.act(async () => { t.w.document.dispatchEvent(new t.w.Event('visibilitychange')); });
      await t.waitFor(() => t.requests.slice(asked).some((r) => r.url === '/api/chat' && r.body?.follow), { what: 'the page to listen' });
      s.open(); await t.waitFor(() => p.st.records.values().next().value.summary.state === 'saved', { what: 'the summary' }); await t.settle(200);
      await t.reload(); await t.waitFor(() => t.bubbles().length === 1 || t.q('[data-turn-edit]')); await t.settle(300);
      assert.ok(t.q('[data-turn-edit]'), 'SAYS: ' + t.q('[data-set-aside]')?.textContent); assert.equal(t.q('[data-turn-edit] textarea').value, 'My change.');
    });
  } finally { s.open(); } // a held answer would keep this file alive until its time limit
});

test('B6 both ways to the answers fail: the file is shown', async () => {
  const y = yest(), p = play({ days: { [y]: [{ xid: ID1, time: '09:12', me: 'In the file.', assistant: 'S.' }] } }), h = p.handle;
  p.handle = (u, m, b) => (b?.read ? { status: 403, json: {} } : /exchanges/.test(u) ? { status: 500, json: {} } : h(u, m, b));
  await diary(p, async (t) => { await t.click(t.q('[data-day-before]')); await t.settle(400); assert.equal(JSON.stringify(t.bubbles()), '["In the file."]'); });
});

test('B7 there is no page any more that shows unsaved words after a sign-out', async () => {
  await onPage({ hash: '#/chat', handler: () => undefined }, async (t) => { assert.equal((await t.ssr('/src/v2/shell/GetIn.tsx')).WordsLeftScreen, undefined); });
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
  await onPage({ hash: '#/diary', handler: answerOf(p, net) }, async (t) => {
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
  await onPage({ handler: () => undefined }, async (t) => {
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
  await onPage({ hash: '#/chat', handler: () => undefined }, async (t) => {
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
