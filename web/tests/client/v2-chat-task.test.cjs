'use strict';
// L38 PR 7a: the Chat | Task switch and the "Task runs inside a project" banner are gone; every message goes as a chat message. A chat that already
// holds a task still shows its card with its status, the permission question (three answers), Cancel and Retry. jsdom through Vite SSR with a fetch stub.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { standInView } = require('./v2-project-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Dinners', updatedAt: 1, createdAt: 1 }], createdAt: 1, updatedAt: 1 };
const FREE = [{ id: 'f1', title: 'Loose chat', updatedAt: 2, createdAt: 1 }];
const APPROVAL = { id: 'a1', action: 'execute_command', title: 'Run the tests', kind: 'command', command: 'npm test', paths: [], reason: 'To check the change', arguments: { cwd: '/repo' }, diff: null };
const task = (over = {}) => ({ id: 't1', status: 'running', stage: 'Working', error: null, createdAt: 1, updatedAt: 1, task: 'x', branch: 'task/x', capabilities: [], steps: [{ id: 's1', title: 'Read the repository', status: 'done' }], plan: null, assistantOutput: { text: 'Looking at the code', truncated: false }, approval: null, meta: null, identityHash: null, result: null, ...over });
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });

function world({ flags = { codeHarness: true }, repos = [{ id: 'api' }, { id: 'web' }], startStatus = 200, state = task({ status: 'waiting_approval', approval: APPROVAL }), history = [{ role: 'user', content: 'Earlier' }, { role: 'assistant', content: 'Earlier answer' }] } = {}) {
  const w = { flags, state, saved: [], decisions: [], cancels: 0, starts: [] };
  w.handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: w.flags };
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: FREE };
    if (/^\/api\/chats\/(c1|f1)\/history$/.test(rel) && method === 'GET') return { history, revision: 'r1' };
    if (/\/history$/.test(rel) && method === 'POST') { w.saved.push(body); return { ok: true, revision: 'r2' }; }
    if (rel === '/api/projects/p1/code' && method === 'GET') return { repositories: repos, capabilities: [], defaultCapabilities: [], harnesses: [], promptPreparation: [], sandboxed: true, tasks: [] };
    if (rel === '/api/projects/p1/code/t1' && method === 'GET') return w.state;
    if (rel === '/api/projects/p1/code/t1/approve' && method === 'POST') { w.decisions.push(body); w.state = task({ status: 'completed', stage: null, assistantOutput: { text: 'All done', truncated: false } }); return { ok: true }; }
    if (rel === '/api/projects/p1/code/t1/cancel' && method === 'POST') { w.cancels++; w.state = task({ status: 'cancelled', stage: null }); return w.state; }
    if (rel === '/api/chat' && method === 'POST') {
      if (body.mode === 'cowork') { w.starts.push(body); return startStatus === 200 ? { task: { taskId: 't1', branch: 'task/x', repository: body.repository } } : json({ error: 'Stub: HTTP 409 /api/chat harness secret words' }, startStatus); }
      return sse({ type: 'delta', text: 'A normal reply.' }, { type: 'done', model: 'm' });
    }
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return w;
}
async function screen(d) {
  (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
}
const radios = (d) => d.qa('[role="radiogroup"][aria-label="What the next message does"] [role="radio"]');
const codeRequests = (d) => d.requests.filter((r) => /\/code(\/|$)/.test(r.url));
const GONE = /Task runs inside a project|Runs a coding task|Open Projects|Start a new Task session/;
const taskHistory = (repository = 'api') => [{ role: 'user', content: 'Fix it' }, { role: 'assistant', content: `Started a task in **${repository}**.`, coworkTask: { projectId: 'p1', taskId: 't1', repository } }];

test('no role, flag or chat shows a Chat | Task switch, a banner, or an Open Projects link, and none sends a code request', async () => {
  for (const [role, flags, hash] of [['member', { codeHarness: true }, '#/chat/c1'], ['admin', {}, '#/chat/c1'], ['admin', { codeHarness: true }, '#/chat/c1'], ['admin', { codeHarness: true }, '#/chat/f1'], ['admin', { codeHarness: true }, '#/chat']]) {
    const w = world({ flags, history: hash === '#/chat' ? [] : undefined });
    await withDom(server, { role, hash, handler: w.handler }, async (d) => {
      await screen(d);
      const label = `${role} ${JSON.stringify(flags)} ${hash}`;
      assert.equal(radios(d).length, 0, label);
      assert.equal(d.q('button[data-mode-trigger]'), null, label);
      assert.doesNotMatch(d.text(), GONE, label);
      assert.equal(d.byText('button', 'Open Projects'), undefined, label);
      assert.deepEqual(codeRequests(d), [], label);
    });
  }
});

test('an empty free chat has the plain composer: no Task option, no banner', async () => {
  const w = world({ history: [] });
  await withDom(server, { role: 'admin', hash: '#/chat/f1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.ok(d.q('textarea[aria-label="Message"]'));
    assert.equal(radios(d).length, 0);
    assert.doesNotMatch(d.text(), GONE);
    assert.deepEqual(codeRequests(d), []);
  });
});

test('in a project chat an administrator\'s message is a chat message: it is never started as a task', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Fix the failing test');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(400);
    assert.equal(w.starts.length, 0, 'no task started');
    assert.ok(d.requests.some((r) => r.url === '/api/chat' && r.body.mode === 'chat'));
    assert.match(d.text(), /A normal reply\./);
  });
});

