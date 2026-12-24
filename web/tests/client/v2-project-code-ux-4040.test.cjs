'use strict';
// #4040: Project Code tab UX fixes:
// 1. No duplicate "Coding assistant: Coding assistant" label for the single built-in harness.
// 2. (The sandbox line is gone: only a missing sandbox is said, v2-project-code.test.cjs.)
// 3. Run commands approval card shows the command once clearly (no triple repetition across heading,
//    command pre, and expanded JSON arguments), with collapsible raw JSON details.
// 4. Direct #/code/<id> deep link refreshes workspace when <id> is absent from cache.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openCode } = require('./v2-project-world.cjs');
const { codeServer, task } = require('./v2-code-fixtures.cjs');
const FLAGS = { codeHarness: true };

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('#4040: no duplicate Coding assistant label, and the command is shown once', async () => {
  const cmd = 'ls -la';
  const c = codeServer({
    tasks: [task({
      status: 'waiting_approval',
      approval: {
        id: 'a-cmd-1',
        action: 'execute_command',
        title: cmd,
        command: cmd,
        arguments: { command: cmd },
        paths: [],
      },
    })],
  });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    const text = d.text();
    // 1. Never duplicate "Coding assistant: Coding assistant".
    assert.doesNotMatch(text, /Coding assistant:\s*Coding assistant/, 'harness label must not duplicate Coding assistant');

    // 3. The command is shown once, whole; the question does not repeat it, nor do the call's own details.
    assert.equal(text.split(cmd).length - 1, 1, text);
    assert.equal(d.q('[role="group"][aria-label="Command"] .code-text').textContent, cmd);
    assert.equal(d.question().title, 'Run this command?');
    assert.equal(d.qa('[data-action-rest]').length, 0);
  });
});

test('#4040: direct #/code/<id> deep link refreshes workspace when project is missing from cache', async () => {
  const newProject = { id: 'p-fresh-4040', name: 'Fresh Synthetic Project', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 10, updatedAt: 10 };
  let workspaceCalls = 0;
  const c = codeServer();
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') {
      workspaceCalls += 1;
      // First load (cached) does not yet include the newly created project; refresh returns it.
      return { projects: workspaceCalls >= 2 ? [newProject] : [], freeChats: [] };
    }
    if (rel === '/api/features') return { flags: FLAGS };
    if (rel === `/api/projects/${newProject.id}/code`) return c.routes(`/api/projects/p1/code`, method, body);
    return undefined;
  };
  await withDom(server, { hash: `#/code/${newProject.id}`, handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { CodeSurface } = await d.ssr('/src/v2/surfaces/Code.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(CodeSurface)));
    await d.settle(350);

    assert.ok(workspaceCalls >= 2, `expected workspace refresh on missing deep-linked project (got ${workspaceCalls} calls)`);
    assert.match(d.text(), /Fresh Synthetic Project/, 'deep-linked project opened after refresh');
  });
});
