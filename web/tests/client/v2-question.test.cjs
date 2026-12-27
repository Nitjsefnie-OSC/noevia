'use strict';
// The question that takes the place of the message box in Code (owner, 23 Dec 2026: "Answer where you write"). It stays an approval: only the app draws it, what
// it is about can be read whole above it, without the whole there is no Allow, the answers and rules are TaskApproval.tsx's. And it is polite: it never takes the
// focus, never interrupts writing, never counts a press that was meant for the box, and what he was writing is still there afterwards. jsdom through Vite SSR.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { resolve, contrastOf } = require('./css-color-eval.cjs');
const { startServer } = require('./v2-dom-harness.cjs');
const { openCode } = require('./v2-project-world.cjs');
const { task, APPROVAL, codeServer } = require('./v2-code-fixtures.cjs');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const model = () => server.ssrLoadModule('/src/v2/lib/question-model.ts');
const ask = (over = {}) => ({ ...APPROVAL, ...over });
const edit = (diff, over = {}) => ask({ action: 'edit_file', title: 'Edit a.js', command: '', arguments: null, paths: ['a.js'], diff: { path: 'a.js', ...diff }, ...over });
const FLAGS = { codeHarness: true };
const waiting = task({ status: 'waiting_approval', approval: APPROVAL });
const box = (d) => d.q('textarea[aria-label="What the task should do"]');

test('its colours are its own and readable, dark and light', () => {
  const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  const block = (sel) => { const at = css.indexOf(`\n${sel} {`); assert.ok(at >= 0, sel); return Object.fromEntries([...css.slice(css.indexOf('{', at), css.indexOf('}', at)).matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()])); };
  const dark = block('.nv-question');
  for (const [name, vars] of Object.entries({ dark, light: { ...dark, ...block('[data-theme="light"] .nv-question') } })) {
    const c = (k) => { assert.doesNotMatch(vars[k], /var\(/, `${name} ${k}`); return resolve(vars[k], vars); };
    for (const k of ['--text', '--text-muted', '--text-subtle', '--danger']) assert.ok(contrastOf(c(k), c('--surface')) >= 4.5, `${name} ${k}`);
    assert.ok(contrastOf(c('--ask-fg'), c('--ask')) >= 4.5, `${name}: the filled button`);
    assert.ok(contrastOf(c('--ask'), c('--surface')) >= 3, `${name}: the shield`);
  }
});

test('only Question.tsx draws it, and nothing the model writes can', () => {
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  const users = walk(V2).filter((f) => /\.tsx?$/.test(f) && fs.readFileSync(f, 'utf8').replace(/\/\/.*$/gm, '').includes('nv-question')).map((f) => path.relative(V2, f));
  assert.deepEqual(users, ['components/Question.tsx']);
  for (const f of walk(path.join(V2, 'genui'))) assert.doesNotMatch(fs.readFileSync(f, 'utf8'), /components\/Question|nv-question/, path.basename(f));
});