/** The chat with one waiting question. `inView` false: its end is held back until `reveal()`. */
async function asked(approval, fn, inView = true) {
  const w = world({ history: taskHistory('web'), state: task({ status: 'waiting_approval', approval: { ...APPROVAL, ...approval } }) });
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: w.handler }, async (d) => {
    const { reveal, restore } = standInView(d, inView);
    try { await screen(d); await fn(d, w, { reveal, card: d.q('[data-approval="open"]'), answers: () => [...d.q('[data-approval="open"]').querySelectorAll('button')].filter((b) => /Allow|Decline|Accept/.test(b.textContent)).map((b) => `${b.textContent}${b.disabled ? ' (off)' : ''}`) }); } finally { restore(); }
  });
}
const EDIT = { action: 'edit_file', title: 'Edit a.js', command: '', arguments: null, paths: ['a.js'], diff: { path: 'a.js', oldText: 'one\ntwo\n', newText: 'one\n2\n' } };

test('the card allows only what is whole on it: a second file, a cut text or a missing change can only be declined, with the way to Code', async () => {
  const L = 'x'.repeat(4000);
  for (const [why, a] of Object.entries({
    'two files, only the first change came': { ...EDIT, paths: ['a.js', 'b.js'] },
    'the new text may be cut': { ...EDIT, diff: { path: 'a.js', oldText: 'a', newText: L } },
    'the old text may be cut': { ...EDIT, diff: { path: 'a.js', oldText: L, newText: 'a' } },
    'an edit without its change': { ...EDIT, diff: null, arguments: { path: 'a.js' } },
    'a command nobody handed over': { command: '', arguments: null },
  })) {
    await asked(a, async (d, w, { card, answers }) => {
      assert.deepEqual(answers(), ['Decline'], why);
      assert.match(card.textContent, /can.t be shown in full, so you can only decline it/, why);
      assert.ok(!card.querySelector('[data-approval-scope]'), `${why}: nothing says what an Allow would do`);
      await d.click(d.byText('button', 'Open in Code'));
      assert.equal(d.w.location.hash, '#/code/p1/t1', why);
      assert.deepEqual(w.decisions, []);
    });
  }
  await asked({ ...EDIT, paths: ['a.js', 'b.js'] }, async (d, w) => { await d.click(d.byText('button', 'Decline')); await d.settle(100); assert.deepEqual(w.decisions, [{ decision: 'deny', approvalId: 'a1' }]); });
});

