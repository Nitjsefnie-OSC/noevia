'use strict';
// "Waiting for you": one line above every page and one page (#/waiting) for code tasks and agents' runs that need his answer. What matters here: one count from one
// list, no answer and nothing of a card in the list, a row opens the original card, and it never says "nothing" when it does not know. The whole shell in jsdom
// (not a real browser: qa/v2-waiting.cjs looks at sizes); synthetic data. That the real server answers this way: rs/bins/noevia-server/tests/suite_2/agents_feed.rs.
if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { Object.assign(this, { x, y, width: w, height: h, top: y, left: x, right: x + w, bottom: y + h }); } }; }
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { task, APPROVAL, codeServer } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const NOW = Date.now();
const SECRET = 'made-up-argument-that-belongs-on-the-card';
const row = (id, over = {}) => ({ id, projectId: 'p1', projectName: 'Kitchen', title: `Task ${id}`, status: 'waiting_approval', stage: null, updatedAt: NOW - 60000, approvalAction: 'execute_command', ...over });
const run = (id, over = {}) => ({ id, title: `Run ${id}`, channel: 'tasks', state: 'needs-input', bucket: 'needs-you', elapsedMs: 5, createdAt: NOW - 9000, trigger: 'manual', kind: 'task', archived: false, ...over });
const LOCKED = () => json({ error: 'diary_tainted_external_refused', code: 'diary_tainted_external_refused' }, 403);
const world = (over = {}) => ({ code: [row('t1')], total: undefined, runs: [run('r1'), run('r2', { state: 'running', bucket: 'active' })], codeAnswer: null, runsAnswer: null, summary: null, flags: { codeHarness: true, agents: true }, ...over });

async function shell(w, { role = 'admin', phone = false, hash = '#/chat' } = {}, fn) {
  const c = codeServer({ tasks: [task({ id: 't1', status: 'waiting_approval', task: 'Task t1', approval: APPROVAL })] });
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { chats: [], freeChats: [], projects: [{ id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 }], folders: [] };
    if (rel === '/api/features') return { flags: w.flags, features: [] };
    if (rel === '/api/code/active') return w.codeAnswer ? w.codeAnswer() : { tasks: w.code, total: w.total ?? w.code.length };
    if (rel === '/api/code/tasks') return { tasks: w.code, total: w.code.length };
    if (rel.startsWith('/api/agents/summary')) return w.summary ? w.summary() : { needsYou: 1, unread: 0, running: 0, since: NOW, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
    if (rel.startsWith('/api/agents/feed')) return { items: [{ id: 'f1', kind: 'approval', runId: 'r1', channel: 'tasks', title: 'Approval needed', createdAt: NOW, readAt: null, dismissedAt: null, agent: 'Noevia agent', action: 'write_file', detail: 'To keep the list.', arguments: JSON.stringify({ text: SECRET }), approval: { id: 'ap1', state: w.runs.some((r) => r.id === 'r1' && r.state === 'needs-input') ? 'open' : 'approved' } }], next: null };
    if (rel === '/api/agents/approvals/ap1' && method === 'POST') { w.runs = w.runs.map((r) => (r.id === 'r1' ? { ...r, state: 'done', bucket: 'finished' } : r)); return { state: body.choice === 'approve' ? 'approved' : 'rejected' }; }
    if (/^\/api\/agents\/runs(\?|$)/.test(rel)) {
      if (w.runsAnswer) return w.runsAnswer();
      const q = new URLSearchParams(rel.split('?')[1]);
      return { runs: w.runs.filter((r) => !q.get('state') || r.state === q.get('state')) };
    }
    return c.routes(rel, method, body);
  };
  return withDom(server, { role, hash, handler }, async (d) => {
    d.w.DOMRect = globalThis.DOMRect; d.w.ResizeObserver = globalThis.ResizeObserver; // the agents' page has a panel that can be dragged wider
    d.w.matchMedia = (q) => ({ matches: phone && q === '(max-width: 767px)', addEventListener() {}, removeEventListener() {} });
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { setModeIntent } = await d.ssr('/src/v2/shell/mode-intent.ts'); setModeIntent('classic');
    const { ARM } = await d.ssr('/src/v2/components/Question.tsx'); ARM.ms = 0;
    const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
    const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const E = d.React.createElement;
    await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
    await d.settle(400);
    // jsdom follows a hash link by itself, a task later.
    const follow = async (el) => { await d.click(el); await d.settle(300); };
    const goTo = async (to) => { await d.act(async () => { d.w.location.hash = to; }); await d.settle(300); };
    /** He looks at the tab again: everything is asked at once. */
    const look = async () => { await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }); await d.settle(250); };
    // Novie's page waits and asks by timers of its own: they must not keep the file open.
    try { return await fn({ ...d, follow, goTo, look }); } finally { (await d.ssr('/src/v2/data/streaming-state.ts')).clearChatStreams(); }
  });
}
const line = (d) => d.q('[data-waiting-line]');
const page = (d) => d.q('[data-waiting-page]');
const items = (d) => d.qa('[data-waiting-item]').map((x) => x.dataset.waitingItem);