// Security's cases (review of #4606, whole.mjs). The first list is what the first rule let through or could have.
const L = 'x'.repeat(4000);
const two = { oldText: 'a', newText: 'b' };
const CANNOT = {
  'both texts cut, the call holds only the old one whole, both begin alike': edit({ oldText: L, newText: L }, { arguments: { old: `${L}end` } }),
  'both texts cut, the call holds only the old one whole': edit({ oldText: L, newText: 'y'.repeat(4000) }, { arguments: { old: `${L}end` } }),
  'new text cut, the call holds some other long text': edit({ oldText: 'a', newText: L }, { arguments: { note: 'z'.repeat(5000) } }),
  'an edit without its text, the call says only the path': edit({}, { diff: null, arguments: { path: 'a.js' } }),
  'two files, only the first change came, no call': edit(two, { paths: ['a.js', 'b.js'] }),
  'two files, only the first change came, the call names a mode': edit(two, { paths: ['a.js', 'b.js'], arguments: { mode: 'x' } }),
  'two files, the call only names them': edit(two, { paths: ['a.js', 'b.js'], arguments: { files: ['a.js', 'b.js'], old: 'a', new: 'b' } }),
  'a command action, the call holds no command': ask({ command: '', arguments: { cwd: '/repo' } }),
  'an install, the call holds no command': ask({ action: 'install_dependency', command: '', arguments: { cwd: '/repo' } }),
  'a delete without a file, the call says something else': ask({ action: 'delete', command: '', arguments: { force: true } }),
  'a delete with only a title': ask({ action: 'delete', command: '', arguments: null }),
  'new text cut, no call': edit({ oldText: 'a', newText: L }),
  'old text cut, no call': edit({ oldText: L, newText: 'a' }),
  'an edit with nothing at all': edit({}, { diff: null }),
  'a command nobody handed over': ask({ command: '', arguments: null }),
  'a plan with nothing in it': ask({ action: 'approve_plan', plan: null, arguments: null }),
};
const CAN = {
  'the text is exactly 4000 long and the call says so': edit({ oldText: null, newText: L }, { arguments: { content: L } }),
  'two files, the call holds both': edit(two, { paths: ['a.js', 'b.js'], arguments: { patch: '*** a.js\n-a\n+b\n*** b.js\n-c\n+d' } }),
  'cut, nested in a list of edits': edit({ oldText: L, newText: L }, { arguments: { edits: [{ old: `${L}1`, new: `${L}2` }] } }),
  'cut, the call holds the new text whole, the old is short': edit({ oldText: 'a', newText: L }, { arguments: { content: `${L}end` } }),
  'a command': ask({ arguments: null }),
  'a new file': edit({ oldText: null, newText: 'b' }),
  'a delete with its file': ask({ action: 'delete', command: '', arguments: null, paths: ['a.js'] }),
  'a whole edit': edit(two),
};
for (const [why, a] of Object.entries(CANNOT)) {
  test(`no Allow of either kind, only Decline and a plain reason: ${why}`, async () => {
    const w = (await model()).questionWords(a);
    assert.deepEqual([w.approve, w.standing, w.decline, w.whole], [null, null, 'Decline', false]);
    assert.match(w.detail, /can.t be shown in full, so you can only decline it; the assistant then carries on and can try smaller steps/);
  });
}
for (const [why, a] of Object.entries(CAN)) {
  test(`Allow once, for: ${why}`, async () => { const w = (await model()).questionWords(a); assert.deepEqual([w.approve, w.whole], ['Allow once', true]); });
}