test('the card shows a whole action as Code does: removed lines too, every file, the rest of the call, all of it plain text', async () => {
  const PLANT = '<img src=x onerror=alert(1)>';
  const files = Array.from({ length: 7 }, (_, i) => `f${i}.js`);
  await asked({ ...EDIT, diff: { path: 'a.js', oldText: 'one\ntwo\n', newText: `one\n${PLANT}\n` }, arguments: { mode: PLANT } }, async (d, w, { card, answers }) => {
    assert.deepEqual([...card.querySelectorAll('[data-line]')].map((x) => [x.dataset.line, x.querySelector('.code-text').textContent]), [['same', 'one'], ['del', 'two'], ['add', PLANT], ['same', PLANT]]);
    assert.ok(!card.querySelector('img'));
    assert.deepEqual(answers(), ['Allow once', 'Decline', 'Allow for this task']);
    assert.ok(!d.byText('button', 'Open in Code'));
  });
  await asked({ action: 'delete', command: '', arguments: null, paths: files }, async (d, w, { card, answers }) => {
    assert.deepEqual([...card.querySelectorAll('[data-approval-files] li')].map((x) => x.textContent), files, 'not the first five');
    assert.deepEqual(answers(), ['Allow once', 'Decline']);
  });
});

test('a server that lists every change: the card shows them all and allows them; what is cut, also in a note, can only be declined', async () => {
  const one = (path, oldText, newText, over = {}) => ({ path, oldText, newText, oldCut: false, newCut: false, ...over });
  const two = [one('a.js', 'a\n', 'b\n'), one('b.js', null, 'new\n')];
  await asked({ ...EDIT, paths: ['a.js', 'b.js'], changes: two, changesTotal: 2 }, async (d, w, { card, answers }) => {
    assert.deepEqual([...card.querySelectorAll('[data-action-change] .code-head > span:first-child')].map((x) => x.textContent), ['a.js', 'b.js']);
    assert.deepEqual([...card.querySelectorAll('[data-action-before]')].map((x) => x.textContent), ['This is the new text. What was there before isn’t known.'], 'no old text for the second');
    assert.deepEqual(answers(), ['Allow once', 'Decline', 'Allow for this task']);
  });
  // A second change to the same file, which the old field never showed.
  const again = [one('a.js', 'a\n', 'b\n'), one('a.js', 'c\n', 'SECOND\n')];
  await asked({ ...EDIT, changes: again, changesTotal: 2 }, async (d, w, { card, answers }) => { assert.match(card.textContent, /SECOND/); assert.ok(answers().includes('Allow once')); });
  for (const [changes, says] of [[[again[0]], /1 more change isn.t listed/], [[again[0], { ...again[1], newCut: true }], /Part of this change is missing here/]]) {
    await asked({ ...EDIT, changes, changesTotal: 2 }, async (d, w, { card, answers }) => { assert.match(card.textContent, says); assert.deepEqual(answers(), ['Decline']); });
  }
  await asked({ ...EDIT, changes: [two[0]], changesTotal: 2 }, async (d, w, { card, answers }) => { assert.match(card.textContent, /1 more change isn.t listed/); assert.deepEqual(answers(), ['Decline']); });
  await asked({ arguments: null, changes: [], changesTotal: 0, notes: [{ text: 'It on', cut: true }] }, async (d, w, { card, answers }) => { assert.match(card.textContent, /The rest of this note is missing/); assert.deepEqual(answers(), ['Decline']); });
});

test('a finished change is not accepted in chat, reviewed or not: its lines are not on the card; a plan stands there whole and can be approved', async () => {
  const REVIEW = { action: 'review_change', title: 'Accept', kind: 'review', command: '', reason: '', arguments: { branch: 'task/x', baseSha: 'a1', headSha: 'b2' }, diff: null };
  for (const review of [undefined, { status: 'completed', reviewer: 'planner', verdict: 'approve', summary: 'Good', findings: [] }]) {
    await asked({ ...REVIEW, review }, async (d, w, { card }) => {
      assert.deepEqual([...card.querySelectorAll('button')].map((b) => b.textContent), ['Decline', 'Open in Code']);
      await d.click(d.byText('button', 'Decline')); await d.settle(100);
      assert.deepEqual(w.decisions, [{ decision: 'deny', approvalId: 'a1' }]);
    });
  }
  await asked({ action: 'approve_plan', title: 'Plan', command: '', reason: '', arguments: { goal: 'x' }, plan: { goal: 'Ship the fix', steps: [{ do: 'Write a failing test', done_when: 'It fails' }] } }, async (d, w, { card }) => {
    assert.match(card.textContent, /Write a failing test/);
    assert.deepEqual([...card.querySelectorAll('button')].map((b) => b.textContent), ['Approve the plan', 'Decline']);
    await d.click(d.byText('button', 'Approve the plan')); await d.settle(100);
    assert.deepEqual(w.decisions, [{ decision: 'approve', approvalId: 'a1' }]);
  });
});

