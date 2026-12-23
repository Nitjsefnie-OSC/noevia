'use strict';
// Removed and added lines (src/v2/lib/code-diff.ts) and how an approval shows them: nothing left out, and where the old text cannot be trusted to be
// whole the card shows what it always did. The page parts run in jsdom through Vite SSR; synthetic data.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer } = require('./v2-dom-harness.cjs');
const { openCode, json } = require('./v2-project-world.cjs');
const { task, APPROVAL, codeServer } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const lib = () => server.ssrLoadModule('/src/v2/lib/code-diff.ts');
const line = (r) => `${{ same: ' ', add: '+', del: '-', gap: '~', note: '!' }[r.kind]}${r.text}`;
const before = (rows) => rows.filter((r) => r.kind === 'same' || r.kind === 'del').map((r) => r.text).join('\n');
const after = (rows) => rows.filter((r) => r.kind === 'same' || r.kind === 'add').map((r) => r.text).join('\n');

test('a change is removed and added lines among the unchanged ones, with the line numbers of both sides', async () => {
  const { lineDiff, countRows } = await lib();
  const rows = lineDiff('a\nb\nc\nd', 'a\nB\nc\nd\ne');
  assert.deepEqual(rows.map(line), [' a', '-b', '+B', ' c', ' d', '+e']);
  assert.deepEqual(rows.map((r) => [r.before, r.after]), [[1, 1], [2, null], [null, 2], [3, 3], [4, 4], [null, 5]]);
  assert.deepEqual(countRows(rows), { added: 2, removed: 1 });
  assert.deepEqual(lineDiff('', 'x').map(line), ['+x'], 'an empty file has no line to remove');
  assert.deepEqual(lineDiff('x\n', 'x').map(line), [' x', '-'], 'a missing last line break is a change one can see');
});

test('whatever the two texts are, both can be read back whole from the rows', async () => {
  const { lineDiff } = await lib();
  let seed = 7; const rnd = (n) => { seed = (seed * 1103515245 + 12345) % 2147483648; return seed % n; };
  for (let k = 0; k < 400; k++) {
    const make = () => Array.from({ length: 1 + rnd(14) }, () => 'abcd '[rnd(5)]).join('\n');
    const [a, b] = [make(), make()];
    const rows = lineDiff(a, b);
    if (a !== '') assert.equal(before(rows), a, JSON.stringify([a, b]));
    if (b !== '') assert.equal(after(rows), b, JSON.stringify([a, b]));
  }
  const many = (p) => Array.from({ length: 1500 }, (_, i) => `${p}${i}`).join('\n');
  const rows = lineDiff(many('a'), many('b')); // too many to compare: all removed, then all added
  assert.equal(before(rows), many('a')); assert.equal(after(rows), many('b'));
});

test('git\'s own form: counts decide what is a line, parts are kept apart, a binary file is named as one', async () => {
  const { patchRows } = await lib();
  const patch = 'diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@ fn\n one\n--- two\n+++ two\n three\n@@ -10 +10,2 @@\n ten\n+eleven\n\\ No newline at end of file';
  const rows = patchRows(patch);
  assert.deepEqual(rows.map(line), [' one', '--- two', '+++ two', ' three', '~', ' ten', '+eleven']);
  assert.equal(rows[6].after, 11);
  assert.deepEqual(patchRows('diff --git a/p.png b/p.png\nBinary files a/p.png and b/p.png differ').map((r) => r.kind), ['note']);
  assert.deepEqual(patchRows('diff --git a/x b/x\nold mode 100644\nnew mode 100755'), []);
});

const EDIT = (diff) => task({ status: 'waiting_approval', approval: { ...APPROVAL, action: 'edit_file', title: 'Write notes.md', kind: 'write', command: '', arguments: {}, paths: ['notes.md'], diff: { path: 'notes.md', ...diff } } });
const open = (diff, fn) => openCode(server, { flags: { codeHarness: true }, task: 't1', routes: codeServer({ tasks: [EDIT(diff)] }).routes }, fn);
const CARD = '[role="group"][aria-label="The task is asking permission"]';