test('the rules: only what waits, the longest first; one run is one thing; a failed read is not counted, and nothing known is not "nothing"', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/waiting-model.ts');
  const code = m.codeWaits([row('new', { updatedAt: 9 }), row('old', { updatedAt: 1 }), row('x', { status: 'running' }), row('odd/id', { updatedAt: 10, projectId: 'p 1' })]);
  assert.deepEqual(code.map((x) => x.key), ['code/old', 'code/new', 'code/odd/id']);
  assert.equal(code[2].hash, '#/code/p%201/odd%2Fid');
  const agents = m.agentWaits([run('b', { createdAt: 2, channel: 'garden' }), run('a', { createdAt: 1 }), run('c', { state: 'running' }), run('d', { archived: true })]);
  assert.deepEqual(agents.map((x) => [x.key, x.where, x.hash]), [['agents/a', '', '#/agents/tasks/a'], ['agents/b', '#garden', '#/agents/tasks/b']]);
  const read = (list, over = {}) => ({ items: list, failed: false, locked: false, loaded: true, ...over });
  assert.equal(m.waitingLine([read(code), read(agents)], '#/chat'), 5);
  assert.equal(m.waitingLine([read([]), read([])], '#/chat'), null);
  assert.equal(m.waitingLine([read(code, { failed: true }), read(agents)], ''), 2, 'old rows are not counted');
  assert.equal(m.waitingLine([read(code, { failed: true }), read([])], ''), 'unknown');
  assert.equal(m.waitingLine([read([code[0]]), read([])], code[0].hash), null, 'he is looking at it');
  assert.equal(m.waitingLine([read(code), read([])], code[0].hash), 3);
});

test('the line stands above every page, with one number for both; the list itself has none; a tab says only its own', async () => {
  await shell(world(), {}, async (d) => {
    for (const hash of ['#/chat', '#/projects', '#/agents', '#/diary', '#/make']) {
      await d.goTo(hash);
      assert.equal(line(d)?.textContent, '2 things wait for you', hash);
    }
    await d.goTo('#/agents');
    assert.match(d.q('[data-slim-menu] [data-mode="code"]').textContent, /1 waiting for you/);
    assert.equal(d.q('nav[data-rail-mode="agents"] .badge').textContent, '1', "Code's own is not said again on the agents' tasks");
    await d.follow(line(d));
    assert.equal(d.w.location.hash, '#/waiting');
    assert.equal(line(d), null);
    assert.deepEqual(items(d), ['code/t1', 'agents/r1']);
    assert.match(d.w.document.title, /^Waiting for you · /);
  });
});

test("where Code's own list is on screen the line leaves its tasks to the list; where the list is away it counts them", async () => {
  await shell(world(), { hash: '#/code' }, async (d) => {
    assert.match(d.q('[data-rail-list="code"]').textContent, /Waiting for you.*Task t1/);
    assert.equal(line(d).textContent, '1 more thing waits for you');
    await d.click(d.q('nav[data-rail-mode="code"] [aria-label="Collapse sidebar"]')); await d.settle(100);
    assert.equal(line(d).textContent, '2 things wait for you', 'the list is put away');
  });
  await shell(world({ runs: [] }), { hash: '#/code' }, async (d) => { assert.equal(line(d), null, 'the list says it all'); });
  await shell(world({ code: [] }), { hash: '#/code' }, async (d) => { assert.equal(line(d).textContent, '1 thing waits for you', 'not one more: Code has none'); });
  await shell(world(), { phone: true, hash: '#/code' }, async (d) => {
    assert.equal(line(d).textContent, '1 more thing waits for you');
    await d.goTo('#/code/new');
    assert.equal(line(d).textContent, '2 things wait for you');
  });
});