test('until the end of a long command was in view the card only takes a Decline, and says how far it goes on', async () => {
  const command = Array.from({ length: 161 }, (_, i) => `echo ${i}`).join('\n');
  await asked({ command, arguments: null }, async (d, w, { reveal, card, answers }) => {
    assert.deepEqual(answers(), ['Allow once (off)', 'Decline', 'Allow for this task (off)']);
    assert.equal(card.querySelector('[data-question-more]').textContent, 'It goes on below: 161 lines in all');
    assert.equal(card.querySelectorAll('[data-line]').length, 161, 'none of it folded away');
    await reveal();
    assert.deepEqual(answers(), ['Allow once', 'Decline', 'Allow for this task']);
    assert.ok(!card.querySelector('[data-question-more]'));
    await d.click(d.byText('button', 'Allow once')); await d.settle(100);
    assert.deepEqual(w.decisions, [{ decision: 'approve', approvalId: 'a1' }]);
  }, false);
});

test('a saved task: the card shows, and the permission question has the three classic answers', async () => {
  const w = world({ history: taskHistory('web') });
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: w.handler }, async (d) => {
    const { restore } = standInView(d);
    try {
    await screen(d);
    const card = d.q('section[aria-label="Task in web"]');
    assert.ok(card, 'the task card shows');
    assert.match(card.textContent, /Waiting for your approval/);
    assert.match(card.textContent, /Run commands — Run the tests/);
    assert.match(card.textContent, /npm test/);
    assert.ok(d.byText('button', 'Allow once') && d.byText('button', 'Decline') && d.byText('button', 'Allow for this task'));
    assert.match(d.text(), /Branch task\/x/);
    await d.click(d.byText('button', 'Allow once'));
    await d.settle(250);
    assert.deepEqual(w.decisions, [{ decision: 'approve', approvalId: 'a1' }]);
    assert.match(d.q('section[aria-label="Task in web"]').textContent, /Completed/);
    assert.match(d.q('section[aria-label="Task in web"]').textContent, /All done/);
    assert.equal(d.byText('button', 'Cancel task'), undefined, 'no Cancel once it has finished');
    } finally { restore(); }
  });
});

test('Cancel stops a running task; Retry starts a task again, never a chat reply; a start refused by the server reads as a fixed sentence', async () => {
  const w = world({ state: task({ status: 'running' }), history: taskHistory('api') });
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.match(d.q('section[aria-label="Task in api"]').textContent, /Running/);
    await d.click(d.byText('button', 'Cancel task'));
    await d.settle(100);
    assert.equal(w.cancels, 1);
    assert.match(d.q('section[aria-label="Task in api"]').textContent, /Cancelled/);
    assert.ok(d.byText('button', 'Retry as a new task'), 'a stopped task can be retried');
    await d.click(d.byText('button', 'Retry as a new task'));
    await d.settle(300);
    assert.equal(w.starts.length, 1);
    assert.equal(w.starts[0].message, 'Fix it');
    // The start request keeps its shape (projectId, chatId, repository, message, wire mode, spaceId, client time), and the chat keeps the task reference so it survives a reload.
    const { clientSentAt, clientTimeZone, ...start } = { ...w.starts[0] };
    assert.ok(clientSentAt && clientTimeZone, 'the client time travels with the start');
    assert.deepEqual(start, { projectId: 'p1', chatId: w.starts[0].chatId, repository: 'api', message: 'Fix it', mode: 'cowork', spaceId: 'p1' });
    const last = w.saved[w.saved.length - 1];
    const reply = last.history.find((h) => h.coworkTask);
    assert.deepEqual(reply.coworkTask, { projectId: 'p1', taskId: 't1', repository: 'api' });
    assert.equal(d.requests.some((r) => r.url === '/api/chat' && r.body.mode === 'chat'), false, 'not also sent as chat');
  });
  const refused = world({ startStatus: 409, state: task({ status: 'cancelled', stage: null }), history: taskHistory('api') });
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: refused.handler }, async (d) => {
    await screen(d);
    await d.click(d.byText('button', 'Retry as a new task'));
    await d.settle(300);
    assert.match(d.text(), /The coding harness is off on this server, so the task did not start\./);
    assert.doesNotMatch(d.text(), /secret words|HTTP 409|\/api\//);
    assert.equal(d.requests.some((r) => r.url === '/api/chat' && r.body.mode === 'chat'), false);
    const retry = d.byText('button', 'Retry');
    assert.ok(retry);
    await d.click(retry);
    await d.settle(300);
    assert.equal(refused.starts.length, 2, 'retried as a task, not as a chat');
  });
});

