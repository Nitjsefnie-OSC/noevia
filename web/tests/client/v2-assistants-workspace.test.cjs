'use strict';
// noevia-rs#896: an assistant's backing project (`specialist-<id>`) is hidden and server-owned (sbstndalton/noevia#2446): GET /api/workspace leaves it
// out and every /api/projects/specialist-* route answers 404 {"error":"no such project"}. Its one conversation is `specialist-chat-<id>`. The Assistant
// page must not ask that project for its chats (that 404 showed "Could not load chats" on every Assistant page) and must not start a new chat in it
// (its save would 404 too): a message goes to the assistant's runs, which continue the ongoing conversation.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { makeWorld, mountShell } = require('./v2-spaces-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const hiddenProjectRequests = (d) => d.requests.filter((r) => /^\/api\/projects\/specialist-/.test(r.url));

function hiddenWorld(flags = {}) {
  // Match noevia-rs: /api/workspace has no `specialist-*` project; the world answers 404 for every /api/projects/specialist-* route.
  const world = makeWorld({ workspace: { projects: [], freeChats: [] } });
  Object.assign(world.specialists[0], { projectId: 'specialist-cw1', chatId: 'specialist-chat-cw1' });
  const base = world.handler;
  const enc = new TextEncoder();
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags };
    if (rel === '/api/chats/specialist-chat-cw1/history' && method === 'GET') return { history: [{ role: 'user', content: 'Earlier note.' }], revision: 'r1' };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-896' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-896/events' && method === 'GET') {
      const frames = [
        { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-896' },
        { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'Synthetic reply from Writer.' },
        { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-896' },
      ].map((ev, i) => `id: run-896:${i}\ndata: ${JSON.stringify(ev)}\n\n`).join('');
      return new Response(new ReadableStream({ start(c) { c.enqueue(enc.encode(frames)); c.close(); } }), { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    return base(rel, method, body);
  };
  return { world, handler };
}

for (const flag of ['absent', 'off', 'on']) {
  test(`specialistRuns ${flag}: the Assistant page asks no hidden project route, shows no chats error and opens the ongoing conversation`, async () => {
    const { handler } = hiddenWorld(flag === 'absent' ? {} : { specialistRuns: flag === 'on' });
    await withDom(server, { role: 'admin', hash: '#/assistants/cw1', handler }, async (d) => {
      await mountShell(d);
      await d.settle(200);
      assert.match(d.text(), /Writer/);
      assert.deepEqual(hiddenProjectRequests(d).map((r) => `${r.method} ${r.url}`), [], 'no request names the hidden project');
      assert.doesNotMatch(d.text(), /Could not load chats/);
      const open = d.byText('main button', 'Open the ongoing conversation');
      assert.ok(open, 'the ongoing conversation is offered');
      await d.click(open);
      assert.equal(d.w.location.hash, '#/chat/specialist-chat-cw1');
    });
  });
}

test('specialistRuns off: a message to an assistant with a hidden project continues its conversation through its runs, not a new chat in the project', async () => {
  const { handler } = hiddenWorld({ specialistRuns: false });
  await withDom(server, { role: 'admin', hash: '#/assistants/cw1', handler }, async (d) => {
    await mountShell(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Please tidy my notes.');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(300);
    const runs = d.requests.filter((r) => r.url === '/api/specialists/cw1/runs' && r.method === 'POST');
    assert.equal(runs.length, 1, 'the message went to the assistant\'s runs');
    assert.deepEqual([runs[0].body.message, runs[0].body.chatId], ['Please tidy my notes.', 'specialist-chat-cw1'], 'in its ongoing conversation');
    assert.equal(d.w.location.hash, '#/assistants/cw1', 'no new chat opened');
    assert.equal(d.requests.filter((r) => r.url === '/api/chat' && r.method === 'POST').length, 0, 'no new chat was started');
    assert.deepEqual(hiddenProjectRequests(d).map((r) => `${r.method} ${r.url}`), [], 'nothing was saved under the hidden project');
    await d.waitFor(() => d.text().includes('Synthetic reply from Writer.'), { what: 'the run\'s reply on the page' });
  });
});
