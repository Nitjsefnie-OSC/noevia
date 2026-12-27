'use strict';
// #1515: a second open tab that sends from a stale view saved its user message twice. The conflict merge
// holds the other tab's copy (which already contains our new turn) while a reply streams; folding that held
// copy in with the current transcript used to write our turn a second time. Merging again must add only
// what came after the merge was built.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const vm = require('node:vm');
const ts = require('typescript');

const code = ts.transpileModule(fs.readFileSync(path.join(__dirname, '../../src/shared/transcript-merge.ts'), 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS } }).outputText;
const mod = { exports: {} };
vm.runInNewContext(code, { exports: mod.exports, require: () => ({}) });
const { mergeTranscripts } = mod.exports;
// The merge knows a turn that is in already, so what was held back is folded in by merging once more.
const fold = ({ merged }, current) => mergeTranscripts(merged, current);
const u = (content) => ({ role: 'user', content });
const a = (content) => ({ role: 'assistant', content });
// Arrays built inside the vm realm have another Array prototype; compare them as plain data.
const plain = (x) => JSON.parse(JSON.stringify(x));
const texts = (list) => plain(list.map(e => `${e.role}:${e.content}`));

test('the stale-tab case: the held merge already has our turn, and folding it in does not write that turn again', () => {
  // Server (other tab): earlier exchange plus its own question and answer. Ours (stale): the earlier
  // exchange plus our question, which the conflict save then merged into the server copy.
  const before = [u('q1'), a('ans1')];
  const theirs = [...before, u('other-q'), a('other-ans')];
  const ours = [...before, u('second-tab-check')];
  const deferred = { merged: mergeTranscripts(theirs, ours), ours };
  // The reply to our question finishes while the merge is held; the transcript is now ours + reply.
  const current = [...ours, a('OK')];
  const folded = fold(deferred, current);
  assert.deepEqual(texts(folded), ['user:q1', 'assistant:ans1', 'user:other-q', 'assistant:other-ans', 'user:second-tab-check', 'assistant:OK']);
});

test('with nothing added since the merge, folding returns the merged copy unchanged', () => {
  const ours = [u('q1'), a('ans1'), u('again')];
  const deferred = { merged: [u('q1'), a('ans1'), u('other'), a('x'), u('again')], ours };
  assert.deepEqual(plain(fold(deferred, [...ours])), plain(deferred.merged));
});

test('a first message edited since the merge: the merged turns stay in its earlier version, the edited one is shown', () => {
  const ours = [u('q1'), a('ans1'), u('late')];
  const deferred = { merged: [u('other'), a('theirs'), ...ours], ours };
  const edited = { ...u('q1-edited'), branches: [{ content: 'q1', tail: ours.slice(1) }, { content: 'q1-edited', tail: [a('mine')] }], branch: 1 };
  const out = plain(fold(deferred, [edited, a('mine')]));
  assert.deepEqual(texts(out), ['user:other', 'assistant:theirs', 'user:q1-edited', 'assistant:mine']);
  assert.deepEqual(texts(out[2].branches[0].tail), ['assistant:ans1', 'user:late']);
});

test('folding keeps both devices turns in order across two held merges', () => {
  const ours1 = [u('q1')];
  const deferred = { merged: [u('other-q1'), a('other-a1'), u('q1')], ours: ours1 };
  const current = [u('q1'), a('A1'), u('q2')];
  assert.deepEqual(texts(fold(deferred, current)), ['user:other-q1', 'assistant:other-a1', 'user:q1', 'assistant:A1', 'user:q2']);
});

// #1516: the multi-tab sync adopts another tab's copy only when it is what is on screen plus newer turns.
const { savedCopyExtends } = mod.exports;
test('#1516 a saved copy with newer turns on top of what is shown is adopted', () => {
  assert.equal(savedCopyExtends([u('q1'), a('ans1')], [u('q1'), a('ans1'), u('other-q'), a('other-a')]), true);
  assert.equal(savedCopyExtends([], [u('q1')]), true, 'an empty view adopts a saved chat');
});

test('#1516 an equal, shorter or diverged saved copy is not adopted (the next save merges it)', () => {
  assert.equal(savedCopyExtends([u('q1'), a('ans1')], [u('q1'), a('ans1')]), false);
  assert.equal(savedCopyExtends([u('q1'), a('ans1'), u('mine')], [u('q1'), a('ans1')]), false);
  assert.equal(savedCopyExtends([u('q1'), a('mine')], [u('q1'), a('ans1'), u('other')]), false);
});