test('a saved chat with a task shows its card again after a reload; a normal Chat message still goes as chat', async () => {
  const history = [{ role: 'user', content: 'Fix it' }, { role: 'assistant', content: 'Started a task in **api**.', coworkTask: { projectId: 'p1', taskId: 't1', repository: 'api' } }];
  const w = world({ history });
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.ok(d.q('section[aria-label="Task in api"]'));
    assert.match(d.q('section[aria-label="Task in api"]').textContent, /Waiting for your approval/);
    assert.equal(d.q('button[aria-label="Regenerate"]'), null, 'a task is not regenerated');
  });
  const plain = world();
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: plain.handler }, async (d) => {
    await screen(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Just chat');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(300);
    assert.equal(plain.starts.length, 0);
    assert.ok(d.requests.some((r) => r.url === '/api/chat' && r.body.mode === 'chat'));
    assert.match(d.text(), /A normal reply\./);
  });
});

test('a task status that cannot be read says so in a fixed sentence and keeps the chat usable', async () => {
  const w = world();
  w.state = null;
  const orig = w.handler;
  w.handler = (rel, method, body) => (rel === '/api/projects/p1/code/t1' ? json({ error: 'Stub: HTTP 500 /api/projects/p1/code/t1 boom' }, 500) : orig(rel, method, body));
  const history = [{ role: 'user', content: 'Fix it' }, { role: 'assistant', content: 'Started.', coworkTask: { projectId: 'p1', taskId: 't1', repository: 'api' } }];
  const w2 = world({ history }); const orig2 = w2.handler;
  w2.handler = (rel, method, body) => (rel === '/api/projects/p1/code/t1' ? json({ error: 'Stub: HTTP 500 /api/projects/p1/code/t1 boom' }, 500) : orig2(rel, method, body));
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: w2.handler }, async (d) => {
    await screen(d);
    assert.match(d.q('section[aria-label="Task in api"]').textContent, /task status is not available right now/);
    assert.doesNotMatch(d.text(), /boom|HTTP 500|\/api\//);
    assert.ok(d.q('textarea[aria-label="Message"]'));
  });
});

test('the card in chat keeps saying why an answer was not taken, also after it has read the task again', async () => {
  const w = world({ history: taskHistory() }); const handler = (rel, method, body) => (rel === '/api/projects/p1/code/t1/approve' ? json({ error: 'Made-up words.', code: 'busy' }, 409) : w.handler(rel, method, body));
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler }, async (d) => {
    const { restore } = standInView(d);
    try {
      await screen(d); await d.settle(100); await d.click(d.byText('button', 'Allow once')); await d.settle(2300);
      assert.match(d.q('[data-answer-refused]').textContent, /Another task of this project is working/); assert.ok(d.byText('button', 'Allow once'), 'the question still waits');
      w.state = task({ status: 'waiting_approval', approval: { ...APPROVAL, id: 'a2' } }); await d.settle(2200); assert.ok(!d.q('[data-answer-refused]'), 'it was about the one before');
    } finally { restore(); }
  });
});
