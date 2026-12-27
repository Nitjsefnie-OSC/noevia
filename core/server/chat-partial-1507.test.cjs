'use strict';
// #1507: the partial reply is saved every few seconds, bounded, overwritten in place, cleared when the
// reply ends, and offered to the client only while no reply runs. Synthetic events and temp folders only.
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { createTurnRecord } = require('./chat-interrupted-turn.cjs');
const partial = require('./chat-partial.cjs');

const temps = [];
const temp = () => { const d = fs.mkdtempSync(path.join(os.tmpdir(), 'chat-partial-1507-')); temps.push(d); return d; };
test.after(() => { for (const d of temps) fs.rmSync(d, { recursive: true, force: true }); });
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test('the partial keeps thinking written before any answer, and marks the turn interrupted', () => {
  const record = createTurnRecord();
  record.observe({ type: 'reasoning', text: 'Counting the words.' });
  const thinking = record.partialEntry();
  assert.deepEqual({ role: thinking.role, content: thinking.content, reasoning: thinking.reasoning, interrupted: thinking.interrupted },
    { role: 'assistant', content: '', reasoning: 'Counting the words.', interrupted: true });

  const answered = createTurnRecord();
  answered.observe({ type: 'meta', route: 'fast', routing: { route: 'local', reason: 'x' } });
  answered.observe({ type: 'delta', text: 'Four words.' });
  const text = answered.partialEntry();
  assert.equal(text.content, 'Four words.');
  assert.equal(text.model, 'Assistant · Auto (fast)');
  assert.equal(text.interrupted, true);
});

test('#4713: the kept reply holds the model, the time and the figures that the page showed', () => {
  const record = createTurnRecord({ now: () => 0 });
  record.observe({ type: 'meta', model: 'qa-model', route: 'fast' });
  record.observe({ type: 'delta', text: 'answer' });
  record.observe({ type: 'usage', completionTokens: 171, elapsedMs: 8150, drafted: 200, accepted: 198, contextUsed: 900, contextSize: 32768 });
  const entry = JSON.parse(JSON.stringify(record.assistantEntry()));
  assert.equal(entry.model, 'Auto (fast) · qa-model');
  assert.deepEqual(entry.stats, { completionTokens: 171, elapsedMs: 8150, mtpRate: 0.99, contextUsed: 900, contextSize: 32768 });
  record.observe({ type: 'meta', model: 'picked-model' });
  assert.equal(record.assistantEntry().model, 'picked-model');
});

test('a reply with nothing to keep, or one that failed, has no partial', () => {
  assert.equal(createTurnRecord().partialEntry(), null, 'nothing was written');
  const failed = createTurnRecord();
  failed.observe({ type: 'reasoning', text: 'thinking' });
  failed.observe({ type: 'error', text: 'boom' });
  assert.equal(failed.partialEntry(), null, 'a failed reply is not kept');
});

test('tool steps the reply had taken are part of its partial', () => {
  const record = createTurnRecord();
  record.observe({ type: 'tool', index: 0, name: 'search', args: '{"q":"x"}' });
  record.observe({ type: 'tool_result', index: 0, name: 'search', text: 'ok' });
  const entry = record.partialEntry();
  assert.equal(entry.toolCalls.length, 1);
  assert.equal(entry.toolCalls[0].status, 'done');
});

test('saves repeat in place while the reply runs, and finish() clears the file', async () => {
  const dir = temp();
  const record = createTurnRecord();
  const saves = partial.startPartialSaves({ dir, chatId: 'c-1', record, everyMs: 5 });
  record.observe({ type: 'delta', text: 'first ' });
  await wait(30);
  assert.equal(partial.readPartial(dir, 'c-1').content, 'first ');
  record.observe({ type: 'delta', text: 'second' });
  await wait(30);
  assert.equal(partial.readPartial(dir, 'c-1').content, 'first second', 'the same file is overwritten with the newer text');
  assert.equal(fs.readdirSync(path.join(dir, 'chat-partials')).filter((f) => f.endsWith('.json')).length, 1, 'one file per chat, not one per save');
  assert.equal(partial.partialFor(dir, 'c-1'), null, 'not offered while the reply still runs');
  saves.finish();
  assert.equal(partial.readPartial(dir, 'c-1'), null, 'cleared when the reply ends');
  saves.finish();
});

