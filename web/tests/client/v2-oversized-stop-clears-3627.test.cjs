'use strict';
// #3627: when an oversized message receives a terminal `message_too_long` error event on a kept
// (x-noevia-detach) or non-kept web chat turn, the client cancels its stream reader immediately
// and clears Stop (`chat.streaming === false`) on that terminal event instead of staying busy
// waiting for history polling.

const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const CHAT = 'c-oversize-3627';
const REFUSAL = 'This message is too long for the loaded model: it is about 200,021 tokens, and qa-model has a 32,768-token context. Shorten the message or choose a model with more context. No inference call was made.';

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function createWorld() {
  const store = { history: [], revision: 'rev-0' };
  let seq = 0;
  const posts = [];
  const conflicts = [];
  const streams = [];

  function serverAppend(entry) {
    store.history = [...store.history, entry];
    store.revision = `rev-${++seq}`;
  }

  const handler = async (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: CHAT, title: 'QA chat', updatedAt: 100, createdAt: 100 }] };
    if (rel === `/api/chats/${CHAT}/history`) {
      if (method === 'GET') return { history: store.history, revision: store.revision };
      if (method === 'POST') {
        if (body.baseRevision && body.baseRevision !== store.revision) {
          conflicts.push({ base: body.baseRevision, current: store.revision });
          return json({ history: store.history, revision: store.revision }, 409);
        }
        store.history = body.history;
        store.revision = `rev-${++seq}`;
        posts.push(body.history);
        return { ok: true, revision: store.revision };
      }
    }
    if (rel === '/api/freechats' && method === 'POST') return { ok: true, skipped: [] };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel === '/api/chat/stop') return { stopped: false };
    if (rel === '/api/chat/running') return { running: false };
    if (rel === '/api/auth/session') return { user: { id: 'u1', username: 'qa', displayName: 'QA', role: 'user', disabled: false, diaryEnabled: false } };
    return undefined;
  };

  function install(d) {
    const inner = global.fetch;
    global.fetch = (input, init = {}) => {
      const rel = String(input).replace(/^https?:\/\/[^/]+/, '');
      if (rel !== '/api/chat') return inner(input, init);
      const body = typeof init.body === 'string' ? JSON.parse(init.body) : {};
      let ctrl;
      let cancelled = false;
      const enc = new TextEncoder();
      const s = {
        body,
        get cancelled() { return cancelled; },
        push(ev) { ctrl.enqueue(enc.encode(`data: ${JSON.stringify(ev)}\n\n`)); },
        close() { try { ctrl.close(); } catch { /* already closed */ } },
      };
      streams.push(s);
      const stream = new ReadableStream({
        start(controller) { ctrl = controller; },
        cancel() { cancelled = true; },
      });
      return Promise.resolve(new Response(stream, {
        status: 200,
        headers: { 'content-type': 'text/event-stream' },
      }));
    };
  }

  return { store, posts, conflicts, streams, handler, serverAppend, install };
}

