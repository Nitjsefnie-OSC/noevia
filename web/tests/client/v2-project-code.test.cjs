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
const tick = (d, el) => d.act(async () => { el.dispatchEvent(new d.w.MouseEvent('click', { bubbles: true, cancelable: true })); });

test('a project\'s page has no Code page and no pill for it: with Research and Browser off there are no tabs at all', async () => {
  const none = codeServer();
  await openProject(server, { flags: FLAGS, routes: none.routes }, async (d) => {
    assert.deepEqual(d.tabs(), []);
    assert.equal(d.q('[role="tablist"]'), null);
    assert.ok(d.q('textarea[aria-label="Project instructions"]'));
    assert.equal(d.q('[data-project-code]'), null, 'no tasks, no line');
    assert.equal(d.q('textarea[aria-label="What the task should do"]'), null);
  });
  await openProject(server, { flags: { ...FLAGS, deepResearch: true }, routes: (rel, ...rest) => (rel === '/api/projects/p1/research' ? { budget: {}, available: true, reason: null, jobs: [] } : none.routes(rel, ...rest)) }, async (d) => {
    assert.deepEqual(d.tabs(), ['Overview', 'Research'], 'the others stay');
  });
  await openProject(server, { flags: {}, routes: none.routes }, async (d) => { assert.equal(count(d.requests, /\/code(\/|$)/), 0, 'Code switched off: nothing is asked'); });
});

test('a project with code tasks says so in one quiet line, which opens them in Code; an old one opens from there', async () => {
  const c = codeServer({ tasks: [task({ id: 'x', status: 'completed', task: 'Rename the helper' }), task({ id: 'y', status: 'failed', task: 'Print one recipe' }), task({ id: 'z' })] });
  await openProject(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.equal(d.q('[data-project-code]').textContent, '3 code tasks');
    await d.click(d.q('[data-project-code]'));
    assert.equal(d.w.location.hash, '#/code/p1');
  });
  await openCode(server, { flags: FLAGS, routes: c.routes, options: false }, async (d) => {
    assert.deepEqual(d.qa('.code-column [data-task-id]').map((b) => b.querySelector('span').textContent), ['Rename the helper', 'Print one recipe', 'Fix the failing test']);
    await d.click(d.q('[data-task-id="x"]'));
    await d.settle(60);
    assert.equal(d.w.location.hash, '#/code/p1/x');
    assert.ok(d.q('article, .code-said'));
  });
  await openCode(server, { flags: FLAGS, routes: c.routes, hash: '#/code/new', options: false }, async (d) => { assert.equal(d.q('.code-column [data-task-id]'), null, 'New task itself is only the box'); });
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

const SITES = 'input[aria-label="Sites it may reach"]';
const word = (d) => d.q('.code-word').textContent;
/** Chooses the network and names sites, with the choices open; then closes them. */
const wayOut = async (d, sites) => {
  await d.choose('What this task may do'); await d.choose('Reach the network'); await d.click(d.q('[data-choice-back]'));
  if (sites) { await d.choose('Sites it may reach'); await d.setValue(d.q(SITES), sites); await d.click(d.q('[data-choice-back]')); }
};
test('the network line says what is true: nothing until a site is named, then those sites without asking; the closed word says that it is on', async () => {
  await openCode(server, { flags: FLAGS, routes: codeServer().routes }, async (d) => {
    const line = async () => { await d.choose('What this task may do'); const v = d.choices().find(([n]) => n === 'Reach the network')[1]; await d.click(d.q('[data-choice-back]')); return v; };
    await wayOut(d, '');
    assert.equal(await line(), 'nothing until you name a site');
    await d.click(d.q('.code-word')); assert.equal(word(d), 'Options · network');
    for (const [sites, said] of [['pypi.org', 'pypi.org'], ['pypi.org, npmjs.org crates.io', '3 sites']]) {
      await d.click(d.q('.code-word')); assert.equal(word(d), 'Options', 'open, the lines say it');
      await d.choose('Sites it may reach'); await d.setValue(d.q(SITES), sites); await d.click(d.q('[data-choice-back]'));
      assert.equal(await line(), 'only the sites you name, without asking');
      await d.click(d.q('.code-word')); assert.equal(word(d), `Options · network: ${said}`);
    }
  });
});

test('an installation with a named site reaches it without asking: the network line says so though the network is off', async () => {
  await openCode(server, { flags: FLAGS, routes: codeServer().routes }, async (d) => {
    await d.choose('What this task may do'); await d.choose('Install dependencies');
    const line = () => d.choices().find(([n]) => n === 'Reach the network')[1];
    assert.equal(line(), 'never');
    await d.click(d.q('[data-choice-back]')); await d.choose('Sites it may reach'); await d.setValue(d.q(SITES), 'pypi.org'); await d.click(d.q('[data-choice-back]'));
    await d.choose('What this task may do');
    assert.equal(line(), 'only the sites you name, without asking');
    assert.equal(d.q('[data-may="network"]').getAttribute('aria-checked'), 'false');
  });
});

test('while a task is at work the next one can be set up, not started', async () => {
  const c = codeServer({ tasks: [task()] });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'The next one');
    await d.choose('What this task may do'); await d.choose('Run commands');
    assert.equal(d.q('[data-may="execute_command"]').getAttribute('aria-checked'), 'true');
    assert.equal(d.button('Start task').disabled, true);
  });
});