// A server that lists every change of the call and says what is cut (noevia#4626). Nothing is guessed from a length, and `diff`, the first change with its texts cut at 4,000, is not read.
const one = (path, oldText, newText, over = {}) => ({ path, oldText, newText, oldCut: false, newCut: false, ...over });
const call = (changes, over = {}) => ask({ action: 'edit_file', title: 'Edit', command: '', arguments: null, paths: changes.map((c) => c.path).filter(Boolean), diff: null, changes, changesTotal: changes.length, ...over });
const AB = [one('a.js', 'a\nsame\n', 'b\nsame\n'), one('b.js', 'old\n', 'new\nfile\n')];
const LONG = 'line\n'.repeat(1500);
const LISTED_CANNOT = {
  'the new text of the second is cut': call([AB[0], one('b.js', null, 'new', { newCut: true })]),
  'an old text is cut': call([one('a.js', 'a', 'b', { oldCut: true })]),
  'the call holds more than are listed': call(AB, { changesTotal: 3 }),
  'fewer than are listed': call(AB, { changesTotal: 1 }),
  'a change without a path': call([AB[0], one(null, null, null, { oldCut: true, newCut: true })]),
  'a change without a path that is not marked': call([AB[0], one(null, 'a', 'b')]),
  'no new text, not marked': call([one('a.js', 'a', null)]),
  'the second change to the same file is cut': call([one('a.js', 'a', 'b'), one('a.js', 'c', 'd', { newCut: true })]),
  'the second change to the same file is not listed': call([one('a.js', 'a', 'b')], { changesTotal: 2 }),
  'the marks are missing': call([{ path: 'a.js', oldText: 'a', newText: 'b' }]),
  'only the total came': call([], { changes: undefined, changesTotal: 1 }),
  'only the list came': call(AB, { changesTotal: undefined }),
  'the list is no list': call([], { changes: 'a.js', changesTotal: 0 }),
  'cut, and the call holds the text: the server\'s word counts': call([one('a.js', 'a', L, { newCut: true })], { arguments: { content: `${L}end` } }),
  'the first change came whole in the old field, the list says cut': call([one('a.js', 'a', 'b', { newCut: true })], { diff: { path: 'a.js', oldText: 'a', newText: 'b' } }),
  'a file no change names and nothing says of': call(AB, { paths: ['a.js', 'b.js', 'c.js'] }),
  'no change described, and the call says only the path': call([], { paths: ['a.js'], arguments: { path: 'a.js' } }),
  'no change described, no call': call([]),
  'a command with a text the server could only count': ask({ arguments: null, changes: [one(null, null, null, { oldCut: true, newCut: true })], changesTotal: 1 }),
  'a command whose note is cut': ask({ arguments: null, changes: [], changesTotal: 0, notes: [{ text: 'It is saf', cut: true }] }),
  'a note that is no note': ask({ arguments: null, changes: [], changesTotal: 0, notes: ['hello'] }),
  'a note without its mark': ask({ arguments: null, changes: [], changesTotal: 0, notes: [{ text: 'hello' }] }),
  'no command, only a note about one': ask({ command: '', arguments: null, changes: [], changesTotal: 0, notes: [{ text: 'npm test', cut: false }] }),
};
const LISTED_CAN = {
  'two files': call(AB),
  'two changes to one file': call([one('a.js', 'a', 'b'), one('a.js', 'c', 'd')]),
  'a long text, whole': call([one('a.js', LONG, `${LONG}end\n`)]),
  'no old text: a new file, or one written over': call([one('a.js', null, 'new')]),
  'a file emptied': call([one('a.js', 'a\n', '')]),
  'no change described, the call holds it': call([], { paths: ['a.js'], arguments: { diff: '-a\n+b' } }),
  'a command': ask({ arguments: null, changes: [], changesTotal: 0 }),
  'a command with a note': ask({ arguments: null, changes: [], changesTotal: 0, notes: [{ text: 'To check it.', cut: false }] }),
  'a delete with its file': ask({ action: 'delete', command: '', arguments: null, paths: ['a.js'], changes: [], changesTotal: 0 }),
};
for (const [why, a] of Object.entries(LISTED_CANNOT)) test(`every change listed, no Allow: ${why}`, async () => { const w = (await model()).questionWords(a); assert.deepEqual([w.approve, w.standing, w.whole], [null, null, false]); });
for (const [why, a] of Object.entries(LISTED_CAN)) test(`every change listed, Allow once: ${why}`, async () => { const w = (await model()).questionWords(a); assert.deepEqual([w.approve, w.whole], ['Allow once', true]); });

test('every change listed: the question names the files and counts the lines of them all', async () => {
  const { questionWords, actionParts, actionLines } = await model();
  const words = (a) => { const w = questionWords(a); return [w.title, w.detail]; };
  assert.deepEqual(words(call(AB)), ['Change 2 files?', '3 lines added, 2 removed']);
  assert.deepEqual(words(call([one('a.js', 'a', 'b'), one('a.js', 'c', 'd')])), ['Change a.js?', '2 lines added, 2 removed']);
  assert.doesNotMatch(words(call(AB, { changesTotal: 5 }))[0], /2 files/, 'no number while more are missing');
  assert.equal(actionLines(call(AB)), 6);
  // No old text: nobody knows what was there. No count, not called new, and still whole.
  for (const a of [call([one('a.js', null, 'new\ntext')]), call([AB[0], one('b.js', null, 'new\ntext')])]) {
    const w = questionWords(a);
    assert.match(w.detail, /^This is the new text\. What was there before isn.t known/);
    assert.doesNotMatch(`${w.title} ${w.detail}`, /added|new file/i);
    assert.equal(w.approve, 'Allow once');
    assert.deepEqual([actionParts(a).changes.at(-1).known, actionParts(a).changes.at(-1).rows.map((r) => r.kind)], [false, ['same', 'same']], 'its lines are not marked as added');
  }
  // What only the call says stays on the page beside the changes.
  assert.deepEqual(actionParts(call([one('a.js', 'a', 'b')], { arguments: { old_string: 'a', new_string: 'b', replace_all: true } })).rest, [['replace_all', 'true']]);
  // The old field says less than the list: it is not shown, and a text shown whole is not repeated from the call.
  const parts = actionParts(call(AB, { diff: { path: 'a.js', oldText: 'OLD FIELD', newText: 'OLD FIELD' }, arguments: { content: 'new\nfile\n', mode: 'x' } }));
  assert.doesNotMatch(JSON.stringify(parts), /OLD FIELD/);
  assert.deepEqual([parts.paths, parts.rest], [[], [['mode', 'x']]]);
  const cut = actionParts(call([one('a.js', 'a', 'part', { newCut: true })], { arguments: { content: 'part' } }));
  assert.deepEqual(cut.rest, [['content', 'part']], 'a cut text never counts as shown');
});

