'use strict';
// sbstndalton/noevia#2952: the parts of a Node turn's wait on an open approval card after its client left
// (chat-card-wait.cjs). The turn itself is driven in chat-interrupted-turn-679.test.cjs. Synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { createCardWait, createTurnMarks, endsWithUser, cardOf, CARD_FIELDS, MAX_CARD_TEXT, MAX_CARD } = require('./chat-card-wait.cjs');

const later = (ms = 5) => new Promise((r) => setTimeout(r, ms));
/** A registry wait: resolves with answer(), or 'aborted' when its signal aborts (the question withdrawn). */
function question() {
  let settle;
  const q = { asked: 0, withdrawn: false, signal: null };
  q.ask = (signal) => new Promise((resolve) => {
    q.asked += 1; q.signal = signal;
    if (signal.aborted) { q.withdrawn = true; resolve('aborted'); return; }
    settle = resolve;
    signal.addEventListener('abort', () => { q.withdrawn = true; resolve('aborted'); }, { once: true });
  });
  q.answer = (decision) => settle(decision);
  return q;
}
const keepAt = (state) => ({ position: async () => state.at, withdrawn: () => state.gone === true, waiting: () => { state.waiting = (state.waiting || 0) + 1; } });

test('a client that leaves while no card is open stops the turn at once', () => {
  const turn = new AbortController();
  const wait = createCardWait({ turn });
  assert.equal(wait.left(), false);
  wait.clientLeft();
  assert.equal(turn.signal.aborted, true);
  assert.equal(wait.left(), true);
  assert.equal(wait.holding(), false);
});

test('a card answered while the client is there is the registry\'s own decision, and the turn goes on', async () => {
  for (const decision of ['approve', 'deny', 'timeout', 'unavailable']) {
    const turn = new AbortController(), wait = createCardWait({ turn }), q = question(), state = { at: 1 };
    const got = wait.decide({ ask: q.ask, keep: keepAt(state) });
    await later();
    q.answer(decision);
    assert.equal(await got, decision);
    wait.callDone();
    assert.equal(turn.signal.aborted, false, 'the turn was not stopped');
    assert.equal(state.waiting, undefined);
  }
});

test('the client leaves while the card is open: the wait is kept, an approval at the unchanged position runs one call, then the turn stops', async () => {
  const turn = new AbortController(), wait = createCardWait({ turn }), q = question(), state = { at: 3 };
  const got = wait.decide({ ask: q.ask, keep: keepAt(state) });
  await later();
  wait.clientLeft();
  wait.clientLeft();
  await later();
  assert.deepEqual({ withdrawn: q.withdrawn, stopped: turn.signal.aborted, waiting: state.waiting, holding: wait.holding() },
    { withdrawn: false, stopped: false, waiting: 1, holding: true });
  q.answer('approve');
  assert.equal(await got, 'approve');
  assert.equal(turn.signal.aborted, false, 'the turn runs the approved call');
  assert.equal(wait.holding(), true);
  wait.callDone();
  assert.equal(turn.signal.aborted, true, 'and then ends');
  assert.equal(wait.holding(), false);
});

test('confirm: a call approved after leaving is checked again right before it runs (position, newer turn, deleted chat, stopped turn)', async () => {
  const changes = {
    'unchanged': [() => {}, true],
    'the transcript moved on': [(state) => { state.at = 4; }, false],
    'the transcript cannot be read': [(state) => { state.at = null; }, false],
    'a newer turn or a deleted chat': [(state) => { state.gone = true; }, false],
    'the turn was stopped': [(_state, turn) => { turn.abort(); }, false],
  };
  for (const [name, [change, runs]] of Object.entries(changes)) {
    const turn = new AbortController(), wait = createCardWait({ turn }), q = question(), state = { at: 3 };
    const got = wait.decide({ ask: q.ask, keep: keepAt(state) });
    await later();
    wait.clientLeft();
    q.answer('approve');
    assert.equal(await got, 'approve', name);
    change(state, turn); // during the caller's own awaits, after the approval was accepted
    assert.equal(await wait.confirm(), runs, name);
    assert.equal(turn.signal.aborted, !runs, `${name}: a stale call stops the turn`);
    assert.equal(wait.holding(), runs, name);
    if (runs) { assert.equal(await wait.confirm(), true, 'asked twice is the same answer'); wait.callDone(); assert.equal(turn.signal.aborted, true); }
  }
  // A call that was not approved after leaving has nothing more to check; a stopped turn runs nothing.
  const turn = new AbortController(), wait = createCardWait({ turn });
  assert.equal(await wait.confirm(), true);
  turn.abort();
  assert.equal(await wait.confirm(), false);
});