test('the network and its sites are for one task: the next starts without them, and an older stored choice of them is not taken', async () => {
  const c = codeServer();
  let key; let stored;
  const write = (d, text) => d.setValue(d.q('textarea[aria-label="What the task should do"]'), text);
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await wayOut(d, 'pypi.org');
    await d.choose('What this task may do'); await d.choose('Run commands'); await d.click(d.q('[data-choice-back]'));
    await write(d, 'One'); await d.click(d.button('Start task')); await d.settle(100);
    [[key, stored]] = Object.entries({ ...d.w.localStorage }).filter(([k]) => k.includes('codeChoices'));
    assert.doesNotMatch(stored, /network|pypi/, 'not kept on the device');
    c.tasks = [{ ...c.tasks[0], status: 'completed' }]; await d.goTo('#/code/new');
    assert.equal(word(d), 'Options');
    await write(d, 'Two'); await d.click(d.button('Start task')); await d.settle(100);
  });
  assert.deepEqual(c.starts.map((s) => [s.capabilities, s.domains]), [[['read_repository', 'edit_file', 'network', 'execute_command'], ['pypi.org']], [['read_repository', 'edit_file', 'execute_command'], []]]);
  const old = codeServer();
  const seed = (d) => d.w.localStorage.setItem(key, JSON.stringify({ capabilities: ['read_repository', 'network', 'delete'], domains: 'evil.example' }));
  await openCode(server, { flags: FLAGS, routes: old.routes, options: false, seed }, async (d) => {
    assert.equal(word(d), 'Options');
    await write(d, 'Three'); await d.click(d.button('Start task')); await d.settle(100);
    assert.deepEqual([old.starts[0].capabilities, old.starts[0].domains], [['read_repository', 'delete'], []], 'the others are remembered');
  });
});

test('New task is only the box: a short question, the project, one word for the choices, and Send, off until something is typed', async () => {
  await openCode(server, { flags: FLAGS, hash: '#/code/new', routes: codeServer().routes, options: false }, async (d) => {
    assert.equal(d.q('.code-column').textContent, '', 'no paragraph over it');
    assert.equal(d.q('textarea[aria-label="What the task should do"]').placeholder, 'What shall we build?');
    assert.deepEqual(d.qa('[data-code-box] :is(select, button)').map((x) => x.getAttribute('aria-label') || x.textContent), ['Project', 'Options', 'Start task']);
    assert.equal(d.button('Start task').disabled, true);
    assert.equal(count(d.requests, /\/code$/, 'GET'), 1, 'one read');
  });
});

