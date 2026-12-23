'use strict';
// The Code tab's page (who has the tab at all: v2-code-tab.test.cjs; a member's read-only view: v2-member-code-view.test.cjs). Start, follow, answer, stop; every failure is a fixed sentence. jsdom through
// Vite SSR against an in-memory harness (not a real browser, and no real task was run).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, json } = require('./v2-dom-harness.cjs');
const { openProject, openCode, count } = require('./v2-project-world.cjs');
const { task, APPROVAL, codeServer } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const FLAGS = { codeHarness: true };
const choose = (d, el, value) => d.act(async () => { Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(el, value); el.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
const tick = (d, el) => d.act(async () => { el.dispatchEvent(new d.w.MouseEvent('click', { bubbles: true, cancelable: true })); });
const box = (d, label) => d.qa('label').find((l) => l.textContent.trim() === label)?.querySelector('input');

test('a project has no Code tab any more and asks nothing about code; it stays usable', async () => {
  const c = codeServer();
  await openProject(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.deepEqual(d.tabs(), []);
    assert.ok(d.q('textarea[aria-label="Project instructions"]'));
    assert.equal(count(d.requests, /\/code(\/|$)/), 0);
  });
  await openProject(server, { flags: { ...FLAGS, deepResearch: true }, routes: (rel, ...rest) => (rel === '/api/projects/p1/research' ? { budget: {}, available: true, reason: null, jobs: [] } : c.routes(rel, ...rest)) }, async (d) => {
    assert.deepEqual(d.tabs(), ['Overview', 'Research'], 'the others stay');
  });
});

test('a project whose code the server does not give, or cannot read, says so in one sentence; the second can be asked again', async () => {
  const gone = codeServer();
  await openCode(server, { flags: FLAGS, routes: (rel, method, body) => (/\/code$/.test(rel) ? json({ error: 'project not found' }, 404) : gone.routes(rel, method, body)) }, async (d) => {
    assert.match(d.text(), /Code isn't available for this project\./);
    assert.equal(d.q('[data-code-box]'), null);
  });
  const c = codeServer({ fail: { read: true } });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.match(d.text(), /Could not load the tasks\./);
    c.fail.read = false;
    await d.click(d.button('Try again'));
    await d.settle(100);
    assert.ok(d.q('[data-code-box]'));
  });
});

test('an administrator gets the box with the repositories, what the task may do (the defaults on), and Start off until something is typed', async () => {
  const c = codeServer();
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.deepEqual([...d.q('select[aria-label="Repository"]').options].map((o) => o.value), ['api', 'web']);
    assert.equal(box(d, 'Read the repository').checked, true);
    assert.equal(box(d, 'Run commands').checked, false);
    assert.equal(d.button('Start task').disabled, true);
    assert.equal(count(d.requests, /\/code$/, 'GET'), 1, 'one read');
    assert.match(d.text(), /No tasks yet/);
    assert.match(d.text(), /sandbox: no passwords or keys, and no network at all/);
  });
});

test('start: the repository, request, allowed things, harness and site list are sent; the task shows, the form is held while it runs, and polling stops when it ends', async () => {
  const c = codeServer();
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await choose(d, d.q('select[aria-label="Repository"]'), 'web');
    await d.click(box(d, 'Run commands'));
    await d.click(box(d, 'Reach the network'));
    await d.setValue(d.q('input[aria-label="Sites it may reach"]'), 'registry.npmjs.org  pypi.org');
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Fix the failing test');
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.deepEqual(c.starts, [{ repository: 'web', prompt: 'Fix the failing test', capabilities: ['read_repository', 'edit_file', 'execute_command', 'network'], harness: 'pi', promptPreparation: 'direct', domains: ['registry.npmjs.org', 'pypi.org'] }]);
    assert.match(d.q('[data-task-id="t1"]').textContent, /Fix the failing test/);
    assert.match(d.q('[data-task-id="t1"]').textContent, /Running/);
    assert.equal(d.w.location.hash, '#/code/p1/t1', 'the task opens as a conversation');
    assert.equal(d.q('textarea[aria-label="What the task should do"]'), null, 'one task at a time');
    assert.ok(d.button('Stop this task…'));
    const reads = count(d.requests, /\/code$/, 'GET');
    await d.settle(200);
    assert.ok(count(d.requests, /\/code$/, 'GET') > reads, 'reads again while it runs');
    c.tasks = [task({ status: 'completed', result: { tools: 3, allowed: 2, refused: 1, denied: 0 }, meta: { harness: 'pi', harnessVersion: null, protocolVersion: 1, usage: { input: 1, output: 2, total: 1234 }, context: { used: 1, size: 8000, percent: 12 }, commands: 2, failedCommands: 1, messageChunks: 1, limitations: ['No cost reported'] } })];
    await d.settle(200);
    assert.match(d.text(), /Finished after 3 tool calls/);
    assert.match(d.text(), /3 tool calls · 2 allowed · 1 declined by you · 0 refused by Noevia/);
    assert.match(d.text(), /1,234 tokens · context 12% of 8,000 · 2 commands, 1 failed/);
    assert.match(d.text(), /What this assistant did not report \(1\)/);
    const idle = count(d.requests, /\/code$/, 'GET');
    await d.settle(250);
    assert.equal(count(d.requests, /\/code$/, 'GET'), idle, 'no polling once nothing runs');
  });
});

