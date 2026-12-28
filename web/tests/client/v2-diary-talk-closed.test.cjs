'use strict';
// The Diary's conversation at its two edges: when it is closed while an answer runs, and when a failed answer is asked for again at once. A played server and a played
// clock, so that nothing here depends on how fast the machine is; made-up text only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { diary, play } = require('./v2-diary-talk-kit.cjs');

const DAY = '2026-12-28';
const shelf = () => { const rows = new Map(); return { rows, getItem: (k) => rows.get(k) ?? null, setItem: (k, v) => { rows.set(k, v); }, removeItem: (k) => { rows.delete(k); } }; };
const gate = () => { let open; const held = new Promise((r) => { open = r; }); return { held, open }; };

test('a closed talk (signed out, another account) stops listening; words still on their way are not cut off, and nothing keeps running after them', async () => {
  await diary(play(), async (t) => {
    for (const sentYet of [true, false]) {
      const timers = new Set(), told = [], store = shelf(), { held, open } = gate(); let cut = null, reads = 0;
      const clock = { now: () => new Date(), later: (_run, ms) => { const timer = { ms }; timers.add(timer); return timer; }, cancel: (timer) => { timers.delete(timer); } };
      const api = { records: async () => { reads += 1; return { rows: [], all: true }; }, text: async () => '', words: async () => ({ kind: 'saved' }), stop: async () => { told.push('stop'); return true; }, edit: async () => 'saved',
        async *answer(_ask, signal) { cut = signal; if (!sentYet) await held; yield { type: 'saved', part: 'words' }; if (sentYet) await new Promise((r) => { signal.addEventListener('abort', r); }); } };
      const talk = new t.data.DiaryTalk('u1', DAY, api, store, clock);
      assert.ok(talk.send('Made-up words.')); await t.settle(20); assert.equal(cut.aborted, false); assert.equal(timers.size, 1, 'it listens, with an end to it');
      const before = [...store.rows.values()].join(), read = reads; talk.close(); await t.settle(20);
      if (!sentYet) { assert.equal(cut.aborted, false, 'HIS WORDS ARE CUT OFF ON THEIR WAY'); open(); await t.settle(20); }
      assert.equal(cut.aborted, true, 'nobody listens any more'); assert.deepEqual([...timers], [], 'no timer is left'); assert.equal([...store.rows.values()].join(), before, 'a closed talk writes nothing');
      assert.deepEqual(told, [], 'the answer itself is not stopped by it'); assert.equal(reads, read, 'and the day is not read again');
    }
  });
});

test('Try again pressed while the line of the failed answer is still open: it is asked again right after, once', async () => {
  await diary(play(), async (t) => {
    const asked = [], { held, open } = gate();
    const api = { records: async () => ({ rows: [], all: true }), text: async () => '', words: async () => ({ kind: 'saved' }), stop: async () => true, edit: async () => 'saved',
      async *answer(ask) { asked.push(ask.exchangeId); yield { type: 'saved', part: 'words' }; if (asked.length === 1) { yield { type: 'answer_failed', code: 'modelFailed' }; await held; } else yield { type: 'done' }; } };
    const talk = new t.data.DiaryTalk('u1', DAY, api, shelf(), { now: () => new Date(), later: () => ({}), cancel: () => {} });
    assert.ok(talk.send('Made-up words.')); await t.settle(20); const id = asked[0]; assert.equal(talk.get().turns.find((x) => x.id === id).answerState, 'failed');
    talk.retry(id); talk.retry(id); await t.settle(20); assert.equal(asked.length, 1, 'not twice at the same time');
    open(); await t.settle(40); assert.deepEqual(asked, [id, id], 'THE PRESS IS LOST'); talk.close();
  });
});

test('the button "Try again" itself, pressed while the line of the failed answer is still open: it can be pressed, and the press counts once', async () => {
  const p = play(), { held, open } = gate(); p.st.next.push({ fail: { code: 'modelFailed' } });
  const real = p.handle; let lines = 0;
  p.handle = (url, method, body) => { const out = real(url, method, body); if (!out?.events || body.follow || lines++) return out;
    return { ...out, events: (async function* () { for await (const ev of out.events) { if (ev.type === 'done') await held; yield ev; } })() }; };
  await diary(p, async (t) => {
    await t.write('Made-up words.'); await t.waitFor(() => t.q('[data-no-answer]')); const button = await t.waitFor(() => t.byText('button', 'Try again'));
    assert.equal(button.disabled, false, 'THE BUTTON IS OFF IN JUST THAT MOMENT'); assert.equal(p.st.asked.length, 1); await t.click(button); await t.settle(50); assert.equal(p.st.asked.length, 1, 'not beside the open line');
    open(); await t.settle(400); assert.equal(p.st.asked.length, 2, 'asked once more, and only once');
  }).finally(open);
});