test('the choices are lines, not a form: name and value, one opens alone; a choice with a single answer has no line', async () => {
  await openCode(server, { flags: FLAGS, routes: codeServer().routes }, async (d) => {
    assert.deepEqual(d.choices(), [['Repository', 'api'], ['How it prepares', 'Send my request as written'], ['What this task may do', 'read, edit']]);
    assert.equal(d.qa('#code-choices :is(select, input, fieldset, p)').length, 0);
    await d.choose('What this task may do');
    assert.deepEqual(d.choices(), [['Read the repository', 'yes'], ['Edit files', 'asks you first'], ['Run commands', 'never'], ['Reach the network', 'never'], ['Install dependencies', 'never'], ['Delete files', 'never'], ['Push to git', 'never']], 'the server\'s defaults, and nothing more');
    assert.equal(d.w.document.activeElement, d.q('[data-choice-back]'), 'the way back has the focus');
    await d.choose('Run commands');
    assert.equal(d.q('[data-may="execute_command"]').getAttribute('aria-checked'), 'true');
    await d.click(d.q('[data-choice-back]'));
    assert.deepEqual(d.choices().at(-1), ['What this task may do', 'read, edit, run commands']);
    assert.equal(d.w.document.activeElement, d.q('[data-choice="may"]'), 'and back on the line it came from');
  });
  await openCode(server, { flags: FLAGS, routes: codeServer({ repositories: [{ id: 'api' }], promptPreparation: [{ id: 'direct', label: 'x', available: true, reason: '' }] }).routes }, async (d) => {
    assert.deepEqual(d.choices(), [['What this task may do', 'read, edit']]);
  });
});

test('the last choices are remembered on this device, per project and account; what the server no longer offers does not come back', async () => {
  const c = codeServer();
  const at = (over, fn) => openCode(server, { flags: FLAGS, routes: c.routes, ...over }, fn);
  let stored;
  await at({}, async (d) => {
    await d.choose('Repository'); await d.choose('web');
    await d.choose('What this task may do'); await d.choose('Delete files'); await d.choose('Edit files');
    stored = Object.fromEntries(Object.entries({ ...d.w.localStorage }).filter(([k]) => k.includes('codeChoices')));
    assert.equal(Object.keys(stored).length, 1);
    assert.match(Object.keys(stored)[0], /codeChoices\.[^.]+\.p1$/);
  });
  const seed = (d) => { for (const [k, v] of Object.entries(stored)) d.w.localStorage.setItem(k, v); };
  await at({ seed }, async (d) => {
    assert.deepEqual(d.choices(), [['Repository', 'web'], ['How it prepares', 'Send my request as written'], ['What this task may do', 'read, delete']]);
  });
  c.capabilities = ['read_repository', 'edit_file']; c.repositories = [{ id: 'api' }];
  await at({ seed }, async (d) => {
    assert.deepEqual(d.choices().at(-1), ['What this task may do', 'read']);
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it');
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.deepEqual([c.starts[0].capabilities, c.starts[0].repository], [['read_repository'], 'api']);
  });
});