test('an edit that waits for an answer shows removed and added lines; words, buttons and the rest of the card stay', async () => {
  await open({ oldText: 'keep\nold line\nend', newText: 'keep\nnew line\nend' }, async (d) => {
    const card = d.q(CARD);
    const view = card.querySelector('[role="group"][aria-label="Changes to notes.md"]');
    assert.deepEqual([...view.querySelectorAll('[data-line]')].map((x) => [x.dataset.line, x.querySelector('.diff-text').textContent]), [['same', 'keep'], ['del', 'old line'], ['add', 'new line'], ['same', 'end']]);
    assert.match(view.textContent, /Removed: old line/, 'said, not only coloured');
    assert.deepEqual([...card.querySelectorAll('button')].map((b) => b.textContent), ['Allow once', 'Decline', 'Allow for this task']);
    assert.match(card.textContent, /Edit files — Write notes\.md/);
  });
});

test('without an old text, or where either text may have been cut by the server, the card shows the new text as before', async () => {
  for (const [why, diff] of [['no old text', { oldText: null, newText: 'hello' }], ['old text at the server\'s limit', { oldText: 'x'.repeat(4000), newText: 'hello' }], ['new text at the limit', { oldText: 'a', newText: 'y'.repeat(4000) }]]) {
    await open(diff, async (d) => {
      assert.equal(d.q(`${CARD} [data-diff]`), null, why);
      assert.equal(d.q(`${CARD} pre[aria-label="Changes to notes.md"]`).textContent, diff.newText, why);
    });
  }
});

test('a long edit says that the rest is not shown and shows it on request; signs that mislead are visible', async () => {
  const long = Array.from({ length: 120 }, (_, i) => `line ${i}`).join('\n');
  await open({ oldText: 'x', newText: `${long}\ncut\u202Eoff\r` }, async (d) => {
    const lines = () => d.qa(`${CARD} [data-line]`).length;
    assert.equal(d.q(`${CARD} [data-diff]`).dataset.diff, 'part');
    assert.equal(lines(), 80);
    assert.match(d.q(CARD).textContent, /The rest is not shown\./);
    await d.click(d.q(`${CARD} [data-diff-show-all]`));
    assert.equal(lines(), 122);
    assert.equal(d.q(`${CARD} [data-diff]`).dataset.diff, 'whole');
    assert.match(d.q(CARD).textContent, /cut<U\+202E>off␍/);
  });
});

const DONE = task({ status: 'completed', approval: null, result: { tools: 1, allowed: 1, refused: 0, denied: 0 } });
const PATCH = 'diff --git a/a.js b/a.js\n@@ -1 +1 @@\n-old\n+new';
const finished = (changes, fn) => {
  const c = codeServer({ tasks: [DONE] });
  return openCode(server, { flags: { codeHarness: true }, task: 't1', routes: (rel, method, body) => (rel === '/api/projects/p1/code/t1/changes' ? changes() : c.routes(rel, method, body)) }, fn);
};

test('a finished task shows what it changed, file by file; what the server left out is said', async () => {
  await finished(() => ({ available: true, baseSha: 'a', headSha: 'b', truncated: true, files: [{ path: 'a.js', patch: PATCH, truncated: false }, { path: 'big.js', patch: PATCH, truncated: true }] }), async (d) => {
    const box = d.q('[data-changes]');
    assert.match(box.textContent, /2 files changed/);
    assert.match(box.textContent, /More files changed than are listed here\./);
    const files = [...box.querySelectorAll('details')];
    assert.match(files[0].querySelector('summary').textContent, /a\.js\+1−11 lines added, 1 removed/);
    await d.act(async () => { files[1].open = true; files[1].dispatchEvent(new d.w.Event('toggle')); });
    assert.match(files[1].textContent, /too long to show here/);
    assert.deepEqual([...files[1].querySelectorAll('.diff-text')].map((x) => x.textContent), ['old', 'new']);
  });
});

test('no changes to show: said in words by the server\'s reason; a server without this read draws nothing; a failure can be asked again', async () => {
  for (const [code, words] of [['no_change', /This task changed no files\./], ['not_released', /did not end cleanly/], ['too_large', /changed too much to show here/], ['no_workspace', /no longer has the changes/]]) {
    await finished(() => ({ available: false, code }), async (d) => { assert.match(d.text(), words, code); });
  }
  await finished(() => json({ error: 'Not found.' }, 404), async (d) => {
    assert.equal(d.q('[data-changes]'), null);
    assert.equal(d.q('[role="alert"]'), null, 'no error on an older server');
    assert.match(d.text(), /Finished after 1 tool call/);
  });
  let ok = false;
  await finished(() => (ok ? { available: false, code: 'no_change' } : json({ error: 'boom' }, 500)), async (d) => {
    assert.match(d.text(), /Could not load the changes\./);
    ok = true;
    await d.click(d.button('Try again'));
    await d.settle(80);
    assert.match(d.text(), /This task changed no files\./);
  });
});
