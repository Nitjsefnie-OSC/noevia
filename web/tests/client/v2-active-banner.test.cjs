'use strict';
// H5: the line above every page while a coding task runs or waits for the person. For an administrator with the server's codeHarness switch on;
// a member or the switch off draws nothing and sends no request for it. It shares the one list the rail badge reads. jsdom through Vite SSR.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const TASKS = [
  { id: 'a', projectId: 'p1', projectName: 'Kitchen', title: 'Fix the login', status: 'waiting_approval', stage: 'edit', updatedAt: 5, approvalAction: 'edit_file' },
  { id: 'b', projectId: 'p2', projectName: 'Garage', title: null, status: 'running', stage: 'test', updatedAt: 4, approvalAction: null },
];
async function screen(d, flagsRole) {
  void flagsRole;
  (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { ActiveTasksBanner } = await d.ssr('/src/v2/components/ActiveTasksBanner.tsx');
  await d.mount(d.React.createElement(ActiveTasksProvider, null, d.React.createElement(ActiveTasksBanner)));
  await d.settle(150);
}
const world = (over = {}) => {
  const w = { flags: { codeHarness: true }, tasks: TASKS, total: TASKS.length, fail: false, ...over };
  w.handler = (rel) => {
    if (rel === '/api/features') return { flags: w.flags };
    if (rel === '/api/code/active') return w.fail ? json({ error: 'boom' }, 500) : { tasks: w.tasks, total: w.total };
    return undefined;
  };
  return w;
};

test('a member, or the switch off, draws nothing and sends no request for tasks', async () => {
  for (const [role, flags] of [['member', { codeHarness: true }], ['admin', {}]]) {
    const w = world({ flags });
    await withDom(server, { role, handler: w.handler }, async (d) => {
      await screen(d);
      assert.equal(d.q('[aria-label="Active code tasks"]'), null, role);
      assert.equal(d.requests.filter((r) => r.url === '/api/code/active').length, 0, `${role}: no request`);
    });
  }
});

test('an administrator is told how many tasks need an answer; opening the line lists them and Open goes to the task in Code', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    const line = d.q('aside[aria-label="Active code tasks"]');
    assert.match(line.textContent, /1 code task needs your decision/);
    assert.equal(line.querySelector('button').getAttribute('aria-expanded'), 'false');
    assert.equal(line.querySelector('ul'), null, 'closed by default: one line only');
    await d.click(line.querySelector('button'));
    assert.match(line.textContent, /Kitchen · Waiting for you: Edit files/);
    assert.match(line.textContent, /Garage · Running/);
    assert.match(line.textContent, /Code task/, 'a task with no title still has a name');
    await d.click(d.q('button[aria-label="Open Kitchen, Code tab"]'));
    assert.equal(d.w.location.hash, '#/code/p1/a');
  });
});

test('with tasks but none waiting it says how many are running; with none it draws nothing', async () => {
  const w = world({ tasks: [TASKS[1]], total: 1 });
  await withDom(server, { role: 'admin', handler: w.handler }, async (d) => {
    await screen(d);
    assert.match(d.q('aside[aria-label="Active code tasks"]').textContent, /1 code task is running/);
  });
  const none = world({ tasks: [], total: 0 });
  await withDom(server, { role: 'admin', handler: none.handler }, async (d) => {
    await screen(d);
    assert.equal(d.q('aside[aria-label="Active code tasks"]'), null);
  });
});

test('more active tasks than the list holds says so; a failed read says it plainly (no server words) and can be retried', async () => {
  const w = world({ total: 9 });
  await withDom(server, { role: 'admin', handler: w.handler }, async (d) => {
    await screen(d);
    await d.click(d.q('aside[aria-label="Active code tasks"] button'));
    assert.match(d.text(), /Showing 2 of 9 active tasks/);
  });
  const bad = world({ fail: true });
  await withDom(server, { role: 'admin', handler: bad.handler }, async (d) => {
    await screen(d);
    const line = d.q('aside[aria-label="Active code tasks"]');
    assert.match(line.textContent, /Code task status is unavailable/);
    await d.click(line.querySelector('button'));
    assert.match(line.textContent, /Could not read the code tasks/);
    assert.doesNotMatch(line.textContent, /\(500\)|\/api\//);
    bad.fail = false;
    await d.click(d.byText('button', 'Try again'));
    await d.settle(100);
    assert.match(d.q('aside[aria-label="Active code tasks"]').textContent, /1 code task needs your decision/);
  });
});