test('a saved partial is not offered while its reply runs, and is offered once it has ended', async () => {
  const dir = temp();
  const record = createTurnRecord();
  record.observe({ type: 'delta', text: 'kept' });
  const saves = partial.startPartialSaves({ dir, chatId: 'c-2', record, everyMs: 1000 });
  // Written by an earlier process (a restart), not by this running reply.
  fs.mkdirSync(path.join(dir, 'chat-partials'), { recursive: true });
  fs.writeFileSync(partial.fileFor(dir, 'c-2'), JSON.stringify({ role: 'assistant', content: 'from before', interrupted: true }));
  assert.equal(partial.partialFor(dir, 'c-2'), null, 'a running reply hides the stored partial');
  saves.finish();
  assert.equal(partial.partialFor(dir, 'c-2'), null, 'finish clears the stored partial too');
  fs.writeFileSync(partial.fileFor(dir, 'c-2'), JSON.stringify({ role: 'assistant', content: 'after restart', interrupted: true }));
  assert.equal(partial.partialFor(dir, 'c-2').content, 'after restart', 'a restart leaves no active reply, so the partial is offered');
});

test('the saved text is bounded to the newest characters and says so', async () => {
  const dir = temp();
  const record = createTurnRecord();
  record.observe({ type: 'delta', text: 'a'.repeat(partial.PARTIAL_CAP_CHARS) + 'END' });
  const saves = partial.startPartialSaves({ dir, chatId: 'c-3', record, everyMs: 5 });
  await wait(30);
  const stored = partial.readPartial(dir, 'c-3');
  saves.finish();
  assert.equal(stored.content.length, partial.PARTIAL_CAP_CHARS, 'the file keeps at most the cap');
  assert.ok(stored.content.endsWith('END'), 'the newest characters are the ones kept');
  assert.equal(stored.truncated, true);
});

test('a partial belongs to the workspace it was written in', async () => {
  const mine = temp(), theirs = temp();
  const record = createTurnRecord();
  record.observe({ type: 'delta', text: 'private text' });
  const saves = partial.startPartialSaves({ dir: mine, chatId: 'shared-id', record, everyMs: 5 });
  await wait(25);
  saves.finish();
  fs.mkdirSync(path.join(mine, 'chat-partials'), { recursive: true });
  fs.writeFileSync(partial.fileFor(mine, 'shared-id'), JSON.stringify({ role: 'assistant', content: 'private text', interrupted: true }));
  assert.equal(partial.readPartial(theirs, 'shared-id'), null, 'the same chat id in another workspace sees nothing');
  assert.notEqual(partial.fileFor(mine, 'shared-id'), partial.fileFor(theirs, 'shared-id'));
});

test('a transcript save supersedes a stored partial, except while a reply runs', () => {
  const dir = temp();
  fs.mkdirSync(path.join(dir, 'chat-partials'), { recursive: true });
  fs.writeFileSync(partial.fileFor(dir, 'c-6'), JSON.stringify({ role: 'assistant', content: 'old', interrupted: true }));
  const record = createTurnRecord();
  const running = partial.startPartialSaves({ dir, chatId: 'c-7', record, everyMs: 1000 });
  fs.writeFileSync(partial.fileFor(dir, 'c-7'), JSON.stringify({ role: 'assistant', content: 'live', interrupted: true }));
  partial.supersedePartial(dir, 'c-7');
  assert.equal(partial.readPartial(dir, 'c-7').content, 'live', 'a save during a running reply keeps the live partial');
  running.finish();
  partial.supersedePartial(dir, 'c-6');
  assert.equal(partial.readPartial(dir, 'c-6'), null, 'a saved transcript supersedes the old partial');
});

// sbstndalton/noevia#1071: each save records which container start wrote it, so another process can
// tell a running reply from one a crash cut off. The marker never reaches the client.
test('a running reply\'s partial carries this start\'s marker, which the history never shows', async () => {
  const dir = temp();
  const record = createTurnRecord();
  record.observe({ type: 'delta', text: 'streaming' });
  const saves = partial.startPartialSaves({ dir, chatId: 'qa-marker', record, everyMs: 5 });
  await wait(30);
  const stored = partial.readPartial(dir, 'qa-marker');
  assert.match(partial.START_ID, /^[0-9a-f]{32}$/);
  assert.deepEqual(stored.running, { start: partial.START_ID }, 'the file says which start is running it');
  assert.equal(stored.interrupted, true);
  assert.equal(partial.partialFor(dir, 'qa-marker'), null, 'this process still hides it with its own set');
  saves.finish();
  assert.equal(fs.existsSync(partial.fileFor(dir, 'qa-marker')), false, 'an ended reply leaves no marker behind');
});

test('after a crash the partial is offered as interrupted, without the dead start\'s marker', () => {
  const dir = temp();
  fs.mkdirSync(path.join(dir, 'chat-partials'), { recursive: true });
  // Left by the previous container start, which died mid-reply (no finish()).
  const before = 'f'.repeat(32);
  assert.notEqual(before, partial.START_ID);
  fs.writeFileSync(partial.fileFor(dir, 'qa-crash'), JSON.stringify({ role: 'assistant', content: 'cut off', interrupted: true, running: { start: before } }));
  const offered = partial.partialFor(dir, 'qa-crash');
  assert.deepEqual(offered, { role: 'assistant', content: 'cut off', interrupted: true });
  assert.equal('running' in offered, false);
  assert.deepEqual(partial.readPartial(dir, 'qa-crash').running, { start: before }, 'the file itself is left as it was');
});

