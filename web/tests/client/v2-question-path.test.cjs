'use strict';
// How a question names a file: inside the task's own folder by its place in it, everything else whole. He approves by this name (Security reviews this file).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { openCode, standInView } = require('./v2-project-world.cjs');
const { APPROVAL, task, codeServer } = require('./v2-code-fixtures.cjs');
const FLAGS = { codeHarness: true };

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const lib = () => server.ssrLoadModule('/src/v2/lib/question-path.ts');
const ROOT = '/workspaces/trees/b0143b06-2f05-4dd6-85a9-7124faf8a0de';
const change = (path) => ({ path, oldText: 'a\n', newText: 'b\n', oldCut: false, newCut: false });
/** An edit of these files; `inside` is what the server's own check says of each. */
const ask = (files, over = {}) => ({ ...APPROVAL, action: 'edit_file', title: `Edit ${files[0][0]}`, kind: 'edit', command: '', arguments: null, diff: null, paths: files.map(([p]) => p), changes: files.map(([p]) => change(p)), changesTotal: files.length, workspace: ROOT, placed: files.map(([path, inside]) => ({ path, inside })), ...over });
const F = `${ROOT}/src/tally.py`;

test('shortened only when the text begins with the folder, by whole parts, and the server says inside', async () => {
  const { shownPath } = await lib();
  const at = (path, over) => shownPath(ask([[path, true]], over), path);
  assert.deepEqual(at(F), { text: 'src/tally.py', short: true, unplaced: false });
  assert.equal(at(`${ROOT}/a b/ä.py`).text, 'a b/ä.py');
  for (const [why, path, over] of [
    ['a folder that only begins alike', `${ROOT}-other/tally.py`],
    ['the folder of another task', '/workspaces/trees/c0000000-2f05-4dd6-85a9-7124faf8a0de/tally.py'],
    ['the folder itself', ROOT], ['the folder with a stroke', `${ROOT}/`],
    ['up and out', `${ROOT}/../other/tally.py`], ['up and back in', `${ROOT}/src/../tally.py`], ['a dot', `${ROOT}/./tally.py`], ['two strokes', `${ROOT}//tally.py`], ['a stroke at the end', `${ROOT}/src/`],
    ['a backslash', `${ROOT}/src\\..\\tally.py`], ['a direction sign', `${ROOT}/src/\u202Eyp.yllat`], ['a sign nobody sees', `${ROOT}/src/\u200Btally.py`], ['a line break', `${ROOT}/src/tally.py\n/etc/passwd`], ['a space at the edge', `${ROOT}/src /tally.py`],
    ['no folder named', F, { workspace: undefined }], ['an empty folder', F, { workspace: '' }], ['one more path than the server answers for', F, { placed: Array.from({ length: 200 }, (_, i) => ({ path: `${ROOT}/${i}`, inside: true })) }], ['the root as folder', F, { workspace: '/' }], ['a folder with a stroke at its end', F, { workspace: `${ROOT}/` }], ['a folder that goes up', F, { workspace: `${ROOT}/x/..` }], ['a relative folder', F, { workspace: ROOT.slice(1) }], ['a folder that is no text', F, { workspace: 7 }],
    ['the server does not say', F, { placed: undefined }], ['it cannot say', F, { placed: [{ path: F, inside: null }] }], ['it speaks of another spelling', F, { placed: [{ path: `${F}/`, inside: true }] }], ['it says both', F, { placed: [{ path: F, inside: true }, { path: F, inside: false }] }], ['its answer is a word', F, { placed: [{ path: F, inside: 'true' }] }], ['its list is none', F, { placed: 'yes' }],
  ]) assert.deepEqual(at(path, over), { text: path, short: false, unplaced: false }, why);
  // A link that leads out: the text begins with the folder, the server's check says no.
  assert.deepEqual(shownPath(ask([[F, false]]), F), { text: F, short: false, unplaced: true });
  assert.deepEqual(shownPath(ask([['/etc/hosts', false]]), '/etc/hosts'), { text: '/etc/hosts', short: false, unplaced: true });
  assert.deepEqual(shownPath(ask([['src/a.py', true]]), 'src/a.py'), { text: 'src/a.py', short: false, unplaced: false }, 'short already');
});