test('answered after the client left with anything but an approval at the turn\'s own position: stopped, nothing to run', async () => {
  const cases = [
    ['declined', 'deny', {}],
    ['timed out', 'timeout', {}],
    ['the registry could not be asked', 'unavailable', {}],
    ['the transcript grew', 'approve', { at: 4 }],
    ['the transcript no longer ends with the message', 'approve', { at: null }],
    ['a newer turn or a deleted chat', 'approve', { gone: true }],
  ];
  for (const [name, decision, change] of cases) {
    const turn = new AbortController(), wait = createCardWait({ turn, watchMs: 60000 }), q = question(), state = { at: 3 };
    const got = wait.decide({ ask: q.ask, keep: keepAt(state) });
    await later();
    wait.clientLeft();
    Object.assign(state, change);
    q.answer(decision);
    assert.equal(await got, 'aborted', name);
    assert.equal(turn.signal.aborted, true, name);
  }
  // The message was not the last entry when the card opened: a late approval runs nothing (fail-safe).
  const turn = new AbortController(), wait = createCardWait({ turn }), q = question(), state = { at: null };
  const got = wait.decide({ ask: q.ask, keep: keepAt(state) });
  await later();
  wait.clientLeft();
  state.at = 3;
  q.answer('approve');
  assert.equal(await got, 'aborted');
  // The position could not be read at all.
  const t2 = new AbortController(), w2 = createCardWait({ turn: t2 }), q2 = question();
  const got2 = w2.decide({ ask: q2.ask, keep: { position: async () => { throw new Error('store down'); }, withdrawn: () => false } });
  await later();
  w2.clientLeft();
  q2.answer('approve');
  assert.equal(await got2, 'aborted');
});

test('a waiting card is withdrawn when its chat is deleted or a newer turn starts, without any answer', async (t) => {
  // The watch never keeps the process alive by itself (unref), so the test holds the event loop meanwhile.
  const alive = setInterval(() => {}, 1000);
  t.after(() => clearInterval(alive));
  const turn = new AbortController(), wait = createCardWait({ turn, watchMs: 10 }), q = question(), state = { at: 1 };
  const got = wait.decide({ ask: q.ask, keep: keepAt(state) });
  await later();
  wait.clientLeft();
  await later(40);
  assert.equal(q.withdrawn, false, 'kept while nothing changed');
  state.gone = true;
  assert.equal(await got, 'aborted');
  assert.equal(q.withdrawn, true, 'the question was withdrawn at the registry');
  assert.equal(turn.signal.aborted, true);
});

test('a turn that cannot check a late answer (no record) withdraws its card when the client leaves, as before', async () => {
  const turn = new AbortController(), wait = createCardWait({ turn }), q = question();
  const got = wait.decide({ ask: q.ask, keep: null });
  await later();
  wait.clientLeft();
  assert.equal(await got, 'aborted');
  assert.equal(q.withdrawn, true);
  assert.equal(turn.signal.aborted, true);
  // A card asked after the client left (or after the held call ended the turn) is not waited for.
  const q2 = question();
  assert.equal(await wait.decide({ ask: q2.ask, keep: keepAt({ at: 1 }) }), 'aborted');
  assert.equal(q2.signal.aborted, true);
});

test('a second card in the round of a call approved after leaving is not waited for', async () => {
  const turn = new AbortController(), wait = createCardWait({ turn }), q = question(), state = { at: 1 };
  const got = wait.decide({ ask: q.ask, keep: keepAt(state) });
  await later();
  wait.clientLeft();
  q.answer('approve');
  assert.equal(await got, 'approve');
  wait.callDone();
  const q2 = question();
  assert.equal(await wait.decide({ ask: q2.ask, keep: keepAt(state) }), 'aborted');
});

test('turn marks: a newer turn in the same chat of the same account makes the older one stale, and stays so after it ends', () => {
  const marks = createTurnMarks();
  const old = marks.start('qa-user', 'qa-chat-1');
  const otherChat = marks.start('qa-user', 'qa-chat-2');
  const otherUser = marks.start('qa-user-2', 'qa-chat-1');
  assert.ok(old.latest() && otherChat.latest() && otherUser.latest());
  const newer = marks.start('qa-user', 'qa-chat-1');
  assert.deepEqual([old.latest(), newer.latest(), otherChat.latest(), otherUser.latest()], [false, true, true, true]);
  old.end();
  assert.equal(newer.latest(), true, 'an older turn ending does not remove the newer mark');
  newer.end();
  assert.equal(old.latest(), false, 'stale for good');
  otherChat.end(); otherUser.end();
  assert.equal(marks.size(), 0, 'an entry lives only while its turn does');
  assert.equal(marks.start('', 'qa-chat'), null);
  assert.equal(marks.start('qa-user', ''), null);
  assert.equal(marks.start(undefined, 'qa-chat'), null);
});