// sbstndalton/noevia#2146: an unremovable partial (here: a folder that refuses the unlink) must not keep
// this start's running marker once its reply has ended, or the Rust front's history hides it as running.
const asRoot = typeof process.getuid === 'function' && process.getuid() === 0;
const quietErrors = (fn) => {
  const logged = [], original = console.error;
  console.error = (...args) => { logged.push(args.join(' ')); };
  try { return { result: fn(), logged }; } finally { console.error = original; }
};

test('#2146: a finished reply whose partial cannot be removed loses its running marker and is offered', { skip: asRoot && 'root ignores folder permissions' }, async () => {
  const dir = temp();
  const record = createTurnRecord();
  record.observe({ type: 'delta', text: 'qa unremovable' });
  const saves = partial.startPartialSaves({ dir, chatId: 'qa-stuck', record, everyMs: 5 });
  await wait(30);
  assert.deepEqual(partial.readPartial(dir, 'qa-stuck').running, { start: partial.START_ID });
  const folder = path.join(dir, 'chat-partials');
  fs.chmodSync(folder, 0o555);
  try {
    const { logged } = quietErrors(() => saves.finish());
    assert.equal(fs.existsSync(partial.fileFor(dir, 'qa-stuck')), true, 'the folder refused the unlink');
    const stored = partial.readPartial(dir, 'qa-stuck');
    assert.equal('running' in stored, false, 'no marker for another process to take as a running reply');
    assert.equal(stored.content, 'qa unremovable');
    assert.equal(stored.interrupted, true);
    assert.deepEqual(partial.partialFor(dir, 'qa-stuck'), stored, 'offered as an interrupted reply');
    assert.ok(logged.some((line) => /could not remove a finished reply's partial/.test(line)), 'the failure is logged as an error');
    assert.deepEqual(fs.readdirSync(folder).filter((f) => f.endsWith('.tmp')), [], 'no temp file left behind');
  } finally {
    fs.chmodSync(folder, 0o755);
  }
});

test('#2146: endPartial says what it did, and logs loudly when even the rewrite fails', { skip: asRoot && 'root ignores file permissions' }, () => {
  const dir = temp();
  const folder = path.join(dir, 'chat-partials');
  fs.mkdirSync(folder, { recursive: true });
  const file = partial.fileFor(dir, 'qa-end');
  const marked = JSON.stringify({ content: 'qa', interrupted: true, running: { start: partial.START_ID } });
  fs.writeFileSync(file, marked);
  assert.equal(quietErrors(() => partial.endPartial(dir, 'qa-end')).result, 'cleared');
  assert.equal(fs.existsSync(file), false);
  assert.equal(quietErrors(() => partial.endPartial(dir, 'qa-end')).result, 'cleared', 'nothing to remove is fine');

  fs.writeFileSync(file, JSON.stringify({ content: 'qa', interrupted: true }));
  fs.chmodSync(folder, 0o555);
  try {
    assert.equal(quietErrors(() => partial.endPartial(dir, 'qa-end')).result, 'kept', 'no marker: left as it is');
    fs.chmodSync(folder, 0o755);
    fs.writeFileSync(file, marked);
    fs.chmodSync(file, 0o444);
    fs.chmodSync(folder, 0o555);
    const { result, logged } = quietErrors(() => partial.endPartial(dir, 'qa-end'));
    assert.equal(result, 'stuck');
    assert.ok(logged.some((line) => /could not rewrite a finished reply's partial/.test(line)), logged.join('\n'));
    assert.deepEqual(partial.readPartial(dir, 'qa-end').running, { start: partial.START_ID });
  } finally {
    fs.chmodSync(folder, 0o755);
    try { fs.chmodSync(file, 0o644); } catch { /* removed */ }
  }
});

test('the start id comes from the supervisor when it is well formed', () => {
  const { execFileSync } = require('node:child_process');
  const read = (value) => execFileSync(process.execPath, ['-e', 'process.stdout.write(require(process.argv[1]).START_ID)', require.resolve('./chat-partial.cjs')],
    { env: { ...process.env, NOEVIA_START_ID: value }, encoding: 'utf8' });
  const given = '0123456789abcdef0123456789abcdef';
  assert.equal(read(given), given);
  for (const bad of ['', 'short', given.toUpperCase(), `${given}0`, `../${given}`]) {
    const made = read(bad);
    assert.match(made, /^[0-9a-f]{32}$/, bad);
    assert.notEqual(made, bad);
  }
  assert.notEqual(read(''), read(''), 'each process without one makes its own');
});

test('noevia#2977: once the chat is deleted nothing of its reply is written again, by a save or at the end', async () => {
  const dir = temp(), record = createTurnRecord();
  record.observe({ type: 'delta', text: 'Synthetic words.' });
  let deleted = false;
  const saves = partial.startPartialSaves({ dir, chatId: 'c-2977', record, everyMs: 5, deleted: () => deleted });
  await wait(40);
  assert.equal(partial.readPartial(dir, 'c-2977').content, 'Synthetic words.');
  deleted = true;
  fs.rmSync(partial.fileFor(dir, 'c-2977'));
  await wait(40);
  assert.equal(partial.readPartial(dir, 'c-2977'), null, 'no save brings it back');
  saves.finish({ keep: record.partialEntry() });
  assert.equal(partial.readPartial(dir, 'c-2977'), null, 'nor does the end of the turn');
});

test('noevia#2977: a delete is looked for between two saves too', async () => {
  const dir = temp(), record = createTurnRecord();
  let asked = 0;
  const saves = partial.startPartialSaves({ dir, chatId: 'c-2977-w', record, everyMs: 60000, watchMs: 5, deleted: () => { asked += 1; return asked >= 3; } });
  await wait(80);
  assert.equal(asked, 3, 'asked until the chat is deleted, then no more');
  saves.finish();
});

test('noevia#2977: async deleted check does not stack overlapping watch ticks and stops once deleted', async () => {
  const dir = temp(), record = createTurnRecord();
  record.observe({ type: 'delta', text: 'Synthetic words.' });
  let inFlight = 0, maxConcurrent = 0, calls = 0;
  let releaseFirst;
  const firstPending = new Promise((resolve) => { releaseFirst = resolve; });
  const saves = partial.startPartialSaves({
    dir,
    chatId: 'c-2977-async',
    record,
    everyMs: 60000,
    watchMs: 5,
    deleted: async () => {
      calls += 1;
      inFlight += 1;
      maxConcurrent = Math.max(maxConcurrent, inFlight);
      try {
        if (calls === 1) {
          await firstPending;
          return false;
        }
        return true;
      } finally {
        inFlight -= 1;
      }
    },
  });
  await wait(45);
  assert.equal(calls, 1, 'overlapping ticks must not start a second check while one is in flight');
  assert.equal(maxConcurrent, 1);
  releaseFirst();
  await wait(45);
  assert.equal(calls, 2, 'stops polling once async check confirms deleted');
  assert.equal(maxConcurrent, 1);
  saves.finish({ keep: record.partialEntry() });
  assert.equal(partial.readPartial(dir, 'c-2977-async'), null, 'confirmed delete prevents keep write at finish');
});

test('noevia#2977: finish({ keep }) awaits async deleted: () => true without writing partial even before watchMs fires', async () => {
  const dir = temp(), record = createTurnRecord();
  record.observe({ type: 'delta', text: 'Synthetic words.' });
  const saves = partial.startPartialSaves({
    dir,
    chatId: 'c-2977-finish-del',
    record,
    everyMs: 60000,
    watchMs: 60000,
    deleted: async () => true,
  });
  await saves.finish({ keep: record.partialEntry() });
  assert.equal(partial.readPartial(dir, 'c-2977-finish-del'), null, 'async deleted: true must prevent keep write');
});

test('noevia#2977: finish({ keep }) handles rejecting async deleted without unhandled rejection and honors pre-checked deleted override', async (t) => {
  const unhandled = [];
  const onUnhandled = (err) => unhandled.push(err);
  process.on('unhandledRejection', onUnhandled);
  t.after(() => process.off('unhandledRejection', onUnhandled));

  const dir = temp(), record = createTurnRecord();
  record.observe({ type: 'delta', text: 'Synthetic keep.' });
  const saves = partial.startPartialSaves({
    dir,
    chatId: 'c-2977-finish-busy',
    record,
    everyMs: 60000,
    watchMs: 60000,
    deleted: async () => { throw new Error('PROJECTS_BUSY'); },
  });
  await saves.finish({ keep: record.partialEntry() });
  await wait(20);
  assert.equal(unhandled.length, 0, 'rejecting async deleted must not trigger unhandledRejection');
  assert.equal(partial.readPartial(dir, 'c-2977-finish-busy')?.content, 'Synthetic keep.');

  // Pre-checked deleted boolean avoids redundant async calls in finish({ keep, deleted }).
  let called = 0;
  const preChecked = partial.startPartialSaves({
    dir,
    chatId: 'c-2977-finish-override',
    record,
    everyMs: 60000,
    watchMs: 60000,
    deleted: async () => { called += 1; return false; },
  });
  await preChecked.finish({ keep: record.partialEntry(), deleted: true });
  assert.equal(called, 0, 'pre-checked deleted override must not invoke deleted() again');
  assert.equal(partial.readPartial(dir, 'c-2977-finish-override'), null);
});