// What pi 0.87.0 really sends, through core/code-sandbox/pi-acp-bridge.cjs and code-harness: no change is described, everything stands in the call.
const piCall = (toolName, input) => ({ toolCallId: 'c1', title: toolName === 'bash' ? input.command : toolName, kind: toolName === 'bash' ? 'execute' : 'edit', rawInput: input, ...(input.path ? { locations: [{ path: input.path }] } : {}) });
const fromPi = (toolName, input) => {
  const c = piCall(toolName, input);
  return ask({ action: toolName === 'bash' ? 'execute_command' : 'edit_file', title: c.title, kind: c.kind, command: toolName === 'bash' ? input.command : '', paths: (c.locations ?? []).map((l) => l.path), arguments: c.rawInput, diff: null, changes: [], changesTotal: 0 });
};
const TWO = { path: 'src/units.ts', edits: [{ oldText: "const G = 'g';\n", newText: "const G = 'gram';\n" }, { oldText: 'last\n', newText: 'last\nSECOND\n' }] };

test('pi: a command keeps Allow; an edit is read from the call, every piece with its old and new lines, never as raw JSON and never as no change', async () => {
  const { questionWords, actionParts, actionLines } = await model();
  const words = (a) => { const w = questionWords(a); return [w.title, w.detail, w.approve, w.whole]; };
  assert.deepEqual(words(fromPi('bash', { command: 'npm test' })), ['Run this command?', '', 'Allow once', true]);
  const edit = fromPi('edit', TWO);
  assert.deepEqual(words(edit), ['Change src/units.ts?', '2 lines added, 1 removed', 'Allow once', true]);
  const parts = actionParts(edit);
  assert.deepEqual(parts.changes.map((c) => [c.path, c.known, c.rows.map((r) => [r.kind, r.text, r.before, r.after])]), [
    ['src/units.ts', true, [['del', "const G = 'g';", null, null], ['add', "const G = 'gram';", null, null]]],
    ['src/units.ts', true, [['same', 'last', null, null], ['add', 'SECOND', null, null]]],
  ]);
  assert.deepEqual([parts.paths, parts.rest, actionLines(edit)], [[], [], 4], 'nothing twice');
  // The whole file, written: the new text, not called new, no count.
  const write = fromPi('write', { path: 'a.md', content: 'one\ntwo' });
  assert.deepEqual([questionWords(write).title, questionWords(write).approve, actionParts(write).changes[0].rows.length, actionParts(write).rest], ['Change a.md?', 'Allow once', 2, []]);
  assert.match(questionWords(write).detail, /^This is the new text\. What was there before isn.t known/);
  // An older server without the two fields: the same page.
  const { changes: _c, changesTotal: _n, ...old } = edit;
  assert.deepEqual(words(old), words(edit));
  // Whatever else the call says stays beside it.
  assert.deepEqual(actionParts(fromPi('edit', { ...TWO, mode: 'x' })).rest, [['mode', 'x']]);
});

// The release image holds no core/ beside web/: compared where the whole repo is.
const BRIDGE = require('node:path').join(__dirname, '..', '..', '..', 'core', 'code-sandbox', 'pi-acp-bridge.cjs');
test('pi: the shapes above are the ones its bridge sends', { skip: !require('node:fs').existsSync(BRIDGE) && 'no core/ beside web/' }, () => {
  const { toolCallFor } = require(BRIDGE);
  for (const [toolName, input] of [['bash', { command: 'npm test' }], ['edit', TWO], ['write', { path: 'a.md', content: 'one' }], ['edit', {}]]) assert.deepEqual(toolCallFor({ toolName, toolCallId: 'c1', input }), piCall(toolName, input));
});