/** The same question in Code, in chat and under Agents: what each shows. */
async function everywhere(approval, fn) {
  const t = task({ status: 'waiting_approval', approval });
  await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [t] }).routes }, async (d) => fn('Code', d, d.q('.code-page'), d.question()));
  await withDom(server, { role: 'admin', hash: '#/chat', handler: (rel) => (rel === '/api/projects/p1/code/t1' ? t : rel === '/api/features' ? { flags: FLAGS } : undefined) }, async (d) => {
    const { restore } = standInView(d);
    try {
      const { TaskCard } = await d.ssr('/src/v2/components/TaskCard.tsx');
      await d.mount(d.React.createElement(TaskCard, { task: { projectId: 'p1', taskId: 't1', repository: 'web' }, onRetry() {}, disabled: false })); await d.settle(150);
      await fn('chat and Agents', d, d.q('[data-approval="open"]'), null);
    } finally { restore(); }
  });
}
/** Its text without the folded whole paths. */
const open = (el) => { const c = el.cloneNode(true); for (const x of c.querySelectorAll('[data-full-paths]')) x.remove(); return c.textContent; };
const can = (el) => [...el.querySelectorAll('button')].some((b) => b.textContent === 'Allow once');

test('the question names the file inside the folder, nowhere the inner path; the whole one is folded in the details; the answers are the same', async () => {
  await everywhere(ask([[F, true]]), async (where, d, el, question) => {
    if (question) assert.equal(question.title, 'Change src/tally.py?');
    assert.equal(el.querySelector('.code-head span').textContent, 'src/tally.py', where);
    assert.ok(!open(el).includes('/workspaces'), `${where}: ${open(el)}`);
    const full = el.querySelector('[data-full-paths]');
    assert.equal(full.open, false); assert.equal(full.querySelector('p').textContent, F);
    assert.ok(!el.querySelector('[data-unplaced]')); assert.ok(can(el), where);
  });
});

test('a file the server did not find inside is named whole and marked, also when its text begins with the folder; one of two is marked, not both', async () => {
  for (const bad of ['/etc/hosts', `${ROOT}/link/hosts`]) await everywhere(ask([[F, true], [bad, false]]), async (where, d, el, question) => {
    assert.deepEqual([...el.querySelectorAll('.code-head')].slice(0, 2).map((h) => [h.querySelector('span').textContent, !!h.querySelector('[data-unplaced]')]), [['src/tally.py', false], [bad, true]], where);
    assert.match(open(el), /not confirmed to be in the task’s folder/);
    if (question) assert.match(question.detail, /A file here is not confirmed to be in the task’s folder\./);
    assert.ok(can(el), 'the answers do not change');
  });
});

test('a server without the fields: every path as it came, and nothing is claimed', async () => {
  await everywhere(ask([[F, true]], { workspace: undefined, placed: undefined }), async (where, d, el, question) => {
    if (question) assert.equal(question.title, `Change ${F}?`);
    assert.ok(open(el).includes(F), where);
    assert.ok(!el.querySelector('[data-full-paths], [data-unplaced]'), where);
  });
});

test('a file that is only listed, and one to delete, follow the same rule', async () => {
  const del = (inside) => ({ ...ask([[F, inside]]), action: 'delete', title: 'rm', changes: [], changesTotal: 0 });
  await everywhere(del(true), async (where, d, el, question) => { if (question) assert.equal(question.title, 'Delete src/tally.py?'); assert.equal(el.querySelector('.code-files li').textContent.trim(), 'src/tally.py', where); });
  await everywhere(del(false), async (where, d, el) => assert.match(el.querySelector('.code-files li').textContent, /^\/workspaces.*not confirmed to be in the task’s folder/, where));
});
