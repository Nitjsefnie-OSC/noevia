'use strict';
// C27: Chat or Task for the next message. Task starts a coding task in a project repository and shows it in the chat with its status,
// the permission question (three answers), Cancel and Retry. Offered only to an administrator while the server's codeHarness feature is on
// and only inside a project; otherwise nothing is shown and nothing is requested. jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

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
const radio = (d, mode) => radios(d).find((r) => r.getAttribute('data-mode') === mode);
const dialogButton = (d, label) => [...d.w.document.querySelectorAll('[role="alertdialog"] button')].find((b) => b.textContent.trim() === label);
const codeRequests = (d) => d.requests.filter((r) => /\/code(\/|$)/.test(r.url));

test('gating: a member, or an administrator with the code harness off, sees no Task option, no hint, and sends no code request', async () => {
  for (const [role, flags] of [['member', { codeHarness: true }], ['admin', {}]]) {
    const w = world({ flags });
    await withDom(server, { role, hash: '#/chat/c1', handler: w.handler }, async (d) => {
      await screen(d);
      assert.equal(radios(d).length, 0, `${role} with ${JSON.stringify(flags)}`);
      assert.doesNotMatch(d.text(), /Task runs inside a project|Runs a coding task/);
      assert.deepEqual(codeRequests(d), []);
    });
  }
});

test('an empty free chat shows Task disabled with why, and Open Projects; no code request is made', async () => {
  const w = world({ history: [] });
  await withDom(server, { role: 'admin', hash: '#/chat/f1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(radios(d).length, 2);
    assert.equal(radio(d, 'codeTask').disabled, true);
    assert.equal(radio(d, 'chat').getAttribute('aria-checked'), 'true');
    assert.match(d.text(), /Task runs inside a project\./);
    assert.ok(d.byText('button', 'Open Projects'));
    assert.deepEqual(codeRequests(d), []);
  });
});

test('web#300: a free chat with messages in Chat mode has no Task hint line; the disabled Task button still says why', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/chat/f1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.match(d.text(), /Earlier answer/);
    assert.equal(radio(d, 'chat').getAttribute('aria-checked'), 'true');
    assert.equal(radio(d, 'codeTask').disabled, true);
    assert.equal(radio(d, 'codeTask').getAttribute('title'), 'Task runs inside a project.');
    assert.doesNotMatch(d.text(), /Task runs inside a project\./);
    assert.equal(d.byText('button', 'Open Projects'), undefined);
    assert.deepEqual(codeRequests(d), []);
  });
});

test('in a project chat with messages, choosing Task asks to start a new session; Keep Chat changes nothing; Start new session opens an empty Task session in the same project', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(radio(d, 'codeTask').disabled, false);
    await d.click(radio(d, 'codeTask'));
    await d.settle(60);
    const dialog = d.q('[role="alertdialog"]');
    assert.ok(dialog);
    assert.match(dialog.textContent, /Start a new Task session\?/);
    assert.match(dialog.textContent, /this conversation stays as it is/);
    await d.click(dialogButton(d, 'Keep Chat'));
    await d.settle(60);
    assert.equal(radio(d, 'chat').getAttribute('aria-checked'), 'true');
    assert.match(d.text(), /Earlier answer/);
    await d.click(radio(d, 'codeTask'));
    await d.settle(60);
    await d.click(dialogButton(d, 'Start new session'));
    await d.settle(300);
    assert.equal(radio(d, 'codeTask').getAttribute('aria-checked'), 'true', 'the new session is a Task session');
    assert.doesNotMatch(d.text(), /Earlier answer/, 'an empty session');
    assert.match(d.text(), /Runs a coding task in/);
    const repo = d.q('select[aria-label="Repository"]');
    assert.deepEqual([...repo.options].map((o) => o.value), ['api', 'web']);
  });
});

async function newTaskSession(d) {
  await d.click(radio(d, 'codeTask'));
  await d.settle(60);
  await d.click(dialogButton(d, 'Start new session'));
  await d.settle(300);
}
const choose = (d, el, value) => d.act(async () => { Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(el, value); el.dispatchEvent(new d.w.Event('change', { bubbles: true })); });

test('sending in Task mode starts a task in the chosen repository, shows the card, and the permission question has the three classic answers', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    await newTaskSession(d);
    await choose(d, d.q('select[aria-label="Repository"]'), 'web');
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Fix the failing test');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(400);
    assert.equal(w.starts.length, 1);
    // #3867: the request also carries the client's send time (ms) and zone.
    const { clientSentAt, clientTimeZone, ...start } = { ...w.starts[0] };
    assert.equal(typeof clientSentAt, 'number');
    assert.ok(clientTimeZone === undefined || typeof clientTimeZone === 'string');
    assert.deepEqual(start, { projectId: 'p1', chatId: w.starts[0].chatId, repository: 'web', message: 'Fix the failing test', mode: 'cowork', spaceId: 'p1' });
    assert.equal(d.requests.some((r) => r.url === '/api/chat' && r.body.mode === 'chat'), false, 'not also sent as chat');
    const card = d.q('section[aria-label="Task in web"]');
    assert.ok(card, 'the task card shows');
    assert.match(card.textContent, /Waiting for your approval/);
    assert.match(card.textContent, /Run commands — Run the tests/);
    assert.match(card.textContent, /npm test/);
    assert.ok(d.byText('button', 'Allow once') && d.byText('button', 'Decline') && d.byText('button', 'Allow for this task'));
    assert.match(d.text(), /Branch task\/x/);
    // the chat keeps the task reference so it survives a reload
    const last = w.saved[w.saved.length - 1];
    const reply = last.history.find((h) => h.coworkTask);
    assert.deepEqual(reply.coworkTask, { projectId: 'p1', taskId: 't1', repository: 'web' });
    await d.click(d.byText('button', 'Allow once'));
    await d.settle(250);
    assert.deepEqual(w.decisions, [{ decision: 'approve', approvalId: 'a1' }]);
    assert.match(d.q('section[aria-label="Task in web"]').textContent, /Completed/);
    assert.match(d.q('section[aria-label="Task in web"]').textContent, /All done/);
    assert.equal(d.byText('button', 'Cancel task'), undefined, 'no Cancel once it has finished');
  });
});

test('Cancel stops a running task; a start refused by the server reads as a fixed sentence and Retry starts a task again, never a chat reply', async () => {
  const w = world({ state: task({ status: 'running' }) });
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    await newTaskSession(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Tidy the code');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(400);
    assert.match(d.q('section[aria-label="Task in api"]').textContent, /Running/);
    await d.click(d.byText('button', 'Cancel task'));
    await d.settle(100);
    assert.equal(w.cancels, 1);
    assert.match(d.q('section[aria-label="Task in api"]').textContent, /Cancelled/);
    assert.ok(d.byText('button', 'Retry as a new task'), 'a stopped task can be retried');
    await d.click(d.byText('button', 'Retry as a new task'));
    await d.settle(300);
    assert.equal(w.starts.length, 2);
    assert.equal(w.starts[1].message, 'Tidy the code');
  });
  const refused = world({ startStatus: 409 });
  await withDom(server, { role: 'admin', hash: '#/chat/c1', handler: refused.handler }, async (d) => {
    await screen(d);
    await newTaskSession(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Do it');
    await d.click(d.q('button[aria-label="Send"]'));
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