test('a file written empty, by the server\'s own rule: listed as a change it can be allowed, only in the call it can not, and it says why; a title that is only a word is hidden for edits alone', async () => {
  const { questionWords, actionParts, actionLines, isToolName } = await model();
  const EMPTY = 'The file will be empty. What was there before isn’t known.';
  const listed = call([one('a.md', null, '')]);
  const NOT = 'This would leave the file empty, which can’t be allowed here yet. You can only decline it; the assistant then carries on.';
  for (const [a, can] of [[fromPi('write', { path: 'a.md', content: '' }), false], [listed, true]]) {
    const w = questionWords(a);
    assert.deepEqual([w.title, w.detail, w.approve, w.standing === null, w.whole], ['Change a.md?', can ? EMPTY : NOT, can ? 'Allow once' : null, !can, can]);
    assert.deepEqual([actionParts(a).changes.map((c) => [c.path, c.rows.length, c.empty]), actionParts(a).rest, actionLines(a)], [[['a.md', 0, true]], [], 1]);
    await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ status: 'waiting_approval', approval: a })] }).routes }, async (d) => {
      assert.equal(d.q('[data-action-before]').textContent, EMPTY, 'it stands where the lines would');
      assert.equal(d.question().answers.includes('Allow once'), can); assert.ok(d.question().answers.includes('Decline'));
    });
  }
  assert.equal(questionWords(fromPi('write', { content: '' })).approve, null, 'which file, nobody says');
  assert.match(questionWords(call([one('a.md', null, ''), one('b.md', null, 'text')])).detail, /^This is the new text/, 'only one of two is empty');
  const cut = questionWords(call([one('a.md', null, '', { newCut: true })]));
  assert.deepEqual([cut.approve, cut.whole], [null, false], 'cut is not empty');
  assert.deepEqual([ask({ action: 'edit_file', kind: 'edit', title: 'edit' }), ask({ action: 'edit_file', kind: 'edit', title: 'write' }), ask({ action: 'network', kind: 'fetch', title: 'fetch', command: '', arguments: null })].map(isToolName), [true, true, false]);
});

test('pi: an edit without its texts, all or one, has no Allow; what it did send is on the page', async () => {
  const { questionWords, actionParts } = await model();
  for (const input of [{ path: 'a.js' }, { path: 'a.js', edits: [] }, { path: 'a.js', edits: [{ oldText: 'a' }] }, { path: 'a.js', edits: [TWO.edits[0], { newText: 'b' }] }, { path: 'a.js', edits: [TWO.edits[0], null] }]) {
    const w = questionWords(fromPi('edit', input));
    assert.deepEqual([w.approve, w.standing, w.whole], [null, null, false], JSON.stringify(input));
    assert.doesNotMatch(w.detail, /0 lines/);
  }
  // A piece with more in it than the two texts is shown as it came, whole.
  const odd = fromPi('edit', { path: 'a.js', edits: [{ oldText: 'a', newText: 'b', all: true }] });
  assert.deepEqual(actionParts(odd).changes, []);
  assert.match(JSON.stringify(actionParts(odd).rest), /all/);
  assert.equal(questionWords(odd).approve, 'Allow once');
});

test('how far a plan goes on is counted by its own lines, not by the call beside it', async () => {
  const { actionLines } = await model();
  const plan = { goal: 'One\ntwo', steps: [{ n: 1, do: 'a', done_when: 'b' }, { n: 2, do: 'c' }], non_goals: ['d'] };
  assert.equal(actionLines(ask({ action: 'approve_plan', command: '', arguments: { goal: 'x' }, plan })), 2 + 1 + 3 + 1 + 1);
  assert.ok(actionLines(ask({ action: 'approve_plan', command: '', plan: { ...plan, steps: Array.from({ length: 50 }, (_, i) => ({ n: i, do: 'a', done_when: 'b' })) } })) > 100);
});