test('start: the repository, request, allowed things, harness and site list are sent; the task shows, the form is held while it runs, and polling stops when it ends', async () => {
  const c = codeServer();
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.choose('Repository');
    await d.choose('web');
    await d.choose('What this task may do');
    await d.choose('Run commands');
    await d.choose('Reach the network');
    await d.click(d.q('[data-choice-back]'));
    assert.deepEqual(d.choices().at(-1), ['Sites it may reach', 'none yet']);
    await d.choose('Sites it may reach');
    await d.setValue(d.q('input[aria-label="Sites it may reach"]'), 'registry.npmjs.org  pypi.org');
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Fix the failing test');
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.deepEqual(c.starts, [{ repository: 'web', prompt: 'Fix the failing test', capabilities: ['read_repository', 'edit_file', 'execute_command', 'network'], harness: 'pi', promptPreparation: 'direct', domains: ['registry.npmjs.org', 'pypi.org'] }]);
    assert.match(d.q('[data-task-id="t1"]').textContent, /Fix the failing test/);
    assert.match(d.q('[data-task-id="t1"]').textContent, /Working/);
    assert.equal(d.w.location.hash, '#/code/p1/t1', 'the task opens as a conversation');
    assert.equal(d.button('Start task').disabled, true, 'one task at a time');
    assert.match(d.text(), /A task is working\. One task runs per project at a time\./);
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

test('the planner preparation can stop for a plan first: approvePlan is sent only when it is chosen and on', async () => {
  const c = codeServer();
  const start = async (d) => { await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it'); await d.click(d.button('Start task')); await d.settle(100); };
  const READ = 'Let me read the plan before it runs';
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.ok(!d.choices().some(([n]) => n === READ), 'only with the planner');
    await d.choose('How it prepares');
    await d.choose('Plan it first');
    assert.deepEqual(d.choices().find(([n]) => n === READ), [READ, 'yes']);
    await start(d);
    assert.deepEqual([c.starts[0].promptPreparation, c.starts[0].approvePlan], ['planner', true]);
  });
  c.tasks = [];
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.choose('How it prepares'); await d.choose('Plan it first'); await d.choose(READ);
    await start(d);
    assert.equal('approvePlan' in c.starts[1], false);
  });
});

test('no network proxy, or one that does not answer: network and installs cannot be chosen, say why in their own line, and are never sent', async () => {
  for (const [networkState, words] of [['unconfigured', 'not on this server'], ['unavailable', 'not right now']]) {
    const c = codeServer({ network: false, networkState, defaultCapabilities: ['read_repository', 'edit_file', 'network'] });
    await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
      assert.deepEqual(d.choices().at(-1), ['What this task may do', 'read, edit'], 'no line for sites');
      await d.choose('What this task may do');
      for (const a of ['network', 'install_dependency']) { const b = d.q(`[data-may="${a}"]`); assert.deepEqual([b.disabled, b.querySelectorAll('span')[1].textContent], [true, words]); }
      await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it');
      await d.click(d.button('Start task'));
      await d.settle(100);
      assert.deepEqual(c.starts[0].capabilities, ['read_repository', 'edit_file']);
    });
  }
});

test('what is wrong stands over the box, one sentence each: no repository, no sandbox; with everything in order nothing does', async () => {
  const notes = (d) => d.qa('.code-box-note').map((x) => x.textContent);
  await openCode(server, { flags: FLAGS, routes: codeServer({ repositories: [] }).routes }, async (d) => {
    assert.deepEqual(notes(d), ['No repository is set up on this server yet; an administrator adds one.']);
    assert.equal(d.q('textarea[aria-label="What the task should do"]').disabled, true);
    assert.equal(d.button('Start task').disabled, true);
  });
  await openCode(server, { flags: FLAGS, routes: codeServer({ sandboxed: false }).routes }, async (d) => { assert.deepEqual(notes(d), ['This server runs the coding assistant beside Noevia itself, not in a sandbox.']); });
  await openCode(server, { flags: FLAGS, routes: codeServer().routes }, async (d) => { assert.deepEqual(notes(d), []); });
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

test('a permission question has the three answers, the command stands whole above it, and an answer sends the id of the one shown; a failed answer keeps it', async () => {
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: APPROVAL })], fail: { decide: 500 } });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    assert.deepEqual([d.question().title, d.question().answers], ['Run this command?', ['Decline', 'Allow for this task', 'Allow once']]);
    assert.equal(d.q('[role="group"][aria-label="Command"] .code-text').textContent, 'npm test');
    assert.match(d.text(), /Run the tests/, 'the server\'s own title');
    assert.match(d.text(), /To check the change/);
    assert.equal(d.q('[role="group"][aria-label="cwd"] .code-text').textContent, '/repo', 'what else the call carries');
    await d.click(d.button('Allow once'));
    await d.settle(200);
    assert.match(d.q('[role="alert"]').textContent, /Your answer did not go through\. Try again\./);
    assert.ok(d.question(), 'the question is still there');
    c.fail.decide = 0;
    await d.click(d.button('Allow once'));
    await d.settle(200);
    assert.deepEqual(c.decisions.map((x) => x.approvalId), ['a1', 'a1']);
    assert.equal(d.question(), null);
    assert.match(d.text(), /Finished/);
  });
});

