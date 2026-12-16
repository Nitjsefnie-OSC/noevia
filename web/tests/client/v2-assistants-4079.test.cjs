'use strict';
// #4079: a new assistant's "Open the ongoing conversation" led to "may have been deleted", and New assistant offered no tools.
// jsdom through Vite SSR with the in-memory world of v2-spaces-world.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { makeWorld, mountShell } = require('./v2-spaces-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

/** The world with one assistant's conversation answered as `history()` says (a list, or a Response). */
function talking(history) {
  const world = makeWorld({ workspace: { projects: [], freeChats: [] } });
  Object.assign(world.specialists[0], { projectId: 'specialist-cw1', chatId: 'specialist-chat-cw1' });
  const base = world.handler;
  const handler = (rel, method, body) => {
    if (rel === '/api/chats/specialist-chat-cw1/history' && method === 'GET') {
      const h = history();
      return Array.isArray(h) ? { history: h, revision: 'r1' } : h;
    }
    return base(rel, method, body);
  };
  return { world, handler };
}
const openButton = (d) => d.byText('main button', 'Open the ongoing conversation');
const at = (handler, hash) => ({ role: 'admin', hash, handler });

test('an assistant with nothing said yet offers no conversation to open, and says so', async () => {
  const { handler } = talking(() => []);
  await withDom(server, at(handler, '#/assistants/cw1'), async (d) => {
    await mountShell(d);
    await d.settle(200);
    assert.ok(!openButton(d));
    assert.match(d.q('main').textContent, /There is no saved conversation yet\./);
  });
});

for (const [name, history] of [['a saved message', () => [{ role: 'user', content: 'Hello.' }]], ['a read that fails', () => json({ error: 'boom' }, 500)]]) {
  test(`the conversation is offered after ${name}`, async () => {
    const { handler } = talking(history);
    await withDom(server, at(handler, '#/assistants/cw1'), async (d) => {
      await mountShell(d);
      await d.settle(200);
      assert.ok(openButton(d));
      assert.doesNotMatch(d.q('main').textContent, /no saved conversation/);
    });
  });
}

test('a direct link to an empty assistant conversation points back to the assistant instead of saying it was deleted', async () => {
  const { handler } = talking(() => []);
  await withDom(server, at(handler, '#/chat/specialist-chat-cw1'), async (d) => {
    await mountShell(d);
    await d.settle(300);
    assert.match(d.q('main').textContent, /There is no saved conversation here\./);
    assert.doesNotMatch(d.q('main').textContent, /may have been deleted/);
    await d.click(d.byText('main button', 'Open the assistant'));
    await d.settle(200);
    assert.equal(d.w.location.hash, '#/assistants/cw1');
  });
});

for (const [status, body] of [[500, { error: 'boom' }], [422, { error: 'This chat cannot be opened.' }]]) {
  test(`a direct link whose history read answers ${status} says it could not be loaded, never that nothing is saved`, async () => {
    const { handler } = talking(() => json(body, status));
    await withDom(server, at(handler, '#/chat/specialist-chat-cw1'), async (d) => {
      await mountShell(d);
      await d.settle(300);
      const main = d.q('main').textContent;
      assert.match(main, /This chat could not be loaded\./);
      assert.doesNotMatch(main, /no saved conversation|may have been deleted/);
      assert.ok(d.q('main [inert] textarea'), 'nothing can be typed into a conversation that did not load');
    });
  });
}

test('the empty direct-link screen is not headed "New chat"', async () => {
  const { handler } = talking(() => []);
  await withDom(server, at(handler, '#/chat/specialist-chat-cw1'), async (d) => {
    await mountShell(d);
    await d.settle(300);
    // The topbar title also names the tab.
    assert.match(d.w.document.title, /^Chat · /);
  });
});

const openNew = async (d) => {
  await mountShell(d);
  await d.click(d.byText('main button', 'New assistant'));
  await d.settle(200);
};
const toggle = (d, label) => d.q(`[role=dialog] [role=switch][aria-label="${label}"]`);

test('the tools chosen in New assistant are sent with it, and two descriptions speak of the assistant, not a project', async () => {
  const world = makeWorld();
  const base = world.handler;
  const handler = (rel, method, body) => (rel === '/api/toolboxes' && method === 'GET'
    ? { toolboxes: [
        { id: 'core', label: 'Core', description: "full reads of this project's knowledge files", source: 'builtin' },
        { id: 'project-docs', label: 'Project documents', description: 'the files attached to this project', source: 'mcp', inApp: true },
        { id: 'web-search', label: 'Web search', description: 'Search the web.', source: 'mcp', inApp: true },
      ] }
    : base(rel, method, body));
  await withDom(server, at(handler, '#/assistants'), async (d) => {
    await openNew(d);
    const dialog = d.q('[role=dialog]').textContent;
    assert.match(dialog, /Tools it may use/);
    assert.match(dialog, /this assistant's own files/);
    assert.doesNotMatch(dialog, /this project/);
    await d.setValue(d.q('[role=dialog] input'), 'Scout');
    await d.click(toggle(d, 'Web search'));
    await d.click(d.byText('[role=dialog] button', 'Create assistant'));
    await d.settle(250);
    const post = world.calls.find((c) => c.method === 'POST' && c.url === '/api/specialists');
    assert.deepEqual(post.body.toolboxes, ['web-search']);
  });
});

test('choosing only a tool counts as an edit: closing asks before it is thrown away', async () => {
  const world = makeWorld();
  await withDom(server, at(world.handler, '#/assistants'), async (d) => {
    await openNew(d);
    await d.click(d.q('[role=dialog] [role=switch]'));
    await d.click(d.q('[role=dialog] [data-slot="dialog-close"]'));
    await d.settle(150);
    assert.match(d.q('[role=alertdialog]').textContent, /Discard/);
  });
});


test('a create refused while the tool list is being prepared says to try again in a moment', async () => {
  const world = makeWorld();
  const base = world.handler;
  const handler = (rel, method, body) => (rel === '/api/specialists' && method === 'POST'
    ? json({ error: 'The tool list is being prepared. Try again in a moment.', code: 'tools_unavailable' }, 503)
    : base(rel, method, body));
  await withDom(server, at(handler, '#/assistants'), async (d) => {
    await openNew(d);
    await d.setValue(d.q('[role=dialog] input'), 'Scout');
    await d.click(d.byText('[role=dialog] button', 'Create assistant'));
    await d.settle(250);
    assert.match(d.q('[role=dialog]').textContent, /The tool list is still being prepared\. Try again in a moment\./);
  });
});
