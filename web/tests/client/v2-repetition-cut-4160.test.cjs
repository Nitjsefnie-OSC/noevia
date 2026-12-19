'use strict';
// #4160: when a turn ends with `repetition_loop`, the live view switches to the trimmed text +
// "stopped repeating" note, and every save path (kept server-recorded + non-kept client-saved)
// stores <= 2 copies of the repeated unit so reload === live. A 300-row CSV still saves in full.

const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const CHAT = 'c-rep-4160';
const UNIT = 'The quick brown fox jumps over the lazy dog. ';
const TRIMMED = `Summary:\n${UNIT.trimEnd()}`;
const NOTE = 'Stopped early because the model started repeating itself. Try again or choose another model.';

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function createWorld() {
  const store = { history: [], revision: 'rev-0' };
  let seq = 0;
  const posts = [];
  const streams = [];

  const handler = async (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: CHAT, title: 'QA chat', updatedAt: 100, createdAt: 100 }] };
    if (rel === `/api/chats/${CHAT}/history`) {
      if (method === 'GET') return { history: store.history, revision: store.revision };
      if (method === 'POST') {
        if (body.baseRevision && body.baseRevision !== store.revision) return json({ history: store.history, revision: store.revision }, 409);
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

  function serverAppend(entry) {
    store.history = [...store.history, entry];
    store.revision = `rev-${++seq}`;
  }

  function install(d) {
    const inner = global.fetch;
    global.fetch = (input, init = {}) => {
      const rel = String(input).replace(/^https?:\/\/[^/]+/, '');
      if (rel !== '/api/chat') return inner(input, init);
      const body = typeof init.body === 'string' ? JSON.parse(init.body) : {};
      let ctrl;
      const enc = new TextEncoder();
      const s = {
        message: body.message,
        push(ev) { ctrl.enqueue(enc.encode(`data: ${JSON.stringify(ev)}\n\n`)); },
        close() { try { ctrl.close(); } catch { /* already closed */ } },
      };
      streams.push(s);
      return Promise.resolve(new Response(new ReadableStream({
        start(controller) { ctrl = controller; },
      }), { status: 200, headers: { 'content-type': 'text/event-stream' } }));
    };
  }

  return { store, posts, streams, handler, serverAppend, install };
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
    const last = latest.messages[latest.messages.length - 1];
    return React.createElement('div', { 'data-testid': 'probe', 'data-streaming': String(latest.streaming) },
      React.createElement('span', { 'data-testid': 'reply' }, last?.role === 'assistant' ? last.content : ''),
      React.createElement('span', { 'data-testid': 'failure' }, last?.role === 'assistant' ? (last.failure ?? '') : ''));
  }
  await d.mount(React.createElement(WorkspaceProvider, null, React.createElement(Probe)));
  await d.waitFor(() => latest && !latest.loading, { what: 'chat loaded' });
  return {
    get chat() { return latest; },
    reply: () => d.q('[data-testid="reply"]')?.textContent ?? '',
    failure: () => d.q('[data-testid="failure"]')?.textContent ?? '',
  };
}

function countOccurrences(haystack, needle) {
  return needle ? haystack.split(needle).length - 1 : 0;
}

test('#4160 kept web chat: live view switches to trimmed text + note and matches reload', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await d.act(async () => { void h.chat.send('QA synthetic: summarize the harbour status.'); });
    await d.waitFor(() => world.streams.length === 1, { what: 'stream started' });
    const s = world.streams[0];
    await d.act(async () => {
      s.push({ type: 'detach', kept: true });
      s.push({ type: 'delta', text: 'Summary:\n' });
      for (let i = 0; i < 40; i++) s.push({ type: 'delta', text: UNIT });
    });
    await d.waitFor(() => countOccurrences(h.reply(), UNIT.trim()) >= 35, { what: 'looped deltas streamed live' });

    // Server cuts the loop and emits repetition_loop BEFORE the server-side save lands.
    // Assert the live trimmed view BEFORE serverAppend so reload cannot mask a missing live switch.
    await d.act(async () => {
      s.push({ type: 'error', code: 'repetition_loop', repetitionSource: 'content', text: NOTE, trimmedContent: TRIMMED });
      s.close();
    });
    await d.waitFor(() => h.reply() === TRIMMED && h.failure() === NOTE, { what: 'live view switched to trimmed text' });
    assert.equal(world.store.history.length, 1, 'server has not appended the assistant reply yet');
    assert.equal(h.reply(), TRIMMED, 'live view must switch to trimmed text BEFORE serverAppend');
    assert.equal(h.failure(), NOTE, 'live view must show the stopped-repeating note BEFORE serverAppend');
    assert.ok(countOccurrences(h.reply(), UNIT.trim()) <= 2, 'live view has <= 2 copies');

    // Now the server finishes persisting the trimmed entry and the kept turn settles.
    await d.act(async () => {
      world.serverAppend({ role: 'assistant', content: TRIMMED, error: true, failure: NOTE });
    });
    await d.waitFor(() => !h.chat.streaming, { what: 'turn settled' });
    assert.equal(h.reply(), TRIMMED, 'live view stays trimmed after kept turn settles');
    assert.equal(h.failure(), NOTE, 'live view keeps stopped-repeating note after settling');
  });

  // Simulated reload in a fresh DOM reading from the same store: reload === live.
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    assert.equal(h.reply(), TRIMMED, 'reloaded message matches trimmed live content');
    assert.equal(h.failure(), NOTE, 'reloaded message keeps stopped-repeating note');
    assert.ok(countOccurrences(h.reply(), UNIT.trim()) <= 2);
  });
});