test('a delete or a push is asked every time: no "Allow for this task", in the answers or in what they do', async () => {
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: { ...APPROVAL, action: 'delete', title: 'Remove notes.md', command: '', arguments: null, paths: ['notes.md'] } })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    assert.deepEqual([d.question().title, d.question().answers], ['Delete notes.md?', ['Decline', 'Allow once']]);
    assert.match(d.question().detail, /asked every time/);
    assert.deepEqual([...d.q('details[data-approval-scope]').querySelectorAll('dt')].map((x) => x.textContent), ['Allow once', 'Decline']);
    assert.deepEqual(d.qa('[data-approval-files] li').map((li) => li.textContent), ['notes.md']);
  });
});

test('every file it touches is listed, not the first five; "What each answer does" states each answer and the no-answer rule', async () => {
  const paths = ['src/a.ts', 'src/b.ts', 'src/c.ts', 'src/d.ts', 'src/e.ts', 'src/f.ts', 'src/g.ts'];
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: { ...APPROVAL, action: 'edit_file', title: 'Tidy the helpers', command: '', paths } })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    assert.equal(d.question().title, 'Change 7 files?');
    assert.deepEqual(d.qa('[data-approval-files] li').map((li) => li.textContent), paths);
    const scope = d.q('details[data-approval-scope]');
    assert.ok(scope && !scope.open, 'folded until he asks');
    assert.equal(scope.querySelector('summary').textContent, 'What each answer does');
    assert.match(scope.textContent, /Later actions of the same kind in this task run without asking, until the task ends\./);
    assert.match(scope.textContent, /If nobody answers in time, the action is not run\./);
    assert.doesNotMatch(d.text(), /expire|until \d/i, 'no expiry is invented');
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
    assert.equal(d.button('Stop this task…'), undefined);
  });
});

test('outcome words: blocked, not accepted, interrupted and an unreadable record each say what happened without the server\'s words', async () => {
  const c = codeServer({ tasks: [
    task({ id: 'b', status: 'failed', lifecycle: 'blocked', stages: [{ from: null, to: 'planned', revision: 1, at: 1 }], pipeline: { maxLoops: 1, merge: false, plan: null, evidence: [], audit: null }, error: 'ECONNRESET at x:9' }),
    task({ id: 'n', status: 'completed', result: { pipeline: true, accepted: false, tools: 1 }, pipeline: { maxLoops: 1, merge: false, plan: null, evidence: [], audit: null } }),
    task({ id: 'i', status: 'interrupted' }), { id: 'u', status: 'unreadable' }] });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.match(d.q('[data-task-id="u"]').textContent, /record can.t be read/, 'the list cannot hold it, so New task says it');
    const said = { b: [/Blocked before the coding assistant started/, /The task stopped with an error\./], n: [/the change was not accepted/], i: [/Interrupted before it finished/], u: [/record can.t be read/] };
    for (const [id, words] of Object.entries(said)) {
      await d.goTo(`#/code/p1/${id}`);
      for (const re of words) assert.match(d.q(`[data-task-id="${id}"]`).textContent, re, id);
      assert.doesNotMatch(d.text(), /ECONNRESET/);
    }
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