test('the planner preparation can stop for a plan first: approvePlan is sent only when it is chosen and checked; the direct choice sends none', async () => {
  const c = codeServer();
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.equal(d.byText('label', 'Let me read the plan before it runs'), undefined, 'only with the planner');
    await choose(d, d.q('select[aria-label="How it prepares"]'), 'planner');
    assert.ok(d.byText('label', 'Let me read the plan before it runs'));
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it');
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.equal(c.starts[0].promptPreparation, 'planner');
    assert.equal(c.starts[0].approvePlan, true);
  });
});

test('no network proxy: Reach the network and Install things are off with the reason, no site box, and they are never sent', async () => {
  const c = codeServer({ network: false, networkState: 'unconfigured' });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.equal(box(d, 'Reach the network').disabled, true);
    assert.equal(box(d, 'Install dependencies').disabled, true);
    assert.equal(d.q('input[aria-label="Sites it may reach"]'), null);
    assert.match(d.text(), /works offline with what the repository already has/);
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it');
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.deepEqual(c.starts[0].capabilities, ['read_repository', 'edit_file']);
  });
});

test('code-egress proxy down (networkState unavailable): shows proxy-down notice and disables network capabilities (#3902)', async () => {
  const c = codeServer({ network: false, networkState: 'unavailable' });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.equal(box(d, 'Reach the network').disabled, true);
    assert.equal(box(d, 'Install dependencies').disabled, true);
    assert.match(d.text(), /network proxy is not answering right now/i);
  });
});

test('no repository: the form says so and nothing can be started', async () => {
  const c = codeServer({ repositories: [] });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.match(d.text(), /No repository is registered on this server/);
    assert.equal(d.q('textarea[aria-label="What the task should do"]').disabled, true);
    assert.equal(d.button('Start task').disabled, true);
  });
});

test('a failed start is a fixed sentence, never a route or a status line; 403 and 409 have their own', async () => {
  const c = codeServer({ fail: { start: { status: 500 } } });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it');
    await d.click(d.button('Start task'));
    await d.settle(100);
    const said = d.q('[role="alert"]').textContent;
    assert.match(said, /The task did not start\. Nothing was changed\. Try again\./);
    assert.doesNotMatch(said, /\/api\/|HTTP|Stub/);
    c.fail.start = { status: 403, error: 'x' };
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.match(d.text(), /Only an administrator can start a coding task/);
    c.fail.start = { status: 409, error: 'x' };
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.match(d.text(), /already running for this project, or the coding harness is off/);
  });
});

test('a permission question has the three answers, shows the command, and an answer sends the id of the card shown; a failed answer keeps its message', async () => {
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: APPROVAL })], fail: { decide: 500 } });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    const card = d.q('[role="group"][aria-label="The task is asking permission"]');
    assert.match(card.textContent, /Run commands — Run the tests/);
    assert.match(card.textContent, /npm test/);
    assert.deepEqual([...card.querySelectorAll('button')].map((b) => b.textContent), ['Allow once', 'Decline', 'Allow for this task']);
    await d.click(d.button('Allow once'));
    await d.settle(200);
    assert.match(d.q('[role="alert"]').textContent, /Your answer did not go through\. Try again\./);
    assert.ok(d.q('[role="group"][aria-label="The task is asking permission"]'), 'the question is still there');
    c.fail.decide = 0;
    await d.click(d.button('Allow once'));
    await d.settle(200);
    assert.deepEqual(c.decisions.map((x) => x.approvalId), ['a1', 'a1']);
    assert.match(d.text(), /Finished/);
  });
});

test('a delete or a push is asked every time: no "Allow for this task"', async () => {
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: { ...APPROVAL, action: 'delete', title: 'Remove notes.md', command: '' } })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    assert.equal(d.byText('button', 'Allow for this task'), undefined);
    assert.match(d.text(), /asked every time/);
  });
});