test('on the page: file by file, a line where something is missing, the note as words beside the command, all plain text', async () => {
  const PLANT = '<img src=x onerror=alert(1)> **bold**';
  const open = (approval, fn) => openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ status: 'waiting_approval', approval })] }).routes }, fn);
  const parts = (d) => d.qa('[data-action-code] > *').map((x) => [x.querySelector('.code-head span')?.textContent ?? '', x.querySelectorAll('[data-line]').length, (x.matches('[data-action-cut]') ? x : x.querySelector('[data-action-cut]'))?.textContent ?? '']);
  const answers = (d) => d.question().answers;
  await open(call([...AB, one('a.js', 'x', PLANT)]), async (d) => {
    assert.deepEqual(parts(d), [['a.js', 3, ''], ['b.js', 3, ''], ['a.js', 2, '']]);
    assert.equal(d.qa('[data-action-code] img, [data-action-code] strong').length, 0);
    assert.ok(answers(d).includes('Allow once'));
  });
  await open(call([AB[0], one('b.js', null, 'new')]), async (d) => {
    assert.deepEqual(d.qa('[data-action-change]').map((x) => [!!x.querySelector('.code-count'), x.querySelector('[data-action-before]')?.textContent ?? '']), [[true, ''], [false, 'This is the new text. What was there before isn’t known.']]);
    assert.ok(answers(d).includes('Allow once'));
  });
  await open(call([one('b.js', null, 'new')]), async (d) => { assert.equal(d.qa('[data-action-before]').length, 0); assert.match(d.question().detail, /What was there before isn.t known/, 'said once, in the question'); });
  await open(call([AB[0], one('c.js', null, 'begins', { newCut: true }), one(null, null, null, { oldCut: true, newCut: true })], { changesTotal: 5 }), async (d) => {
    assert.deepEqual(parts(d), [['a.js', 3, ''], ['c.js', 1, 'Part of this change is missing here.'], ['', 0, 'One change can’t be shown.'], ['', 0, '2 more changes aren’t listed.']]);
    assert.deepEqual(answers(d), ['Decline']);
  });
  await open(ask({ command: 'npm test', arguments: null, changes: [], changesTotal: 0, notes: [{ text: `It only reads.\n${PLANT}`, cut: false }] }), async (d) => {
    const note = d.q('[data-action-note]');
    assert.equal(note.querySelector('p').textContent, `It only reads.\n${PLANT}`);
    assert.equal(d.q('[role="group"][aria-label="Command"]').textContent.includes('It only reads'), false, 'not part of the command');
    assert.equal(d.qa('[data-action-note] img, [data-action-note] strong').length, 0);
    assert.ok(note.compareDocumentPosition(d.q('[data-action-end]')) & 4, 'the end that must be in view comes after it');
    assert.ok(answers(d).includes('Allow once'));
  });
  await open(ask({ command: 'npm test', arguments: null, changes: [], changesTotal: 0, notes: [{ text: 'It on', cut: true }] }), async (d) => {
    assert.equal(d.q('[data-action-note] [data-action-cut]').textContent, 'The rest of this note is missing.');
    assert.deepEqual(answers(d), ['Decline']);
  });
});

test('until the end of a long command was in view only Decline works; a line says how far it goes on and leads there', async () => {
  const command = Array.from({ length: 161 }, (_, i) => `echo ${i}`).join('\n');
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: ask({ command, arguments: null }) })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes, inView: false }, async (d) => {
    const on = () => ['Decline', 'Allow for this task', 'Allow once'].map((b) => !d.button(b).disabled);
    assert.deepEqual(on(), [true, false, false]);
    const more = d.q('[data-question-more]');
    assert.equal(more.textContent, 'It goes on below: 161 lines in all');
    assert.equal(d.button('Allow once').getAttribute('aria-describedby'), more.id, 'said with the button that does not work yet');
    let led = 0;
    d.w.HTMLElement.prototype.scrollIntoView = function () { if (this.hasAttribute('data-action-end')) led += 1; };
    more.focus();
    await d.click(more);
    assert.equal(led, 1, 'by keyboard too: it is a button');
    assert.equal(d.w.document.activeElement, d.q('[data-question]'), 'the focus stays with the question, not on an answer');
    assert.deepEqual(on(), [true, false, false], 'being led there is not being there');
    await d.reveal();
    assert.deepEqual(on(), [true, true, true]);
    assert.equal(d.q('[data-question-more]'), null);
    await d.click(d.button('Allow once'));
    await d.settle(60);
    assert.deepEqual(c.decisions, [{ decision: 'approve', approvalId: 'a1' }]);
  });
  const again = codeServer({ tasks: [task({ status: 'waiting_approval', approval: ask({ command }) })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: again.routes, inView: false }, async (d) => {
    await d.click(d.button('Decline'));
    await d.settle(60);
    assert.deepEqual(again.decisions.map((x) => x.decision), ['deny'], 'Decline needs no reading');
  });
});