test('a very small phone can put the line away while he types: it carries the mark for that, and the bar then keeps clear of the camera itself', async () => {
  await shell(world(), { phone: true }, async (d) => { assert.equal(line(d).closest('[data-active-tasks]') !== null, true); });
  const css = require('node:fs').readFileSync(require('node:path').join(__dirname, '../../src/v2/components/waiting.css'), 'utf8');
  assert.match(css, /main:not\(\[data-little-room\], \[data-little-room\] \*\):has\(\.waiting-line\) \.top\[data-mobile\]/);
});

test('nothing waits: no line, whatever runs; the page says so, and that other places are not on it', async () => {
  const w = world({ code: [row('t1', { status: 'running', approvalAction: null })], runs: [run('r2', { state: 'running' })] });
  await shell(w, {}, async (d) => {
    assert.equal(line(d), null);
    await d.goTo('#/waiting');
    assert.match(page(d).textContent, /Nothing from Code or Agents waits for you\./);
    assert.match(page(d).textContent, /Only Code and Agents are on this list so far/);
  });
});

test('a row tells the title, the place and the kind, and nothing of the card; the page has no way to answer and asks for no card', async () => {
  await shell(world(), { hash: '#/waiting' }, async (d) => {
    const rows = d.qa('[data-waiting-item]').map((x) => [...x.querySelectorAll('.waiting-title, .waiting-about')].map((y) => y.textContent));
    assert.deepEqual(rows, [['Task t1', 'Code · Kitchen · Run commands'], ['Run r1', 'Agents']]);
    assert.equal(page(d).querySelectorAll('button, input, [data-question], .nv-approval').length, 0);
    assert.ok(!page(d).innerHTML.includes(SECRET) && !page(d).textContent.includes('npm test'));
    assert.equal(d.requests.filter((r) => /\/api\/agents\/feed|\/api\/projects\/p1\/code|\/api\/agents\/approvals/.test(r.url)).length, 0);
    assert.equal(d.requests.filter((r) => r.method !== 'GET' && /agents|code/.test(r.url)).length, 0);
  });
});

test('a row opens the original card with its whole text; answered there, the line and the row are gone without waiting for the next turn', async () => {
  await shell(world(), { hash: '#/waiting' }, async (d) => {
    await d.follow(d.q('[data-waiting-item="code/t1"]'));
    assert.equal(d.w.location.hash, '#/code/p1/t1');
    await d.waitFor(() => d.q('[data-question]'), { what: "Code's own question" });
    assert.match(d.q('[data-code-page="task"]').textContent, /npm test/);
    assert.equal(line(d).textContent, '1 more thing waits for you', "Code's list is beside it");

    await d.goTo('#/agents/tasks/r1');
    const card = await d.waitFor(() => d.q('[data-run-approval-card]'), { what: "the run's own card" });
    assert.ok(card.textContent.includes(SECRET), 'the whole argument');
    await d.click(card.querySelector('[data-agent-action="deny"]'));
    await d.waitFor(() => line(d)?.textContent === '1 thing waits for you', { what: 'the line without it', timeout: 5000 });
    assert.deepEqual(d.requests.filter((r) => r.url.includes('/approvals/')).map((r) => r.body), [{ choice: 'reject' }]);
    await d.follow(line(d));
    assert.deepEqual(items(d), ['code/t1']);
    // The one thing left: on its own page the line would only point at itself.
    await d.follow(d.q('[data-waiting-item="code/t1"]'));
    assert.equal(line(d), null);
    await d.goTo('#/chat');
    assert.equal(line(d).textContent, '1 thing waits for you');
  });
});