test('approval details (07a): the files the action targets are listed (first five and a count), and a closed "What each answer does" states each answer and the no-answer rule', async () => {
  const paths = ['src/a.ts', 'src/b.ts', 'src/c.ts', 'src/d.ts', 'src/e.ts', 'src/f.ts', 'src/g.ts'];
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: { ...APPROVAL, action: 'edit_file', title: 'Tidy the helpers', command: '', paths } })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    const card = d.q('[role="group"][aria-label="The task is asking permission"]');
    const files = card.querySelector('[data-approval-files]');
    assert.ok(files, 'the target files are on the card');
    assert.deepEqual([...files.querySelectorAll('li')].map((li) => li.textContent), paths.slice(0, 5));
    assert.match(files.textContent, /and 2 more/);
    const scope = card.querySelector('details[data-approval-scope]');
    assert.ok(scope && !scope.open, 'the answer rules are folded away by default');
    assert.equal(scope.querySelector('summary').textContent, 'What each answer does');
    assert.deepEqual([...scope.querySelectorAll('dt')].map((x) => x.textContent), ['Allow once', 'Allow for this task', 'Decline']);
    assert.match(scope.textContent, /Later actions of the same kind in this task run without asking, until the task ends\./);
    assert.match(scope.textContent, /If nobody answers in time, the action is not run\./);
    assert.deepEqual([...card.querySelectorAll('button')].map((b) => b.textContent), ['Allow once', 'Decline', 'Allow for this task'], 'the three answers are unchanged');
    assert.doesNotMatch(card.textContent, /expire|until \d/i, 'no expiry is invented');
  });
});

test('approval details (07a): a delete has no "Allow for this task" rule; a command with no paths shows no file list', async () => {
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: { ...APPROVAL, action: 'delete', title: 'Remove notes.md', command: '', paths: ['notes.md'] } })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    const scope = d.q('details[data-approval-scope]');
    assert.deepEqual([...scope.querySelectorAll('dt')].map((x) => x.textContent), ['Allow once', 'Decline']);
    assert.deepEqual([...d.q('[data-approval-files]').querySelectorAll('li')].map((li) => li.textContent), ['notes.md']);
  });
  const c2 = codeServer({ tasks: [task({ status: 'waiting_approval', approval: APPROVAL })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c2.routes }, async (d) => {
    assert.equal(d.q('[data-approval-files]'), null);
    assert.ok(d.q('details[data-approval-scope]'));
  });
});

test('stopping a task is confirmed first, with what stays and what is lost; Keep it running sends nothing', async () => {
  const c = codeServer({ tasks: [task()] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    await d.click(d.button('Stop this task…'));
    await d.settle(60);
    const dialog = d.q('[role="alertdialog"]');
    assert.match(dialog.textContent, /stays in the repository/);
    assert.match(dialog.textContent, /refused/);
    await d.click(d.dialogButton('Keep it running'));
    await d.settle(40);
    assert.equal(c.cancels, 0);
    await d.click(d.button('Stop this task…'));
    await d.settle(60);
    await d.click(d.dialogButton('Stop task'));
    await d.settle(150);
    assert.equal(c.cancels, 1);
    assert.match(d.q('[data-task-id="t1"]').textContent, /Stopped by you/);
  });
});

test('outcome words: blocked, not accepted, interrupted and an unreadable record each say what happened without the server\'s words', async () => {
  const c = codeServer({ tasks: [
    task({ id: 'b', status: 'failed', lifecycle: 'blocked', stages: [{ from: null, to: 'planned', revision: 1, at: 1 }], pipeline: { maxLoops: 1, merge: false, plan: null, evidence: [], audit: null }, error: 'ECONNRESET at x:9' }),
    task({ id: 'n', status: 'completed', result: { pipeline: true, accepted: false, tools: 1 }, pipeline: { maxLoops: 1, merge: false, plan: null, evidence: [], audit: null } }),
    task({ id: 'i', status: 'interrupted' }), { id: 'u', status: 'unreadable' }] });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    const words = { b: /Blocked/, n: /Not accepted/, i: /Interrupted/, u: /record can.t be read/ };
    for (const [id, re] of Object.entries(words)) assert.match(d.q(`[data-task-id="${id}"]`).textContent, re, `row ${id}`);
    assert.match(d.text(), /Some need a look/);
    await d.goTo('#/code/p1/b');
    assert.match(d.q('[data-task-id="b"]').textContent, /Blocked/);
    assert.match(d.q('[data-task-id="b"]').textContent, /Blocked before the coding assistant started/);
    assert.match(d.q('[data-task-id="b"]').textContent, /The task stopped with an error\./);
    assert.doesNotMatch(d.text(), /ECONNRESET/);
    await d.goTo('#/code/p1/n');
    assert.match(d.text(), /Not accepted/);
    await d.goTo('#/code/p1/i');
    assert.match(d.q('[data-task-id="i"]').textContent, /Interrupted before it finished/);
    await d.goTo('#/code/p1/u');
    assert.match(d.q('[data-task-id="u"]').textContent, /record can.t be read/);
  });
});

test('a failed refresh keeps what was shown and says it may be out of date', async () => {
  const c = codeServer({ tasks: [task()] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    c.fail.read = true;
    await d.settle(200);
    assert.match(d.text(), /may be out of date/);
    assert.ok(d.q('[data-task-id="t1"]'));
    assert.doesNotMatch(d.text(), /\/api\//);
  });
});