test('a long action is met at its start once: at its end he is left there while the page reads again; the next question starts at its own start', async () => {
  const long = (id) => task({ status: 'waiting_approval', approval: ask({ id, command: Array.from({ length: 161 }, (_, i) => `echo ${id} ${i}`).join('\n'), arguments: null }) });
  const c = codeServer({ tasks: [long('a1')] });
  // The sizes jsdom has not got: a page with no room for the code beside the talk, 600 high and 4000 long, whose action starts at 500.
  const seed = (d) => {
    globalThis.ResizeObserver = class { constructor(cb) { this.cb = cb; } observe(el) { this.cb([{ target: el, contentRect: { width: 600, height: 600 } }]); } unobserve() {} disconnect() {} };
    const el = d.w.HTMLElement.prototype; const scroller = () => d.q('.code-scroll');
    Object.defineProperty(el, 'scrollHeight', { configurable: true, get() { return this === scroller() ? 4000 : 0; } });
    Object.defineProperty(el, 'clientHeight', { configurable: true, get() { return this === scroller() ? 600 : 0; } });
    el.getBoundingClientRect = function () { const y = this === scroller() ? 0 : 500 - (scroller()?.scrollTop ?? 0); return { x: 0, y, top: y, bottom: y, left: 0, right: 0, width: 0, height: 0 }; };
  };
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes, seed }, async (d) => {
    const el = d.q('.code-scroll');
    assert.equal(d.q('.code-paper'), null, 'the code stands under the talk');
    await d.waitFor(() => el.scrollTop === 488, { what: 'its start' });
    await d.act(async () => { el.scrollTop = 3400; el.dispatchEvent(new d.w.Event('scroll')); });
    const reads = () => d.requests.filter((r) => /\/projects\/p1\/code$/.test(r.url)).length;
    const was = reads();
    await d.waitFor(() => reads() > was + 2, { what: 'the page to read again' });
    assert.equal(el.scrollTop, 3400, 'left where he is');
    c.tasks = [long('a2')];
    await d.waitFor(() => d.q('[data-question="a2"]'), { what: 'the next question' });
    assert.equal(el.scrollTop, 488, 'the next one from its start');
  });
});

test('having read one question is not having read the next', async () => {
  const c = codeServer({ tasks: [waiting] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes, inView: false }, async (d) => {
    await d.reveal();
    assert.equal(d.button('Allow once').disabled, false);
    c.tasks = [task({ status: 'waiting_approval', approval: ask({ id: 'a2', command: 'npm publish' }) })];
    await d.waitFor(() => d.q('[data-question="a2"]'), { what: 'the next question' });
    assert.equal(d.button('Allow once').disabled, true);
  });
});

test('nothing of the call is lost: what is not a repetition of what is shown is shown', async () => {
  const { actionParts } = await model();
  const long = 'y'.repeat(4000);
  assert.deepEqual(actionParts(edit({ oldText: 'a', newText: 'b' }, { arguments: { path: 'a.js', old: 'a', new: 'b', mode: 'create' } })).rest, [['mode', 'create']]);
  assert.deepEqual(actionParts(edit({ oldText: 'a', newText: long }, { arguments: { content: `${long}end` } })).rest.map(([k, v]) => [k, v.length]), [['content', 4003]]);
  assert.equal(actionParts(edit({ oldText: 'a', newText: long }, { arguments: { content: long } })).rest.length, 1, 'a text that may be cut never counts as shown');
  assert.deepEqual(actionParts(ask({ arguments: { command: 'npm test', cwd: '/repo', env: { A: 1 } } })).rest, [['cwd', '/repo'], ['env', '{\n  "A": 1\n}']]);
  assert.deepEqual(actionParts(ask({ action: 'network', command: '', arguments: 'https://example.org/x' })).rest.map((r) => r[1]), ['https://example.org/x']);
  assert.deepEqual(actionParts(edit({ oldText: 'a', newText: 'b' }, { paths: ['a.js', 'b.js'] })).paths, ['a.js', 'b.js']);
});

