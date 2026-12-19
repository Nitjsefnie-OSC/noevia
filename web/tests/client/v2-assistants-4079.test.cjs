'use strict';
// #4079 / #4088: a new assistant's "Open the ongoing conversation" led to "may have been deleted", New assistant offered no tools, and what
// was said to an assistant was not shown again. The conversation is now on the assistant's page.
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
const at = (handler, hash) => ({ role: 'admin', hash, handler });
const conversation = (d) => d.q('main ol[aria-label="Conversation"]');
const said = (d) => [...conversation(d).querySelectorAll('li[data-role]')].map((li) => [li.getAttribute('data-role'), li.textContent]);
const open = async (d) => { await mountShell(d); await d.settle(250); };

test('an assistant with nothing said yet says so, and offers nothing that leads nowhere', async () => {
  const { handler } = talking(() => []);
  await withDom(server, at(handler, '#/assistants/cw1'), async (d) => {
    await open(d);
    assert.match(d.q('main').textContent, /No messages yet\./);
    assert.ok(!conversation(d));
    assert.ok(!d.byText('main button', 'Open the ongoing conversation'));
  });
});

test('the saved conversation is on the assistant page, with how a reply ended', async () => {
  const { handler } = talking(() => [
    { role: 'user', content: 'My cat is called Pim.' },
    { role: 'assistant', content: 'Noted: **Pim**.' },
    { role: 'user', content: 'Tell me a long story.' },
    { role: 'assistant', content: 'Once', stopped: true },
    { role: 'user', content: 'Again.' },
    { role: 'assistant', content: '', error: true, failure: 'The model could not be reached.' },
  ]);
  await withDom(server, at(handler, '#/assistants/cw1'), async (d) => {
    await open(d);
    assert.equal(said(d).length, 6);
    assert.deepEqual(said(d)[0], ['user', 'My cat is called Pim.']);
    assert.ok(conversation(d).querySelector('.markdown-preview strong'), 'replies are drawn as Markdown');
    assert.match(said(d)[3][1], /You stopped this reply\./);
    assert.match(said(d)[5][1], /The model could not be reached\./);
  });
});

test('a long conversation shows its newest messages, and earlier ones on request', async () => {
  const { handler } = talking(() => Array.from({ length: 50 }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: `line ${i}` })));
  await withDom(server, at(handler, '#/assistants/cw1'), async (d) => {
    await open(d);
    assert.equal(said(d).length, 40);
    assert.equal(said(d)[0][1], 'line 10');
    await d.click(d.byText('main button', 'Show earlier messages'));
    assert.equal(said(d).length, 50);
    assert.ok(!d.byText('main button', 'Show earlier messages'));
  });
});

test('a conversation that cannot be read says so and can be tried again', async () => {
  let fail = true;
  const { handler } = talking(() => (fail ? json({ error: 'boom' }, 500) : [{ role: 'user', content: 'Hello.' }]));
  await withDom(server, at(handler, '#/assistants/cw1'), async (d) => {
    await open(d);
    assert.match(d.q('main [role=alert]').textContent, /Could not load the conversation\./);
    assert.doesNotMatch(d.q('main').textContent, /No messages yet/);
    fail = false;
    await d.click(d.byText('main button', 'Try again'));
    await d.settle(200);
    assert.match(conversation(d).textContent, /Hello\./);
  });
});

test('the run on screen is not drawn twice from the saved copy', async () => {
  const m = await server.ssrLoadModule('/src/v2/surfaces/AssistantConversation.tsx');
  const saved = [{ role: 'user', content: 'a' }, { role: 'assistant', content: 'b' }, { role: 'user', content: 'c' }, { role: 'assistant', content: 'd' }];
  assert.deepEqual(m.beforeRun(saved, null), saved);
  assert.deepEqual(m.beforeRun(saved, ' c '), saved.slice(0, 2));
  assert.deepEqual(m.beforeRun(saved, 'not saved yet'), saved);
});

for (const [name, history] of [['an empty', () => []], ['a saved', () => [{ role: 'user', content: 'Hello.' }]]]) {
  test(`a direct link to ${name} assistant conversation opens the assistant, where messages reach it`, async () => {
    const { handler } = talking(history);
    await withDom(server, at(handler, '#/chat/specialist-chat-cw1'), async (d) => {
      await open(d);
      assert.equal(d.w.location.hash, '#/assistants/cw1');
      assert.doesNotMatch(d.q('main').textContent, /may have been deleted/);
    });
  });
}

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
