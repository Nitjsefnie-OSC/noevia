'use strict';
// Removed and added lines (src/v2/lib/code-diff.ts) and how Code shows them: nothing left out. What may be allowed: v2-question.test.cjs. The page parts run in jsdom through Vite SSR; synthetic data.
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
  assert.deepEqual([lineDiff('', 'a\nb\n').map(line), lineDiff('a\n', '').map(line)], [['+a', '+b'], ['-a']], 'a whole text ends with its last line');
  assert.deepEqual([lineDiff('a\n', 'a\n\n').map(line), lineDiff('a\n\n', 'a\n').map(line)], [[' a', '+'], [' a', '-']], 'an empty line at the end is a line');
  assert.deepEqual(lineDiff('a\nx\n', 'a\ny\n').map(line), [' a', '-x', '+y'], 'no empty line at the end');
  assert.deepEqual(lineDiff('x\n', 'x').map(line), [' x', '-'], 'a missing last line break is a change one can see');
});

test('whatever the two texts are, both can be read back whole from the rows', async () => {
  const { lineDiff, countRows } = await lib();
  const size = (t, both) => (t === '' ? 0 : t.split('\n').length - (both ? 1 : 0));
  let seed = 7; const rnd = (n) => { seed = (seed * 1103515245 + 12345) % 2147483648; return seed % n; };
  for (let k = 0; k < 400; k++) {
    const make = () => Array.from({ length: 1 + rnd(14) }, () => ['a', 'b', 'c', 'd', ' ', ''][rnd(6)]).join('\n');
    const [a, b] = [make(), make()];
    const rows = lineDiff(a, b);
    const whole = (t) => ((a === '' || a.endsWith('\n')) && (b === '' || b.endsWith('\n')) ? t.slice(0, -1) : t); // the shared last line break is no line of its own
    const both = [a, b].every((t) => t === '' || t.endsWith('\n'));
    const { added, removed } = countRows(rows);
    assert.equal(added - removed, size(b, both) - size(a, both), JSON.stringify([a, b]));
    assert.equal(added + removed > 0, a !== b, `a change is never 0 and 0: ${JSON.stringify([a, b])}`);
    if (a !== '') assert.equal(before(rows), whole(a), JSON.stringify([a, b]));
    if (b !== '') assert.equal(after(rows), whole(b), JSON.stringify([a, b]));
  }
  const many = (p) => Array.from({ length: 1500 }, (_, i) => `${p}${i}`).join('\n');
  const rows = lineDiff(many('a'), many('b')); // too many to compare: all removed, then all added
  assert.equal(before(rows), many('a')); assert.equal(after(rows), many('b'));
});

test('git\'s own form: counts decide what is a line, parts are kept apart, a binary file is named as one', async () => {
  const { patchRows } = await lib();
  const patch = 'diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@ fn\n one\n--- two\n+++ two\n three\n@@ -10 +10,2 @@\n ten\n+eleven\n\\ No newline at end of file';
  const rows = patchRows(patch);
  assert.deepEqual(rows.map(line), [' one', '--- two', '+++ two', ' three', '~', ' ten', '+eleven', '!break']);
  const end = (a, b) => patchRows(`@@ -1 +1 @@\n-x${a}\n+x${b}`).map(line); const no = '\n\\ No newline at end of file';
  assert.deepEqual([end('', no), end(no, '')], [['-x', '+x', '!break'], ['-x', '!break', '+x']], 'a change of only the last line break says so');
  assert.deepEqual(patchRows(`@@ -1,2 +1,2 @@\n-a\n+b\n c${no}`).map(line), ['-a', '+b', ' c'], 'not under a line that stays');
  assert.equal(rows[6].after, 11);
  assert.deepEqual(patchRows('diff --git a/p.png b/p.png\nBinary files a/p.png and b/p.png differ').map(line), ['!binary']);
  assert.deepEqual(patchRows('diff --git a/x b/x\nold mode 100644\nnew mode 100755'), []);
});

const EDIT = (diff, over = {}) => task({ status: 'waiting_approval', approval: { ...APPROVAL, action: 'edit_file', title: 'Write notes.md', kind: 'write', command: '', arguments: null, paths: ['notes.md'], diff: { path: 'notes.md', ...diff }, ...over } });
const open = (t, fn) => openCode(server, { flags: { codeHarness: true }, task: 't1', routes: codeServer({ tasks: [t] }).routes }, fn);
const lines = (d) => d.qa('[role="group"][aria-label="Changes to notes.md"] > [data-line]').map((x) => [x.dataset.line, x.querySelector('.code-text').textContent]);

test('an edit that waits shows every line, removed and added ones said and not only coloured; the question counts them', async () => {
  await open(EDIT({ oldText: 'keep\nold line\nend', newText: 'keep\nnew line\nend' }), async (d) => {
    assert.deepEqual(lines(d), [['same', 'keep'], ['del', 'old line'], ['add', 'new line'], ['same', 'end']]);
    assert.match(d.q('[data-line="del"]').textContent, /Removed: old line/);
    assert.deepEqual([d.question().title, d.question().detail, d.question().answers], ['Change notes.md?', '1 line added, 1 removed', ['Decline', 'Allow for this task', 'Allow once']]);
  });
});