test('#4160 non-kept web chat: client trims live view, saves trimmed text + note, and reload matches', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await d.act(async () => { void h.chat.send('QA synthetic: summarize the harbour status.'); });
    await d.waitFor(() => world.streams.length === 1, { what: 'stream started' });
    const s = world.streams[0];
    await d.act(async () => {
      s.push({ type: 'detach', kept: false });
      s.push({ type: 'delta', text: 'Summary:\n' });
      for (let i = 0; i < 40; i++) s.push({ type: 'delta', text: UNIT });
      s.push({ type: 'error', code: 'repetition_loop', text: NOTE, trimmedContent: TRIMMED });
      s.close();
    });
    await d.waitFor(() => !h.chat.streaming && world.store.history.length >= 2, { what: 'non-kept turn saved' });

    assert.equal(h.reply(), TRIMMED);
    assert.equal(h.failure(), NOTE);
    const saved = world.store.history[1];
    assert.equal(saved.content, TRIMMED, 'client-saved message must be trimmed');
    assert.equal(saved.failure, NOTE);
    assert.ok(countOccurrences(saved.content, UNIT.trim()) <= 2);
  });

  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    assert.equal(h.reply(), TRIMMED);
    assert.equal(h.failure(), NOTE);
    assert.equal(h.chat.messages[1].error, true, 'reloaded reply preserves error state');
  });
});

test('#4160: 300-row CSV saves and reloads in full', async () => {
  const world = createWorld();
  const header = 'date,item,qty,price,status,warehouse\n';
  const row = '2026-01-01,widget,0,0.00,pending,warehouse-a\n';
  const fullCsv = header + row.repeat(300);

  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await d.act(async () => { void h.chat.send('QA synthetic: output a 300-row CSV fixture.'); });
    await d.waitFor(() => world.streams.length === 1, { what: 'stream started' });
    const s = world.streams[0];
    await d.act(async () => {
      s.push({ type: 'detach', kept: false });
      s.push({ type: 'delta', text: fullCsv });
      s.push({ type: 'done', model: 'qa-model' });
      s.close();
    });
    await d.waitFor(() => !h.chat.streaming && world.store.history.length >= 2, { what: 'csv saved' });
    assert.equal(countOccurrences(world.store.history[1].content, row), 300);
    assert.equal(h.reply(), fullCsv);
  });

  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    assert.equal(h.reply(), fullCsv);
  });
});

test('#4160 (HIGH #1a): 300-row CSV followed by a reasoning-loop cut keeps all 300 rows live and on reload', async () => {
  const world = createWorld();
  const header = 'date,item,qty,price,status,warehouse\n';
  const row = '2026-01-01,widget,0,0.00,pending,warehouse-a\n';
  const fullCsv = header + row.repeat(300);

  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await d.act(async () => { void h.chat.send('QA synthetic: output a 300-row CSV fixture.'); });
    await d.waitFor(() => world.streams.length === 1, { what: 'stream started' });
    const s = world.streams[0];
    await d.act(async () => {
      s.push({ type: 'detach', kept: true });
      s.push({ type: 'delta', text: fullCsv });
      s.push({ type: 'reasoning', text: 'Wait, let me double check. '.repeat(40) });
      // Reasoning-guard cut omits trimmedContent and sets repetitionSource: 'reasoning'.
      s.push({ type: 'error', code: 'repetition_loop', repetitionSource: 'reasoning', text: NOTE });
      s.close();
    });
    await d.waitFor(() => h.failure() === NOTE, { what: 'live view shows reasoning-loop stop note' });
    assert.equal(countOccurrences(h.reply(), row), 300, 'live view keeps all 300 CSV rows BEFORE serverAppend');
    assert.equal(h.reply(), fullCsv);

    await d.act(async () => {
      world.serverAppend({ role: 'assistant', content: fullCsv, error: true, failure: NOTE });
    });
    await d.waitFor(() => !h.chat.streaming, { what: 'turn settled' });
    assert.equal(countOccurrences(h.reply(), row), 300, 'live view keeps all 300 CSV rows after settling');
  });

  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    assert.equal(countOccurrences(h.reply(), row), 300, 'reloaded message keeps all 300 CSV rows');
    assert.equal(h.reply(), fullCsv);
    assert.equal(h.failure(), NOTE);
  });
});