test('"Allow for this task" only where today\'s card offers it', async () => {
  const { questionWords } = await model();
  const { hasStandingAnswer } = await server.ssrLoadModule('/src/v2/lib/task-model.ts');
  for (const action of ['read_repository', 'edit_file', 'execute_command', 'install_dependency', 'network', 'delete', 'git_push', 'open_browser', 'external_account', 'none', 'review_change', 'approve_plan', 'something_new']) {
    const a = ask({ action, plan: { goal: 'x', steps: [] } });
    assert.equal(!!questionWords(a).standing, hasStandingAnswer(a), action);
    assert.ok(questionWords(a).title.endsWith('?'), action);
  }
});

test('the question stands in the place of the box, is announced, and leaves the focus where it is', async () => {
  const c = codeServer({ tasks: [task()] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    assert.ok(box(d) && !d.question());
    const link = d.button('Stop this task…'); link.focus();
    c.tasks = [waiting];
    await d.waitFor(() => d.question(), { what: 'the question' });
    assert.equal(box(d), null);
    assert.equal(d.w.document.activeElement, link);
    assert.equal(d.q('.code-act [role="status"]').textContent, 'Approval needed: Run this command? ');
    assert.equal(d.q('[data-question]').getAttribute('role'), 'group');
    assert.equal(d.w.document.getElementById(d.q('[data-question]').getAttribute('aria-labelledby')).textContent, 'Run this command?');
  });
});

test('in the middle of writing it only says that it is there; it comes when he stops, and his words are back after the answer', async () => {
  const c = codeServer({ tasks: [task()] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    await d.act(async () => { box(d).focus(); });
    await d.setValue(box(d), 'and then the footer');
    c.tasks = [waiting];
    await d.waitFor(() => /Run this command\?/.test(d.q('[data-code-box]')?.textContent ?? ''), { what: 'the note in the box' });
    assert.equal(d.question(), null);
    assert.equal(d.w.document.activeElement, box(d), 'he goes on writing');
    assert.match(d.q('.code-act [role="status"]').textContent, /Run this command/, 'a screen reader hears it now');
    await d.act(async () => { box(d).blur(); });
    assert.ok(d.question());
    await d.click(d.button('Decline'));
    await d.waitFor(() => box(d), { what: 'the box again' });
    assert.equal(box(d).value, 'and then the footer');
    assert.deepEqual(c.decisions.map((x) => x.decision), ['deny']);
  });
});

test('a press in the moment it appears was meant for the box, and is no answer', async () => {
  const c = codeServer({ tasks: [waiting] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    const { ARM } = await d.ssr('/src/v2/lib/answer-guard.ts');
    ARM.ms = 60_000;
    try { for (const b of ['Allow once', 'Decline', 'Allow for this task']) await d.click(d.button(b)); assert.equal(c.decisions.length, 0); } finally { ARM.ms = 0; }
    await d.click(d.button('Allow for this task'));
    await d.settle(60);
    assert.deepEqual(c.decisions, [{ decision: 'approve_all', approvalId: 'a1' }]);
  });
  assert.match(fs.readFileSync(path.join(V2, 'lib', 'answer-guard.ts'), 'utf8'), /ARM = \{ ms: [1-9]\d{2} \}/);
});

test('answered with the keyboard, the focus goes to the talk and not to nowhere', async () => {
  const c = codeServer({ tasks: [waiting] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    d.button('Allow once').focus();
    await d.click(d.button('Allow once'));
    await d.waitFor(() => !d.question(), { what: 'the answer' });
    await d.settle(40);
    assert.equal(d.w.document.activeElement, d.q('.code-scroll'));
  });
});