test('a place that cannot be read is said, never "nothing"; its old rows stay but are not counted, and Try again asks again', async () => {
  const w = world({ runs: [] });
  await shell(w, {}, async (d) => {
    assert.equal(line(d).textContent, '1 thing waits for you');
    w.codeAnswer = () => json({ error: 'boom' }, 500);
    await d.look();
    assert.equal(line(d).textContent, "Couldn't check what waits for you");
    await d.follow(line(d));
    assert.match(page(d).querySelector('[role="alert"]').textContent, /^Code: couldn't be read just now/);
    assert.doesNotMatch(page(d).textContent, /Nothing from Code|boom/);
    assert.match(page(d).querySelector('[role="alert"]').textContent, /may be out of date/);
    assert.deepEqual(items(d), ['code/t1']);
    w.codeAnswer = null; w.code = [];
    await d.click(page(d).querySelector('[role="alert"] button')); await d.settle(200);
    assert.match(page(d).textContent, /Nothing from Code or Agents waits for you/);
  });
  const other = world({ runsAnswer: () => json({ error: 'boom' }, 500) });
  await shell(other, {}, async (d) => {
    assert.equal(line(d).textContent, '1 thing waits for you', "Code's is still counted");
    await d.follow(line(d));
    assert.match(page(d).querySelector('[role="alert"]').textContent, /^Agents: couldn't be read/);
    assert.doesNotMatch(page(d).textContent, /out of date/, 'nothing old is listed');
  });
  await shell(world({ code: [], summary: () => json({ error: 'boom' }, 502) }), {}, async (d) => { assert.equal(line(d).textContent, "Couldn't check what waits for you"); });
});

test('while the Diary read lock is on the page says that it shows nothing, not that nothing waits; when it comes off, both are asked again', async () => {
  const w = world({ codeAnswer: LOCKED, runsAnswer: LOCKED });
  await shell(w, {}, async (d) => {
    assert.equal(line(d), null);
    await d.goTo('#/waiting');
    assert.match(page(d).textContent, /Code: not shown while the Diary read lock is on/);
    assert.match(page(d).textContent, /Agents: not shown while the Diary read lock is on/);
    assert.doesNotMatch(page(d).textContent, /Nothing from/);
    w.codeAnswer = null; w.runsAnswer = null;
    await d.look();
    assert.deepEqual(items(d), ['code/t1', 'agents/r1']);
    assert.doesNotMatch(page(d).textContent, /read lock/);
  });
});

test('each account is asked only for what it has: a member only for agents, and with both switched off nobody for anything', async () => {
  const asked = (d) => ['/api/code/active', '/api/agents/runs'].map((u) => d.requests.some((r) => r.url.startsWith(u)));
  await shell(world(), { role: 'member' }, async (d) => {
    assert.equal(line(d).textContent, '1 thing waits for you');
    assert.deepEqual(asked(d), [false, true]);
  });
  await shell(world({ flags: {} }), { hash: '#/waiting' }, async (d) => {
    assert.deepEqual(asked(d), [false, false]);
    assert.match(page(d).textContent, /Nothing from Code or Agents waits for you/);
  });
});

test('where the tab is Novie the list uses the name of her menu, never hers, and the menu shows the same number', async () => {
  await shell(world({ flags: { codeHarness: true, agents: true, novieTab: true } }), { hash: '#/agents' }, async (d) => {
    const earlier = await d.waitFor(() => d.byText('nav[data-rail-mode="agents"] button', 'Earlier tasks'), { what: 'the row' });
    assert.equal(earlier.querySelector('.badge').textContent, '1');
    await d.goTo('#/waiting');
    assert.equal(d.q('[data-waiting-item="agents/r1"] .waiting-about').textContent, 'Earlier tasks');
    assert.match(page(d).textContent, /Only Code and Earlier tasks are on this list/);
    assert.doesNotMatch(page(d).textContent, /Novie|Agents/);
  });
});

test('more code tasks than the server lists: the page says that one may be missing', async () => {
  await shell(world({ total: 140 }), { hash: '#/waiting' }, async (d) => { assert.match(page(d).textContent, /Showing 1 of 140 active tasks/); });
});

test('on a phone Back goes to the page he came from; opened by its address, to the tab he is in', async () => {
  await shell(world(), { phone: true, hash: '#/projects/p1' }, async (d) => {
    await d.follow(line(d));
    const back = d.q('.back-btn');
    assert.equal(back.getAttribute('aria-label'), 'Back: Projects');
    await d.follow(back);
    assert.equal(d.w.location.hash, '#/projects/p1');
  });
});

test('hidden marks in a title are made visible, and a task without a title has a name', async () => {
  await shell(world({ code: [row('t1', { title: 'Tidy \u202Eup' }), row('t2', { title: null, updatedAt: NOW })], runs: [] }), { hash: '#/waiting' }, async (d) => {
    const titles = d.qa('.waiting-title').map((x) => x.textContent);
    assert.ok(!titles[0].includes('\u202E'), JSON.stringify(titles[0]));
    assert.equal(titles[1], 'Code task');
  });
});