test('endsWithUser: the length only while the last entry is that user message', async () => {
  const of = (history) => ({ read: async () => ({ history, exists: true }) });
  assert.equal(await endsWithUser(of([{ role: 'user', content: 'a' }]), 'c', 'a'), 1);
  assert.equal(await endsWithUser(of([{ role: 'user', content: 'a' }, { role: 'assistant', content: 'b' }, { role: 'user', content: 'a' }]), 'c', 'a'), 3);
  assert.equal(await endsWithUser(of([{ role: 'user', content: 'a' }, { role: 'assistant', content: 'a' }]), 'c', 'a'), null);
  assert.equal(await endsWithUser(of([{ role: 'user', content: 'other' }]), 'c', 'a'), null);
  assert.equal(await endsWithUser(of([]), 'c', 'a'), null);
  assert.equal(await endsWithUser(of(null), 'c', 'a'), null);
  assert.equal(await endsWithUser({ read: async () => { throw new Error('store down'); } }, 'c', 'a'), null);
  assert.equal(await endsWithUser({}, 'c', 'a'), null);
  assert.equal(await endsWithUser(of([{ role: 'user', content: 'a' }]), '', 'a'), null);
  assert.equal(await endsWithUser(of([{ role: 'user', content: 'a' }]), 'c', undefined), null);
});

test('cardOf: the tool_pending event\'s own fields within the registry\'s caps, never anything else', () => {
  const event = { type: 'tool_pending', id: 'ap-1', index: 2, name: 'synthetic_append', args: '{"name":"qa.md"}', target: 'Synthetic/qa.md', targetKind: 'drive',
    server: 'qa-server', repeatOf: true, once: true, provenance: [{ field: 'text', source: 'qa' }], binding: { user: 'qa-user' }, secret: 'never' };
  const card = cardOf(event);
  assert.deepEqual(Object.keys(card).sort(), [...CARD_FIELDS].sort());
  assert.equal(card.binding, undefined);
  assert.deepEqual(cardOf({ id: 'ap-1', name: 'x', args: '{}' }), { id: 'ap-1', name: 'x', args: '{}' });
  assert.equal(cardOf({ id: 'ap-1', name: 'x', args: 'a'.repeat(MAX_CARD_TEXT + 1) }), null, 'a text field over the cap: not kept');
  assert.ok(cardOf({ id: 'ap-1', name: 'x', args: 'a'.repeat(MAX_CARD_TEXT) }));
  assert.equal(cardOf({ id: 'ap-1', name: 'x', args: 'a'.repeat(MAX_CARD_TEXT), target: 'b'.repeat(MAX_CARD - MAX_CARD_TEXT) }), null, 'too large in all: not kept');
  assert.equal(cardOf({ id: 'ap-1', name: 'x', args: 'é'.repeat(MAX_CARD_TEXT / 2 + 1) }), null, 'the caps are bytes');
  for (const bad of [null, undefined, 'x', [], { name: 'x' }, { id: '' }, { id: 7 }]) assert.equal(cardOf(bad), null);
});

test('async withdrawn() is awaited with { fresh: true } in decide() and confirm() and polled without overlap in watch', async (t) => {
  // decide() awaits async withdrawn({ fresh: true }) returning true -> aborts instead of approving.
  {
    const turn = new AbortController(), wait = createCardWait({ turn, watchMs: 60000 }), q = question();
    const seen = [];
    const got = wait.decide({
      ask: q.ask,
      keep: {
        position: async () => 2,
        withdrawn: async (opts) => { seen.push(opts); await later(10); return true; },
      },
    });
    await later();
    wait.clientLeft();
    q.answer('approve');
    assert.equal(await got, 'aborted');
    assert.equal(turn.signal.aborted, true);
    assert.deepEqual(seen, [{ fresh: true }]);
  }

  // confirm() awaits async withdrawn({ fresh: true }) returning true -> returns false and aborts.
  {
    const turn = new AbortController(), wait = createCardWait({ turn, watchMs: 60000 }), q = question();
    let deleted = false;
    const seen = [];
    const got = wait.decide({
      ask: q.ask,
      keep: {
        position: async () => 2,
        withdrawn: async (opts) => { seen.push(opts); await later(5); return deleted; },
      },
    });
    await later();
    wait.clientLeft();
    q.answer('approve');
    assert.equal(await got, 'approve');
    deleted = true;
    assert.equal(await wait.confirm(), false);
    assert.equal(turn.signal.aborted, true);
    assert.deepEqual(seen, [{ fresh: true }, { fresh: true }]);
  }

  // watch does not overlap slow async withdrawn() calls and aborts as soon as withdrawn resolves true.
  {
    const alive = setInterval(() => {}, 1000);
    t.after(() => clearInterval(alive));
    const turn = new AbortController(), wait = createCardWait({ turn, watchMs: 10 }), q = question();
    let inFlight = 0, maxConcurrent = 0, calls = 0, releaseFirst;
    const first = new Promise((r) => { releaseFirst = r; });
    const got = wait.decide({
      ask: q.ask,
      keep: {
        position: async () => 2,
        withdrawn: async () => {
          calls += 1;
          inFlight += 1;
          maxConcurrent = Math.max(maxConcurrent, inFlight);
          try {
            if (calls === 1) { await first; return false; }
            return true;
          } finally { inFlight -= 1; }
        },
      },
    });
    await later();
    wait.clientLeft();
    await later(50);
    assert.equal(calls, 1, 'watch must not overlap slow async withdrawn checks');
    assert.equal(maxConcurrent, 1);
    releaseFirst();
    assert.equal(await got, 'aborted');
    assert.equal(q.withdrawn, true);
    assert.equal(maxConcurrent, 1);
  }
});
