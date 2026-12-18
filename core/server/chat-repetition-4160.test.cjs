'use strict';
// #4160: Node turn recorder keeps the trimmed text and "stopped repeating" note on repetition_loop.
const test = require('node:test');
const assert = require('node:assert/strict');
const { createTurnRecord } = require('./chat-interrupted-turn.cjs');

const NOTE = 'Stopped early because the model started repeating itself. Try again or choose another model.';

test('#4160: createTurnRecord keeps trimmedContent and stopped-repeating note on repetition_loop', () => {
  const unit = 'The quick brown fox jumps over the lazy dog. ';
  const rec = createTurnRecord({ now: () => 1794571200000 });
  rec.observe({ type: 'delta', text: 'Summary:\n' + unit.repeat(96) });
  rec.observe({
    type: 'error',
    code: 'repetition_loop',
    text: NOTE,
    trimmedContent: 'Summary:\nThe quick brown fox jumps over the lazy dog.',
  });
  const entry = rec.assistantEntry();
  assert.ok(entry, 'repetition-cut entry is kept');
  assert.equal(entry.content, 'Summary:\nThe quick brown fox jumps over the lazy dog.');
  assert.equal(entry.error, true);
  assert.equal(entry.failure, NOTE);
  assert.ok(entry.content.split('The quick brown fox jumps over the lazy dog.').length - 1 <= 2);
});

test('#4160 (MED #2): Node assistantEntry JSON matches Rust TurnRecord::assistant_entry byte-for-byte', () => {
  const unit = 'The quick brown fox jumps over the lazy dog. ';
  const rec = createTurnRecord({ now: () => 1794571200000 });
  rec.observe({ type: 'delta', text: 'Summary:\n' + unit.repeat(96) });
  rec.observe({
    type: 'error',
    code: 'repetition_loop',
    repetitionSource: 'content',
    text: NOTE,
    trimmedContent: 'Summary:\nThe quick brown fox jumps over the lazy dog.',
  });
  // Exact JSON string matches Rust `repetition_cut_assistant_entry_matches_node_and_preserves_reasoning_cut_csv_4160`.
  assert.equal(
    JSON.stringify(rec.assistantEntry()),
    JSON.stringify({
      role: 'assistant',
      content: 'Summary:\nThe quick brown fox jumps over the lazy dog.',
      error: true,
      failure: NOTE,
    }),
  );
  // partialEntry() returns null when failed, so chat.cjs finally falls through to assistantEntry().
  assert.equal(rec.partialEntry(), null);
});

test('#4160 (HIGH #1): reasoning-loop cut preserves 300-row CSV content intact', () => {
  const header = 'date,item,qty,price,status,warehouse\n';
  const row = '2026-01-01,widget,0,0.00,pending,warehouse-a\n';
  const csv = header + row.repeat(300);
  const rec = createTurnRecord({ now: () => 1794571200000 });
  rec.observe({ type: 'delta', text: csv });
  rec.observe({
    type: 'error',
    code: 'repetition_loop',
    repetitionSource: 'reasoning',
    text: NOTE,
  });
  const entry = rec.assistantEntry();
  assert.ok(entry);
  assert.equal(entry.content, csv);
  assert.equal(entry.error, true);
  assert.equal(entry.failure, NOTE);
});

test('#4160 (MED #2): chat.cjs send observes repetition_loop errors even when aborted', () => {
  const fs = require('node:fs');
  const path = require('node:path');
  const src = fs.readFileSync(path.join(__dirname, 'chat.cjs'), 'utf8');
  assert.match(
    src,
    /obj\?\.type === 'error' && obj\?\.code !== 'repetition_loop' && chatSignal\.signal\.aborted/,
    'chat.cjs send must still observe repetition_loop error events after abort',
  );
});