test('a long edit is there to its last line, with nothing to press first; signs that mislead are visible', async () => {
  const long = Array.from({ length: 300 }, (_, i) => `line ${i}`).join('\n');
  await open(EDIT({ oldText: 'x', newText: `${long}\ncut\u202Eoff\r` }), async (d) => {
    assert.equal(lines(d).length, 302);
    assert.equal(d.q('[role="group"][aria-label="Changes to notes.md"]').style.getPropertyValue('--code-no'), '4ch', 'three figures and a space');
    assert.match(lines(d).at(-1)[1], /cut<U\+202E>off␍/);
  });
});

test('no old text: the new text as it came, said to be that', async () => {
  await open(EDIT({ oldText: null, newText: 'hello\nyou' }), async (d) => {
    assert.deepEqual(lines(d), [['same', 'hello'], ['same', 'you']]);
    assert.match(d.question().detail, /new text\. What was there before isn.t known/);
  });
});

const DONE = task({ status: 'completed', approval: null, result: { tools: 1, allowed: 1, refused: 0, denied: 0 } });
const PATCH = 'diff --git a/a.js b/a.js\n@@ -1 +1 @@\n-old\n+new';
const finished = (changes, fn) => {
  const c = codeServer({ tasks: [DONE] });
  return openCode(server, { flags: { codeHarness: true }, task: 't1', routes: (rel, method, body) => (rel === '/api/projects/p1/code/t1/changes' ? changes() : c.routes(rel, method, body)) }, fn);
};

test('a finished task shows what it changed, file by file; what the server left out is said; a file can be closed', async () => {
  await finished(() => ({ available: true, baseSha: 'a', headSha: 'b', truncated: true, files: [{ path: 'a.js', patch: PATCH, truncated: false }, { path: 'big.js', patch: PATCH, truncated: true }] }), async (d) => {
    const box = d.q('[data-changes]');
    assert.match(box.textContent, /More files changed than are listed here\./);
    const files = [...box.querySelectorAll('button.code-file')];
    assert.deepEqual(files.map((f) => [f.querySelector('.code-head > span').textContent, f.getAttribute('aria-expanded')]), [['a.js', 'true'], ['big.js', 'true']]);
    assert.match(files[0].textContent, /\+1 −11 line added, 1 removed/);
    assert.deepEqual([...box.querySelectorAll('.code-text')].map((x) => x.textContent), ['old', 'new', 'old', 'new']);
    assert.match(box.textContent, /too long to show here/);
    await d.click(files[0]);
    assert.equal(box.querySelectorAll('.code-text').length, 2);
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

const PLANT = '<img src=x onerror="globalThis.planted=1"> **bold** [link](javascript:alert(1)) `tick` </div><script>globalThis.planted=1</script>';
/** The planted text is on the page letter for letter, and nothing of it became an element. */
const onlyText = (d, root, times, why) => {
  assert.equal(root.querySelectorAll('img, script, a, strong, em, code, h1, table').length, 0, `${why}: no element of it`);
  assert.equal(root.textContent.split(PLANT).length - 1, times, `${why}: whole, as text`);
  assert.equal(globalThis.planted ?? d.w.planted, undefined, `${why}: nothing ran`);
};
test('a patch and its file names are written by a model: markup in them is only ever text', async () => {
  const patch = `diff --git a/x b/x\n@@ -1 +1 @@\n-${PLANT}\n+# ${PLANT}`;
  await finished(() => ({ available: true, baseSha: 'a', headSha: 'b', truncated: false, files: [{ path: `docs/${PLANT}.md`, patch, truncated: false }] }), async (d) => { onlyText(d, d.q('[data-changes]'), 3, 'a finished change'); });
});
test('so is everything an action carries: command, path, both texts and the rest of the call', async () => {
  const path = `docs/${PLANT}.md`;
  await open(EDIT({ path, oldText: PLANT, newText: `# ${PLANT}` }, { command: `echo ${PLANT}`, paths: [path], arguments: { note: `see ${PLANT}` } }), async (d) => {
    onlyText(d, d.q('[data-action-code]'), 5, 'the action');
    onlyText(d, d.q('[data-question]'), 1, 'the question that names the file');
  });
});

test('a member is told that the changes are an administrator\'s, calmly and without asking for them; so is anyone the server refuses', async () => {
  const c = codeServer({ tasks: [DONE] });
  let asked = 0;
  const routes = (rel, method, body) => { if (/\/changes$/.test(rel)) { asked += 1; return json({ error: 'Administrator required' }, 403); } return c.routes(rel, method, body); };
  for (const role of ['member', 'admin']) {
    await openCode(server, { role, flags: { codeHarness: true }, task: 't1', routes }, async (d) => {
      assert.match(d.q('[data-changes="denied"]').textContent, /only be seen by an administrator/, role);
      assert.equal(d.q('[role="alert"]'), null, role);
      assert.doesNotMatch(d.text(), /Administrator required/);
      assert.equal(asked, role === 'member' ? 0 : 1, role);
    });
  }
});