async function setup(d, world) {
  try { (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams(); } catch { /* fresh */ }
  (await d.ssr('/src/v2/data/streaming-state.ts')).resetStreamingState();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  try { d.w.sessionStorage.clear(); } catch { /* none */ }
  world.install(d);
  const { useChat } = await d.ssr('/src/v2/data/use-chat.ts');
  const { WorkspaceProvider, useWorkspace } = await d.ssr('/src/v2/data/workspace.tsx');
  const { React } = d;
  let latest = null;
  function Probe() {
    const ws = useWorkspace();
    const row = ws.chats.find((c) => c.id === CHAT) ?? null;
    latest = useChat(CHAT, row, true, null);
    return React.createElement('div', { 'data-testid': 'probe', 'data-streaming': String(latest.streaming) },
      latest.streaming
        ? React.createElement('button', { 'aria-label': 'Stop' }, 'Stop')
        : React.createElement('button', { 'aria-label': 'Send' }, 'Send'));
  }
  await d.mount(React.createElement(WorkspaceProvider, null, React.createElement(Probe)));
  await d.waitFor(() => latest && !latest.loading, { what: 'chat loaded' });
  return { get chat() { return latest; } };
}

test('#3627: kept web chat clears Stop and cancels stream immediately on message_too_long refusal', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const big = 'lorem ipsum '.repeat(5000);
    await d.act(async () => { void h.chat.send(big); });
    await d.waitFor(() => world.streams.length === 1, { what: 'chat request opened' });
    const s = world.streams[0];

    await d.act(async () => { s.push({ type: 'detach', kept: true }); });
    await d.waitFor(() => h.chat.streaming === true, { what: 'streaming active with Stop visible' });
    assert.ok(d.q('button[aria-label="Stop"]'), 'Stop button is visible while streaming');

    // Emit the terminal refusal WITHOUT closing the server stream AND without the server appending to history yet.
    await d.act(async () => { s.push({ type: 'error', code: 'message_too_long', text: REFUSAL }); });

    // Stop MUST clear right away — NOT wait 30 s for KEPT_ENDED_WAIT_MS.
    await d.waitFor(() => h.chat.streaming === false, { what: 'Stop cleared immediately on message_too_long', timeout: 1000 });
    assert.equal(d.q('button[aria-label="Stop"]'), null, 'Stop button must disappear immediately');
    assert.ok(d.q('button[aria-label="Send"]'), 'Send button must be restored');
    assert.equal(s.cancelled, true, 'stream reader must cancel immediately on terminal error');

    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');
    assert.equal(streamsMod.keptTurnOf(CHAT), null, 'kept turn wait must be cleared on message_too_long');

    const reply = h.chat.messages.find((m) => m.role === 'assistant');
    assert.ok(reply, 'refusal reply is shown');
    assert.equal(reply.error, true);
    assert.equal(reply.failure, REFUSAL);

    // Wait for the client's turn-1 user-message save (rev-1), then simulate the server persisting
    // the kept refusal (rev-2) so the follow-up turn exercises the 409 revision-conflict merge path.
    await d.waitFor(() => world.posts.length >= 1, { what: 'turn 1 user message saved (rev-1)' });
    world.serverAppend({ role: 'assistant', content: '', error: true, failure: REFUSAL });
    assert.equal(world.store.revision, 'rev-2');

    // Follow-up short message can be sent right away and reconciles cleanly across 409 conflict.
    await d.act(async () => { void h.chat.send('QA short follow-up'); });
    await d.waitFor(() => world.streams.length === 2, { what: 'follow-up turn starts immediately' });
    const s2 = world.streams[1];
    await d.act(async () => {
      s2.push({ type: 'detach', kept: false });
      s2.push({ type: 'delta', text: 'HARBOR FOG' });
      s2.push({ type: 'done', model: 'qa-model' });
      s2.close();
    });
    await d.waitFor(() => h.chat.streaming === false && world.store.history.at(-1)?.content === 'HARBOR FOG', { what: 'follow-up done and merged after 409' });
    assert.ok(world.conflicts.length >= 1, 'follow-up save must exercise 409 merge against server-saved refusal (rev-2)');
    assert.ok(world.store.history.some((m) => m.role === 'assistant' && m.failure === REFUSAL), 'merged transcript keeps the server-saved refusal');
    assert.equal(h.chat.messages.at(-1)?.content, 'HARBOR FOG');
  });
});

test('#3627: non-kept web chat also clears Stop immediately on message_too_long even before EOF', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await d.act(async () => { void h.chat.send('lorem ipsum '.repeat(5000)); });
    await d.waitFor(() => world.streams.length === 1, { what: 'chat request opened' });
    const s = world.streams[0];
    await d.act(async () => { s.push({ type: 'detach', kept: false }); });
    await d.waitFor(() => h.chat.streaming === true, { what: 'streaming active' });
    await d.act(async () => { s.push({ type: 'error', code: 'message_too_long', text: REFUSAL }); });
    await d.waitFor(() => h.chat.streaming === false, { what: 'Stop cleared immediately', timeout: 1000 });
    assert.equal(d.q('button[aria-label="Stop"]'), null);
    assert.equal(s.cancelled, true);
  });
});
