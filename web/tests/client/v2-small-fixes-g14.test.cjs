'use strict';
// Small bugs found in live checks of v2: the Agents page's code-task block said "Live code tasks - Live - 0 active" and showed raw server text;
// Settings > Layout listed Agents under Surfaces for a member who cannot open it; the chat starters were unlabelled when "Show unfinished
// features" is on; cancelling a download sent no JSON body where the classic page sent {}. jsdom through Vite SSR.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const SRC = path.join(__dirname, '..', '..', 'src');
const read = (...p) => fs.readFileSync(path.join(SRC, ...p), 'utf8');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function codeTasks(d) {
  (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { TasksTab } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  await d.mount(d.React.createElement(ActiveTasksProvider, null, d.React.createElement(TasksTab, { channels: ['general'], focus: null, lean: true })));
  await d.settle(150);
}

test('code tasks: the block is called "Code tasks" with an honest running count, and a failed read is one fixed sentence', async () => {
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { codeHarness: true } };
    if (rel === '/api/code/active') return json({ error: 'ECONNREFUSED 10.250.0.130:8021 /api/code/active' }, 500);
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await codeTasks(d);
    const block = d.q('section[aria-label="Code tasks"]');
    assert.ok(block, 'the block is named Code tasks');
    assert.doesNotMatch(block.textContent, /Live/);
    assert.match(block.textContent, /0 running/);
    assert.doesNotMatch(block.textContent, /active/);
    assert.match(block.textContent, /Code task status could not be loaded right now\./);
    assert.doesNotMatch(block.textContent, /ECONNREFUSED|10\.250|\/api\//, 'no server words');
  });
});

test('code tasks: running and waiting tasks are counted apart; a refused cancel says a fixed sentence, never the server\'s line', async () => {
  const tasks = [
    { id: 'a', projectId: 'p1', projectName: 'Kitchen', title: 'Fix the login', status: 'waiting_approval', stage: 'edit', updatedAt: 5, approvalAction: 'edit_file' },
    { id: 'b', projectId: 'p2', projectName: 'Garage', title: 'Run the tests', status: 'running', stage: 'test', updatedAt: 4, approvalAction: null },
  ];
  const handler = (rel, method) => {
    if (rel === '/api/features') return { flags: { codeHarness: true } };
    if (rel === '/api/code/active') return { tasks, total: 2 };
    if (method === 'POST' && /\/cancel$/.test(rel)) return json({ error: 'HTTP 500 at /srv/noevia/code.cjs:88' }, 500);
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await codeTasks(d);
    const block = d.q('section[aria-label="Code tasks"]');
    assert.match(block.querySelector('h2').textContent, /1 running · 1 waiting for you/);
    await d.click(d.byText('section[aria-label="Code tasks"] button', 'Cancel'));
    await d.settle();
    assert.match(block.textContent, /Could not cancel the task\./);
    assert.doesNotMatch(block.textContent, /HTTP 500|code\.cjs/);
  });
});

test('Settings > Layout lists only the surfaces this person can open', async () => {
  const { surfaceListHint } = await server.ssrLoadModule('/src/v2/lib/unfinished-model.ts');
  const base = { unfinished: false, agentsAvailable: false, isAdmin: false, diaryEnabled: true, spacesAvailable: false, assistantsAvailable: false };
  assert.equal(surfaceListHint(base), 'Chat, Projects, Diary, Engine', 'a member with no agent backend: no Agents');
  assert.equal(surfaceListHint({ ...base, isAdmin: true }), 'Chat, Projects, Diary, Engine', 'an administrator alone does not get Agents: the server has to say it is on')
  assert.equal(surfaceListHint({ ...base, agentsAvailable: true, diaryEnabled: false, spacesAvailable: true, assistantsAvailable: true }), 'Chat, Agents, Projects, Assistants, Engine');
  const dialog = read('v2', 'shell', 'SettingsPage.tsx');
  assert.match(dialog, /surfaceListHint\(facts/, 'the page uses it');
  assert.doesNotMatch(read('v2', 'shell', 'layout-model.ts'), /Chat, Agents, Projects, Diary, Engine/, 'no fixed list that names Agents for everyone');
});

test('chat starters are the real starters only: no Sample badge or sample rows, whatever "Show unfinished features" says', () => {
  const chat = read('v2', 'surfaces', 'Chat.tsx');
  assert.doesNotMatch(chat, /chat\.sample|SUGGESTIONS/);
});

test('cancelling a download sends an empty JSON object as the body, as the classic Models page did', async () => {
  await withDom(server, { role: 'admin', handler: (rel, method) => (method === 'POST' && /\/cancel$/.test(rel) ? { ok: true } : undefined) }, async (d) => {
    const { cancelDownloadJob } = await d.ssr('/src/v2/data/engine-api.ts');
    await cancelDownloadJob('job 1');
    const sent = d.requests.find((r) => r.method === 'POST');
    assert.equal(sent.url, '/api/model-manager/downloads/job%201/cancel');
    assert.deepEqual(sent.body, {});
  });
});
