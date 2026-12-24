'use strict';
// web#301 (client half of noevia-rs#918; server contract noevia-rs PR #931): a chat turn asks the server to keep running with
// `x-noevia-detach: 1`; the stream's `{"type":"detach","kept"}` event is the authority. A kept turn's reply is the server's to
// save (appended after the turn's user message), so the client never saves it: not after `done`, not on leaving, not on
// pagehide, not on Stop. Stop on a kept turn is POST /api/chat/stop {chatId} first, then the abort. A chat whose kept turn was
// left reads the server's saved copy back. kept:false, or no detach event, is today's turn: the client saves, leaving is Stop.
// rs#951: no client copy may ever replace the server's longer reply. jsdom through Vite SSR (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const CHAT = 'chat-d';
const EARLIER = [{ role: 'user', content: 'Earlier question' }, { role: 'assistant', content: 'Earlier answer' }];
const FULL = 'Part 1. Part 2. Part 3, the end of the reply.';

/** A fake front: the transcript store (revisions, 409 on a stale base), the chat stream, the kept turn's server-side save
 *  (appendIfLast, as noevia-rs does it) and the stop route. `posts` is every client history save, `appends` every server save. */
function createWorld() {
  const store = { history: [...EARLIER], revision: 'rev-1' };
  let seq = 1;
  const posts = [];
  const appends = [];
  const historyGets = [];
  const stopPosts = [];
  const order = [];
  const chatRequests = [];
  const streams = [];
  const conflicts = [];
  const opts = { stopStatus: 200, stopDelayMs: 0, stopSave: null, holdPost: null, holdAnswer: false, running: true, pending: [] };
  const runningPosts = [];
  const decisions = [];

  const handler = async (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: CHAT, title: 'Detach chat', updatedAt: 100, createdAt: 100 }] };
    const m = /^\/api\/chats\/([^/]+)\/history$/.exec(rel);
    if (m && decodeURIComponent(m[1]) === CHAT) {
      if (method === 'GET') { historyGets.push(Date.now()); return { history: store.history, revision: store.revision }; }
      if (method === 'POST') {
        if (opts.holdPost) await opts.holdPost;
        if (body.baseRevision && body.baseRevision !== store.revision) { conflicts.push(body.baseRevision); return json({ history: store.history, revision: store.revision }, 409); }
        store.history = body.history;
        store.revision = `rev-${++seq}`;
        posts.push({ history: body.history, last: body.history.at(-1) });
        return { ok: true, revision: store.revision };
      }
    }
    if (rel.startsWith('/api/tool-approvals?')) return { pending: opts.pending };
    if (rel.startsWith('/api/tool-approvals/')) { decisions.push([rel.split('/').pop(), body.decision]); opts.pending = []; return { ok: true }; }
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel === '/api/freechats' && method === 'POST') return { ok: true, skipped: [] };
    if (rel === '/api/auth/session') return { user: { id: 'u1', username: 'someone', displayName: 'Someone', role: 'admin', disabled: false, diaryEnabled: true } };
    return undefined;
  };

  /** noevia-rs appendIfLast: the reply is saved only while the turn's user message is still the transcript's last entry. */
  function serverAppend(message, entry) {
    const last = store.history.at(-1);
    const ok = !!last && last.role === 'user' && last.content === message;
    appends.push({ result: ok ? 'saved' : 'not-last', entry });
    if (ok) { store.history = [...store.history, entry]; store.revision = `rev-${++seq}`; }
    return ok;
  }

  function install(d) {
    const inner = global.fetch;
    global.fetch = (input, init = {}) => {
      const rel = String(input).replace(/^https?:\/\/[^/]+/, '');
      const headers = new d.w.Headers(init.headers);
      const body = typeof init.body === 'string' ? (() => { try { return JSON.parse(init.body); } catch { return init.body; } })() : undefined;
      if (rel === '/api/chat/stop') {
        order.push('stop');
        stopPosts.push({ body, csrfSent: headers.has('x-csrf-token') });
        if (opts.stopStatus !== 200) return new Promise((resolve) => setTimeout(() => resolve(json({ error: 'Stop failed' }, opts.stopStatus)), opts.stopDelayMs || 0));
        const running = streams.find((s) => s.chatId === body?.chatId && s.running);
        if (running) running.stopServerSide();
        return Promise.resolve(json({ stopped: !!running, ...(opts.stopSave ? { save: opts.stopSave } : {}) }));
      }
      if (rel === '/api/chat/running') {
        runningPosts.push(body);
        return Promise.resolve(json({ running: opts.running }));
      }
      if (rel === '/api/diary/local-exchange' || (rel === '/api/chat' && body?.mode !== 'chat')) {
        chatRequests.push({ url: rel, detach: headers.get('x-noevia-detach'), body });
        if (rel === '/api/chat') return Promise.resolve(json({ task: { taskId: 't1', branch: 'task/qa', repository: 'qa/repo' } }));
        const enc = new TextEncoder();
        return Promise.resolve(new Response(new ReadableStream({ start(c) { c.enqueue(enc.encode(`data: ${JSON.stringify({ type: 'done' })}\n\n`)); c.close(); } }), { status: 200, headers: { 'content-type': 'text/event-stream' } }));
      }
      if (rel !== '/api/chat') return inner(input, init);
      chatRequests.push({ url: rel, detach: headers.get('x-noevia-detach'), turn: headers.get('x-noevia-turn'), body });
      const enc = new TextEncoder();
      let ctrl;
      let text = '';
      const s = {
        chatId: body.chatId, message: body.message, signal: init.signal, running: true, clientGone: false,
        push(ev) { if (ev.type === 'delta') text += ev.text; if (!s.clientGone) { try { ctrl.enqueue(enc.encode(`data: ${JSON.stringify(ev)}\n\n`)); } catch { s.clientGone = true; } } },
        /** The turn's end. A kept turn's reply is saved by the server (before `done` goes out); otherwise only `done`. */
        finish({ keptSave } = {}) {
          s.running = false;
          if (keptSave) serverAppend(s.message, { role: 'assistant', content: text, model: 'm' });
          s.push({ type: 'done', model: 'm' });
          if (!s.clientGone) { try { ctrl.close(); } catch { /* gone */ } }
        },
        /** POST /api/chat/stop on a kept turn: the reply so far, marked interrupted. */
        stopServerSide() { s.running = false; serverAppend(s.message, { role: 'assistant', content: text, interrupted: true, model: 'm' }); },
        get text() { return text; },
      };
      streams.push(s);
      const response = new Response(new ReadableStream({
        start(controller) {
          ctrl = controller;
          init.signal?.addEventListener('abort', () => {
            order.push('abort');
            s.clientGone = true;
            try { controller.error(Object.assign(new Error('aborted'), { name: 'AbortError' })); } catch { /* closed */ }
          });
        },
      }), { status: 200, headers: { 'content-type': 'text/event-stream' } });
      if (!opts.holdAnswer) return Promise.resolve(response);
      // noevia-rs#1034: no response headers yet; the abort rejects the fetch.
      return new Promise((resolve, reject) => {
        init.signal?.addEventListener('abort', () => reject(Object.assign(new Error('aborted'), { name: 'AbortError' })));
      });
    };
  }

  const assistantPosts = () => posts.filter((p) => p.history.length > EARLIER.length + 1 && p.history.slice(EARLIER.length).some((e) => e.role === 'assistant'));
  return { store, posts, appends, historyGets, stopPosts, order, chatRequests, streams, handler, install, assistantPosts, conflicts, opts, serverAppend, runningPosts, decisions };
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
  let setView = null;
  function Probe() {
    const ws = useWorkspace();
    const row = ws.chats.find((c) => c.id === CHAT) ?? null;
    latest = useChat(CHAT, row, true, null);
    const last = latest.messages[latest.messages.length - 1];
    return React.createElement('div', { 'data-testid': 'probe', 'data-streaming': String(latest.streaming) },
      React.createElement('span', { 'data-testid': 'reply' }, last?.role === 'assistant' ? last.content : ''),
      React.createElement('span', { 'data-testid': 'flags' }, JSON.stringify({ interrupted: !!last?.interrupted, stopped: !!last?.stopped })));
  }
  function Host() {
    const [mounted, setM] = React.useState(true);
    setView = setM;
    return mounted ? React.createElement(Probe) : null;
  }
  await d.mount(React.createElement(WorkspaceProvider, null, React.createElement(Host)));
  await d.waitFor(() => latest && !latest.loading && latest.messages.length >= EARLIER.length, { what: 'the chat loaded' });
  return {
    get chat() { return latest; },
    async mounted(v) { await d.act(async () => { setView(v); }); await d.settle(40); },
    reply: () => d.q('[data-testid="reply"]')?.textContent ?? '',
    flags: () => JSON.parse(d.q('[data-testid="flags"]')?.textContent || '{}'),
  };
}

async function startTurn(d, h, world, text, detachEvent) {
  await d.act(async () => { void h.chat.send(text); });
  await d.waitFor(() => world.streams.length > 0 && world.streams.at(-1).message === text, { what: `the turn "${text}" started` });
  const s = world.streams.at(-1);
  // The user message is saved before the reply in every case.
  await d.waitFor(() => world.posts.some((p) => p.last?.role === 'user' && p.last.content === text), { what: 'the user message saved' });
  if (detachEvent) await d.act(async () => { s.push(detachEvent); });
  await d.act(async () => { s.push({ type: 'delta', text: 'Part 1.' }); });
  await d.waitFor(() => h.reply() === 'Part 1.', { what: 'the first part shown' });
  return s;
}

test('the detach header goes on chat turns only, not on the Diary exchange or a task start', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Header please', { type: 'detach', kept: false });
    await d.act(async () => { s.push({ type: 'delta', text: ' Part 2.' }); s.finish(); });
    const api = await d.ssr('/src/shared/api.ts');
    for await (const ev of api.streamChat({ spaceId: 'diary', files: { 'a.md': 'x' }, message: 'diary', history: [] })) void ev;
    await api.startCodeTask({ projectId: 'p1', chatId: CHAT, repository: 'qa/repo', message: 'task' });
    const chat = world.chatRequests.find((r) => r.url === '/api/chat' && r.body?.mode === 'chat');
    const diary = world.chatRequests.find((r) => r.url === '/api/diary/local-exchange');
    const task = world.chatRequests.find((r) => r.url === '/api/chat' && r.body?.mode !== 'chat');
    assert.equal(chat?.detach ?? null, '1', 'a chat turn sends x-noevia-detach: 1');
    assert.equal(diary?.detach ?? null, null, 'the Diary exchange does not');
    assert.equal(task?.detach ?? null, null, 'a task start does not');
  });
});

test('kept:true + done: the client does not save the reply (the server does), the user message is saved, the reply shows whole', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Kept and finished', { type: 'detach', kept: true });
    await d.act(async () => { s.push({ type: 'delta', text: ' Part 2. Part 3, the end of the reply.' }); s.finish({ keptSave: true }); });
    await d.waitFor(() => h.chat.streaming === false, { what: 'the turn settled' });
    await d.settle(300);
    assert.equal(h.reply(), FULL);
    assert.equal(world.assistantPosts().length, 0, 'no client save of the assistant reply');
    assert.equal(world.posts.filter((p) => p.last?.role === 'user' && p.last.content === 'Kept and finished').length, 1, 'the user message is saved once');
    assert.equal(world.appends.filter((a) => a.result === 'saved').length, 1, 'exactly one save of the reply: the server\'s');
    assert.equal(world.store.history.at(-1).content, FULL);
  });
});

test('kept:true + leaving in the app mid-stream: no client save; on return the server\'s full reply shows', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Leave in the app', { type: 'detach', kept: true });
    await h.mounted(false);
    await d.act(async () => { s.push({ type: 'delta', text: ' Part 2. Part 3, the end of the reply.' }); s.finish({ keptSave: true }); });
    await d.settle(200);
    const getsBefore = world.historyGets.length;
    await h.mounted(true);
    await d.waitFor(() => h.reply() === FULL && h.chat.streaming === false, { what: 'the full reply after return' });
    assert.ok(world.historyGets.length > getsBefore, 'the chat read the saved copy again on return');
    assert.deepEqual(h.flags(), { interrupted: false, stopped: false });
    assert.equal(world.assistantPosts().length, 0, 'no client save of the reply');
    assert.equal(world.appends.filter((a) => a.result === 'saved').length, 1);
  });
});

test('kept:true + pagehide mid-stream: no client partial save; the server\'s full reply is read back and shown', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Leave by pagehide', { type: 'detach', kept: true });
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
    await d.waitFor(() => s.signal.aborted, { what: 'pagehide aborted the fetch' });
    await d.settle(200);
    assert.equal(world.assistantPosts().length, 0, 'pagehide saved no partial for a kept turn');
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pageshow')); });
    // The server goes on and saves the whole reply.
    await d.act(async () => { s.push({ type: 'delta', text: ' Part 2. Part 3, the end of the reply.' }); s.finish({ keptSave: true }); });
    await h.mounted(false);
    await h.mounted(true);
    await d.waitFor(() => h.reply() === FULL && h.chat.streaming === false, { what: 'the server\'s full reply', timeout: 20000 });
    assert.deepEqual(h.flags(), { interrupted: false, stopped: false });
    assert.equal(world.assistantPosts().length, 0);
    assert.equal(world.appends.filter((a) => a.result === 'saved').length, 1, 'exactly one save of the reply');
  });
});

for (const [name, event] of [['kept:false', { type: 'detach', kept: false }], ['no detach event', null]]) {
  test(`${name} + pagehide mid-stream: the client saves the partial marked interrupted, as today; no stop route`, async () => {
    const world = createWorld();
    await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
      const h = await setup(d, world);
      const s = await startTurn(d, h, world, `Not kept ${name}`, event);
      await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
      await d.waitFor(() => world.assistantPosts().length > 0, { what: 'the client saved the partial' });
      await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pageshow')); });
      assert.ok(s.signal.aborted);
      const saved = world.assistantPosts();
      assert.equal(saved.length, 1, 'exactly one save of the reply');
      assert.equal(saved[0].last.content, 'Part 1.');
      assert.equal(saved[0].last.interrupted, true);
      assert.equal(world.stopPosts.length, 0);
    });
  });
}

test('Stop on a kept turn: POST /api/chat/stop {chatId} goes out before the abort; the server\'s interrupted copy is shown', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Stop the kept turn', { type: 'detach', kept: true });
    await d.act(async () => { h.chat.stop(); });
    await d.waitFor(() => world.order.includes('abort'), { what: 'the fetch aborted' });
    assert.equal(world.stopPosts.length, 1, 'one stop request');
    assert.deepEqual(world.stopPosts[0].body, { chatId: CHAT, turn: world.chatRequests[0].turn });
    assert.ok(world.order.indexOf('stop') >= 0 && world.order.indexOf('stop') < world.order.indexOf('abort'), `stop before abort (${world.order.join(', ')})`);
    assert.ok(s.signal.aborted);
    await d.waitFor(() => h.flags().interrupted === true && h.chat.streaming === false, { what: 'the server\'s interrupted copy shown', timeout: 20000 });
    assert.equal(h.reply(), 'Part 1.');
    assert.equal(world.assistantPosts().length, 0, 'the client saved no stopped copy');
    assert.equal(world.appends.filter((a) => a.result === 'saved').length, 1);
  });
});

test('Stop on a turn that is not kept: no stop request; the client saves the stopped reply, as today', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Stop a plain turn', { type: 'detach', kept: false });
    await d.act(async () => { h.chat.stop(); });
    await d.waitFor(() => world.assistantPosts().length > 0, { what: 'the stopped reply saved' });
    assert.ok(s.signal.aborted);
    assert.equal(world.stopPosts.length, 0);
    assert.equal(world.assistantPosts().length, 1);
    assert.equal(world.assistantPosts()[0].last.stopped, true);
  });
});

test('rs#951: after a kept turn is left, no client copy replaces the server\'s longer reply, even with a send right after', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Cut me short', { type: 'detach', kept: true });
    await h.mounted(false);
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
    await d.settle(100);
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pageshow')); });
    await h.mounted(true);
    await d.settle(300);
    // While the server still writes, the chat takes no new message (it would save over the transcript the server appends to).
    await d.act(async () => { void h.chat.send('Too early'); });
    await d.settle(100);
    assert.equal(world.streams.length, 1, 'no second turn while the kept one runs');
    await d.act(async () => { s.push({ type: 'delta', text: ' Part 2. Part 3, the end of the reply.' }); s.finish({ keptSave: true }); });
    await d.waitFor(() => h.reply() === FULL && h.chat.streaming === false, { what: 'the server\'s reply read back', timeout: 20000 });
    await d.act(async () => { void h.chat.send('Next question'); });
    await d.waitFor(() => world.posts.some((p) => p.last?.content === 'Next question'), { what: 'the next turn saved its message' });
    assert.equal(world.appends[0]?.result, 'saved', 'the server\'s append found its user message last');
    for (const p of world.posts) {
      const reply = p.history[EARLIER.length + 1];
      if (reply) assert.equal(reply.content, FULL, 'every client save carries the server\'s full reply, never a shorter one');
    }
    assert.equal(world.store.history[EARLIER.length + 1].content, FULL);
    assert.notEqual(world.store.history[EARLIER.length + 1].interrupted, true);
  });
});

test('#338 review: kept:true, then an error before any text: the server saves nothing, and the composer is free again after the short wait (not 15 minutes)', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await d.act(async () => { void h.chat.send('Kept then failed'); });
    await d.waitFor(() => world.streams.length > 0 && world.streams.at(-1).message === 'Kept then failed', { what: 'the turn started' });
    const s = world.streams.at(-1);
    await d.waitFor(() => world.posts.some((p) => p.last?.role === 'user' && p.last.content === 'Kept then failed'), { what: 'the user message saved' });
    await d.act(async () => { s.push({ type: 'detach', kept: true }); });
    await d.settle(50);
    // rs after.rs: a kept turn that fails before any text keeps nothing; the stream says so and closes.
    await d.act(async () => { s.running = false; s.push({ type: 'error', text: 'The model stopped.' }); });
    await d.settle(200);
    const streams = await d.ssr('/src/v2/data/chat-streams.ts');
    const kept = streams.keptTurnOf(CHAT);
    assert.equal(kept?.ended ?? null, true, `the kept turn counts as ended once its stream ended while connected (${JSON.stringify(kept)})`);
    assert.equal(kept?.finished, false, 'not finished: no `done` arrived, so the saved copy (if any) replaces what is shown');
    const realNow = Date.now;
    Date.now = () => realNow() + 31_000;
    try {
      await d.waitFor(() => h.chat.streaming === false, { what: 'the composer is free again', timeout: 8000 }).catch(() => {});
      assert.equal(h.chat.streaming, false, 'Send and Retry are usable again after the short wait');
    } finally {
      Date.now = realNow;
    }
    assert.equal(world.assistantPosts().length, 0, 'still no client save of the assistant reply');
  });
});

test('#338 review: Stop on a kept turn that had no text yet: once the server answers the Stop, the short wait applies', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await d.act(async () => { void h.chat.send('Kept then stopped early'); });
    await d.waitFor(() => world.streams.length > 0 && world.streams.at(-1).message === 'Kept then stopped early', { what: 'the turn started' });
    const s = world.streams.at(-1);
    await d.waitFor(() => world.posts.some((p) => p.last?.role === 'user' && p.last.content === 'Kept then stopped early'), { what: 'the user message saved' });
    await d.act(async () => { s.push({ type: 'detach', kept: true }); });
    await d.settle(50);
    s.stopServerSide = () => { s.running = false; }; // nothing to keep: no text yet
    await d.act(async () => { h.chat.stop(); });
    await d.waitFor(() => world.order.includes('abort'), { what: 'the fetch aborted' });
    await d.settle(100);
    const streams = await d.ssr('/src/v2/data/chat-streams.ts');
    assert.equal(streams.keptTurnOf(CHAT)?.ended ?? null, true, 'the kept turn counts as ended once the Stop is answered');
    assert.equal(streams.keptTurnOf(CHAT)?.finished, false, 'not finished: the server\'s saved copy is what the chat shows');
  });
});


/** Moves this process's clock forward (Date.now only; timers run in real time), so a turn can look minutes long. */
function clockAhead(ms) {
  const real = Date.now;
  Date.now = () => real() + ms;
  return () => { Date.now = real; };
}

test('#338 r2: a kept turn longer than 30 s that is stopped: the history is still read, the server copy is shown, and Send stays blocked until it lands', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Long kept turn stopped', { type: 'detach', kept: true });
    let saveLater = null;
    s.stopServerSide = () => { s.running = false; saveLater = () => world.serverAppend(s.message, { role: 'assistant', content: s.text, interrupted: true, model: 'm' }); };
    const restore = clockAhead(60_000); // the turn has been running for a minute
    try {
      await d.act(async () => { h.chat.stop(); });
      await d.waitFor(() => world.order.includes('abort'), { what: 'the fetch aborted' });
      await d.settle(2500); // more than one poll: the server has not saved yet
      assert.equal(h.chat.streaming, true, 'Send and Retry stay blocked while the server has not saved the stopped turn');
      const gets = world.historyGets.length;
      assert.ok(gets >= 1, 'the history is read after the Stop is answered');
      await d.act(async () => { saveLater(); });
      await d.waitFor(() => h.flags().interrupted === true && h.chat.streaming === false, { what: 'the server copy is adopted', timeout: 8000 }).catch(() => {});
      assert.equal(h.flags().interrupted, true, "the server's saved copy is what the chat shows");
      assert.equal(h.chat.streaming, false, 'the composer is free once the server copy is in');
    } finally { restore(); }
    assert.equal(world.assistantPosts().length, 0, 'no client save of the stopped reply');
  });
});

test('#338 r2: a kept turn longer than 30 s that finishes: the saved revision is taken, so the next send does not conflict', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Long kept turn finished', { type: 'detach', kept: true });
    const restore = clockAhead(60_000);
    try {
      await d.act(async () => { s.push({ type: 'delta', text: ' Part 2. Part 3, the end of the reply.' }); s.finish({ keptSave: true }); });
      await d.waitFor(() => h.chat.streaming === false, { what: 'the turn settled and the server copy was read', timeout: 8000 }).catch(() => {});
      assert.equal(h.chat.streaming, false);
      await d.act(async () => { void h.chat.send('Next after a long turn'); });
      await d.waitFor(() => world.streams.at(-1)?.message === 'Next after a long turn', { what: 'the next turn started' });
      await d.settle(300);
      assert.deepEqual(world.conflicts, [], 'the next save used the revision the server saved (no 409)');
    } finally { restore(); }
  });
});

test('#338 r2: a Stop that fails (5xx) does not count as answered: the long wait stays, so nothing is sent over a turn still running', async () => {
  const world = createWorld();
  world.opts.stopStatus = 503;
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await startTurn(d, h, world, 'Kept turn, Stop fails', { type: 'detach', kept: true });
    await d.act(async () => { h.chat.stop(); });
    await d.waitFor(() => world.order.includes('abort'), { what: 'the fetch aborted' });
    await d.settle(100);
    const streams = await d.ssr('/src/v2/data/chat-streams.ts');
    const kept = streams.keptTurnOf(CHAT);
    assert.ok(kept, 'the kept turn is still waited for');
    assert.equal(kept.ended, false, 'a failed Stop leaves the turn not ended (the long wait applies)');
    assert.equal(h.chat.streaming, true, 'Send stays blocked');
  });
});


test('#338 r3: a Stop that fails slowly while text is still arriving does not end the turn (the long wait stays)', async () => {
  const world = createWorld();
  world.opts.stopStatus = 503;
  world.opts.stopDelayMs = 150;
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await startTurn(d, h, world, 'Kept turn, slow failing Stop', { type: 'detach', kept: true });
    await d.act(async () => { h.chat.stop(); s.push({ type: 'delta', text: ' Part 2.' }); });
    await d.settle(30);
    await d.act(async () => { s.push({ type: 'delta', text: ' Part 3.' }); });
    await d.waitFor(() => world.order.includes('abort'), { what: 'the fetch aborted after the failed Stop' });
    await d.settle(100);
    const streams = await d.ssr('/src/v2/data/chat-streams.ts');
    const kept = streams.keptTurnOf(CHAT);
    assert.ok(kept, 'the kept turn is still waited for');
    assert.equal(kept.ended, false, `text during a failing Stop does not end the turn (${JSON.stringify(kept)})`);
    assert.equal(h.chat.streaming, true, 'Send stays blocked');
  });
});

test('#338 r3: after a reload, an answered Stop ends the kept turn (the short wait applies); a failed one does not', async () => {
  for (const status of [200, 503]) {
    const world = createWorld();
    world.opts.stopStatus = status;
    await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
      const h = await setup(d, world);
      const s = await startTurn(d, h, world, `Reloaded kept turn ${status}`, { type: 'detach', kept: true });
      s.stopServerSide = () => { s.running = false; }; // stopped before any text was kept: nothing saved
      await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
      await d.waitFor(() => s.signal.aborted, { what: 'pagehide aborted the fetch' });
      await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pageshow')); });
      await h.mounted(false);
      await h.mounted(true);
      await d.settle(100);
      await d.act(async () => { h.chat.stop(); });
      await d.waitFor(() => world.stopPosts.length === 1, { what: 'the Stop went out with no stream here' });
      await d.settle(100);
      const kept = (await d.ssr('/src/v2/data/chat-streams.ts')).keptTurnOf(CHAT);
      assert.ok(kept, 'still waiting for the saved copy');
      assert.equal(kept.ended, status === 200, `Stop answered ${status}: ended is ${status === 200}`);
    });
  }
});

for (const stopSave of ['pending', 'failed']) {
  for (const reloaded of [false, true]) {
    test(`noevia#4497: Stop answered "${stopSave}"${reloaded ? ' after a reload' : ''} and the reply never saved: the copy shown here is saved instead`, async () => {
      const world = createWorld();
      world.opts.stopSave = stopSave;
      await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
        const h = await setup(d, world);
        const s = await startTurn(d, h, world, 'Never saved', { type: 'detach', kept: true });
        s.stopServerSide = () => { s.running = false; };
        if (reloaded) {
          await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
          await h.mounted(false);
          const marker = d.w.sessionStorage.getItem(`noevia:kept-turn:${CHAT}`);
          s.clientGone = true;
          (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
          (await d.ssr('/src/v2/data/streaming-state.ts')).resetStreamingState();
          (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
          d.w.sessionStorage.setItem(`noevia:kept-turn:${CHAT}`, marker);
          await h.mounted(true);
          await d.waitFor(() => h.reply() === 'Part 1.', { what: 'the reply so far after the reload' });
        }
        await d.act(async () => { h.chat.stop(); });
        await d.waitFor(() => world.stopPosts.length === 1, { what: 'the Stop went out' });
        await d.settle(100);
        assert.equal(world.assistantPosts().length, 0, 'the server gets its time first');
        const restore = clockAhead(31_000);
        try {
          await d.waitFor(() => world.assistantPosts().length === 1, { what: 'the copy here is saved', timeout: 8000 });
        } finally { restore(); }
        assert.deepEqual(world.store.history.slice(-2).map((m) => [m.role, m.content]), [['user', 'Never saved'], ['assistant', 'Part 1.']]);
        assert.equal(world.store.history.at(-1).stopped, true);
        assert.equal(h.reply(), 'Part 1.');
        assert.equal(h.chat.streaming, false, 'the composer is free');
      });
    });
  }
}

/** #340: Send, the server keeps the turn, and the page reloads while the user message's save is still in flight: the saved
 *  history still ends at the previous reply. A reload is a fresh stream store with the session's kept marker left as it was. */
async function sendThenReloadBeforeSave(d, h, world, text) {
  let release;
  world.opts.holdPost = new Promise((r) => { release = r; });
  await d.act(async () => { void h.chat.send(text); });
  await d.waitFor(() => world.streams.at(-1)?.message === text, { what: `the turn "${text}" started` });
  const s = world.streams.at(-1);
  await d.act(async () => { s.push({ type: 'detach', kept: true }); s.push({ type: 'delta', text: 'Part 1.' }); });
  await d.waitFor(() => h.reply() === 'Part 1.', { what: 'the first part shown' });
  assert.equal(world.posts.length, 0, 'the user message is not saved yet');
  await h.mounted(false);
  const marker = Object.keys(d.w.sessionStorage).filter((k) => k.startsWith('noevia:kept-turn:')).map((k) => [k, d.w.sessionStorage.getItem(k)]);
  assert.equal(marker.length, 1, 'the kept marker is in the session');
  s.clientGone = true;
  (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
  (await d.ssr('/src/v2/data/streaming-state.ts')).resetStreamingState();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  for (const [k, v] of marker) d.w.sessionStorage.setItem(k, v);
  await h.mounted(true);
  await d.waitFor(() => !h.chat.loading && world.historyGets.length > 0, { what: 'the reloaded chat read its history' });
  await d.settle(100);
  return { s, release: () => { world.opts.holdPost = null; release(); } };
}

test('#340: a reload while the kept turn\'s user message is still saving: the turn stays pending and the server\'s reply shows once saved', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const { s, release } = await sendThenReloadBeforeSave(d, h, world, 'Reload before the save');
    assert.equal(h.chat.streaming, true, 'the kept turn is still pending after the reload, not cleared');
    assert.equal(h.chat.messages.some((m) => m.role === 'user' && m.content === 'Reload before the save'), true, 'the turn\'s message is shown');
    release();
    await d.waitFor(() => world.store.history.at(-1)?.content === 'Reload before the save', { what: 'the user message saved' });
    await d.act(async () => { s.push({ type: 'delta', text: ' Part 2. Part 3, the end of the reply.' }); s.finish({ keptSave: true }); });
    await d.waitFor(() => h.reply() === FULL && h.chat.streaming === false, { what: 'the server\'s reply', timeout: 8000 }).catch(() => {});
    assert.equal(h.reply(), FULL, 'the server\'s saved reply shows');
    assert.equal(h.chat.streaming, false);
    assert.equal(world.assistantPosts().length, 0, 'no client save of the reply (rs#951)');
  });
});

test('#340: a reload while the kept turn\'s user message is saving, and nothing is ever saved: after the wait the chat says it did not save', async () => {
  const world = createWorld();
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const { release } = await sendThenReloadBeforeSave(d, h, world, 'Never saved');
    assert.equal(h.chat.streaming, true, 'the kept turn is still pending after the reload');
    const realNow = Date.now;
    Date.now = () => realNow() + 16 * 60_000;
    try {
      await d.waitFor(() => h.chat.streaming === false, { what: 'the wait ran out', timeout: 8000 }).catch(() => {});
    } finally {
      Date.now = realNow;
    }
    assert.equal(h.chat.streaming, false, 'Send is usable again after the wait');
    assert.equal(h.chat.saveError, 'The chat did not save. Your next message saves it again.', 'the chat says the turn was not saved');
    assert.equal(h.chat.messages.some((m) => m.keptRunning), false, 'no reply placeholder is left');
    assert.equal(h.chat.messages.at(-1)?.content, 'Never saved', 'the unsaved message stays on screen');
    release();
  });
});

/** noevia-rs#1034: Send, and stop where the server has the request but nothing of its answer has arrived. */
async function sendUnanswered(d, h, world, text) {
  await d.act(async () => { void h.chat.send(text); });
  await d.waitFor(() => world.streams.at(-1)?.message === text, { what: `the turn "${text}" was sent` });
  await d.waitFor(() => world.posts.some((p) => p.last?.role === 'user' && p.last.content === text), { what: 'the user message saved' });
  return world.streams.at(-1);
}

/** The page goes and a fresh view of the chat is loaded. */
async function reload(d, h, s) {
  await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
  await d.waitFor(() => s.signal.aborted, { what: 'pagehide aborted the fetch' });
  await d.settle(200);
  await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pageshow')); });
  await h.mounted(false);
  // A new page has this tab's session storage and nothing else.
  const key = `noevia:kept-turn:${CHAT}`;
  const stored = d.w.sessionStorage.getItem(key);
  const streams = await d.ssr('/src/v2/data/chat-streams.ts');
  await d.act(async () => { streams.resetChatStreams(); });
  if (stored !== null) d.w.sessionStorage.setItem(key, stored);
  await h.mounted(true);
}

for (const [name, holdAnswer] of [['before the response headers', true], ['before the first frame', false]]) {
  test(`rs#1034: a reload ${name}: no client copy, the reloaded chat waits and shows the server\'s reply`, async () => {
    const world = createWorld();
    world.opts.holdAnswer = holdAnswer;
    await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
      const h = await setup(d, world);
      const s = await sendUnanswered(d, h, world, `Reload ${name}`);
      assert.equal(world.chatRequests[0].detach, '1');
      assert.match(world.chatRequests[0].turn, /^[A-Za-z0-9_-]{1,64}$/);
      await reload(d, h, s);
      assert.equal(world.assistantPosts().length, 0, 'the page saved no copy of the reply');
      await d.waitFor(() => h.chat.streaming === true && d.q('[data-testid="probe"]'), { what: 'the chat waits' });
      assert.equal(world.stopPosts.length, 0, 'a reload is not a Stop');
      world.serverAppend(s.message, { role: 'assistant', content: FULL, model: 'm' });
      await d.waitFor(() => h.reply() === FULL && h.chat.streaming === false, { what: 'the server reply shown', timeout: 20000 });
      assert.deepEqual(h.flags(), { interrupted: false, stopped: false });
    });
  });
}

for (const partial of ['', 'Let me add that.']) {
  test(`#2968: a reload while a kept turn waits on its card${partial ? ', with text before it' : ''}: the card is there again, Decline goes out, and the reply says declined`, async () => {
    const world = createWorld();
    await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
      const h = await setup(d, world);
      await d.act(async () => { void h.chat.send('Add oat milk'); });
      await d.waitFor(() => world.streams.length === 1 && world.posts.length === 1, { what: 'the turn started and its message saved' });
      const s = world.streams[0];
      const card = { id: 'ap-kept', index: 0, name: 'project_append_file', args: '{"path":"list.md"}', target: 'list.md', targetKind: 'other' };
      await d.act(async () => { s.push({ type: 'detach', kept: true }); if (partial) s.push({ type: 'delta', text: partial }); s.push({ type: 'tool_pending', ...card }); });
      world.opts.pending = [{ id: 'ap-kept', kind: 'write', card }];
      await d.waitFor(() => h.chat.messages.at(-1).toolCalls?.[0]?.status === 'pending', { what: 'the card in the live reply' });
      const asked = () => d.requests.filter((r) => r.url.startsWith('/api/tool-approvals?')).length;
      const before = asked();
      await d.act(async () => { await new Promise((r) => setTimeout(r, 4300)); });
      assert.equal(asked(), before, 'this tab has the card in its stream: nothing more is asked');
      assert.equal(h.chat.approvalsElsewhere.waiting, false, 'and the card is not shown twice');
      await reload(d, h, s);
      await d.waitFor(() => h.chat.approvalsElsewhere.cards[0]?.approvalId === 'ap-kept', { what: 'the card after the reload', timeout: 8000 });
      assert.equal(h.chat.streaming, true, 'the turn still counts as running');
      await d.act(async () => { await h.chat.approvalsElsewhere.answer('ap-kept', 'deny'); });
      assert.deepEqual(world.decisions, [['ap-kept', 'deny']]);
      world.serverAppend('Add oat milk', { role: 'assistant', content: partial, model: 'm', toolCalls: [{ name: card.name, args: card.args, status: 'denied', result: 'ERROR: declined' }], paused: { reason: 'declined', applied: 0, declined: [card.name] } });
      await d.waitFor(() => h.chat.streaming === false && h.chat.messages.at(-1).paused?.reason === 'declined', { what: 'the declined reply', timeout: 20000 });
      assert.deepEqual(h.flags(), { interrupted: false, stopped: false });
      assert.equal(h.chat.approvalsElsewhere.waiting, false, 'no card is left waiting');
    });
  });
}

test('#2968: a restart while the card waits: the server no longer has the turn, so the chat is free after the short wait', async () => {
  const world = createWorld();
  const now = Date.now;
  try {
    await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
      const h = await setup(d, world);
      const s = await startTurn(d, h, world, 'Restarted at its card', { type: 'detach', kept: true });
      world.opts.running = false;
      await reload(d, h, s);
      await d.waitFor(() => world.runningPosts.length > 0, { what: 'the server was asked', timeout: 20000 });
      assert.equal(world.runningPosts[0].turn, world.chatRequests[0].turn);
      assert.equal(h.chat.streaming, true, 'one "no" is not enough');
      Date.now = () => now() + 40_000;
      await d.waitFor(() => h.chat.streaming === false, { what: 'the chat is free', timeout: 20000 });
      assert.equal(h.chat.messages.some((m) => m.keptRunning), false, 'nothing says "still writing"');
      assert.equal(h.chat.messages.at(-1).content, 'Restarted at its card', 'and no Retry is offered for a step that may have run');
    });
  } finally { Date.now = now; }
});

test('rs#1034: after a reload before any answer, a turn the server does not have is shown as interrupted', async () => {
  const world = createWorld();
  world.opts.holdAnswer = true;
  world.opts.running = false;
  const now = Date.now;
  try {
    await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
      const h = await setup(d, world);
      const s = await sendUnanswered(d, h, world, 'Never arrived');
      await reload(d, h, s);
      await d.waitFor(() => world.runningPosts.length > 0, { what: 'the server was asked', timeout: 20000 });
      assert.equal(world.runningPosts[0].turn, world.chatRequests[0].turn);
      assert.equal(h.chat.streaming, true, 'one "no" is not enough');
      Date.now = () => now() + 31_000;
      await d.waitFor(() => h.chat.streaming === false && h.flags().interrupted === true, { what: 'interrupted, with Retry', timeout: 20000 });
      assert.equal(h.chat.messages.at(-2).content, 'Never arrived');
      assert.equal(world.assistantPosts().length, 0);
    });
  } finally { Date.now = now; }
});

test('#340 + rs#1034: a reload before any answer and before the message saved: the message stays, then interrupted and "did not save"', async () => {
  const world = createWorld();
  world.opts.holdAnswer = true;
  world.opts.running = false;
  let release;
  world.opts.holdPost = new Promise((r) => { release = r; });
  const now = Date.now;
  try {
    await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
      const h = await setup(d, world);
      await d.act(async () => { void h.chat.send('Lost on reload'); });
      await d.waitFor(() => world.streams.at(-1)?.message === 'Lost on reload', { what: 'the turn was sent' });
      const s = world.streams.at(-1);
      assert.equal(world.posts.length, 0, 'the user message is not saved yet');
      await reload(d, h, s);
      await d.waitFor(() => !h.chat.loading && world.historyGets.length > 0, { what: 'the reloaded chat read its history' });
      assert.equal(h.chat.streaming, true, 'the turn is still waited for');
      assert.equal(h.chat.messages.some((m) => m.role === 'user' && m.content === 'Lost on reload'), true, 'its message is shown');
      await d.waitFor(() => world.runningPosts.length > 0, { what: 'the server was asked', timeout: 20000 });
      Date.now = () => now() + 31_000;
      await d.waitFor(() => h.chat.streaming === false && h.flags().interrupted === true, { what: 'interrupted, with Retry', timeout: 20000 });
      assert.equal(h.chat.messages.at(-2).content, 'Lost on reload');
      assert.equal(h.chat.saveError, 'The chat did not save. Your next message saves it again.');
      assert.equal(world.assistantPosts().length, 0);
    });
  } finally { Date.now = now; world.opts.holdPost = null; release(); }
});

test('rs#1034: Stop before any answer asks the server to stop that turn, then aborts', async () => {
  const world = createWorld();
  world.opts.holdAnswer = true;
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    const s = await sendUnanswered(d, h, world, 'Stop at once');
    await d.act(async () => { h.chat.stop(); });
    await d.waitFor(() => s.signal.aborted, { what: 'the fetch aborted' });
    assert.deepEqual(world.stopPosts.map((p) => p.body), [{ chatId: CHAT, turn: world.chatRequests[0].turn }]);
    assert.ok(world.order.indexOf('stop') >= 0);
    await d.waitFor(() => world.assistantPosts().length > 0 && h.chat.streaming === false, { what: 'the stopped reply saved' });
    assert.equal(world.assistantPosts().at(-1).last.stopped, true);
    assert.equal((await d.ssr('/src/v2/data/chat-streams.ts')).keptTurnOf(CHAT), null, 'nothing is waited for');
  });
});

// web#364: a second tab (no stream, nothing in its sessionStorage) opens a chat while its reply is being written.
const ASKED = { role: 'user', content: 'Asked in the first tab' };

test('web#364: a chat opened while another tab has it answered waits and shows the reply without a reload', async () => {
  const world = createWorld();
  world.store.history = [...EARLIER, ASKED];
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await d.waitFor(() => h.chat.streaming === true, { what: 'the second tab following the turn' });
    assert.deepEqual(world.runningPosts[0], { chatId: CHAT }, 'asked by chat: this tab has no name for the turn');
    await d.waitFor(() => d.requests.some((r) => r.url.startsWith('/api/tool-approvals?')), { what: 'the approval card still asked for while following' });
    await d.act(async () => { void h.chat.send('Too early'); });
    assert.equal(world.chatRequests.length, 0, 'nothing is sent while the other tab\'s turn runs');
    await d.act(async () => { world.serverAppend(ASKED.content, { role: 'assistant', content: FULL, model: 'm' }); });
    await d.waitFor(() => h.reply() === FULL && h.chat.streaming === false, { what: 'the reply in the second tab', timeout: 20000 });
    assert.equal(world.posts.length, 0, 'the second tab saves nothing');
    assert.deepEqual(h.flags(), { interrupted: false, stopped: false });
  });
});

test('web#364: a reply saved between the load and the running check is still shown', async () => {
  const world = createWorld();
  world.store.history = [...EARLIER, ASKED];
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const install = world.install;
    world.install = (dom) => {
      install(dom);
      const inner = global.fetch;
      global.fetch = (input, init) => {
        if (String(input).endsWith('/api/chat/running')) { world.serverAppend(ASKED.content, { role: 'assistant', content: FULL, model: 'm' }); world.opts.running = false; }
        return inner(input, init);
      };
    };
    const h = await setup(d, world);
    await d.waitFor(() => h.reply() === FULL && h.chat.streaming === false, { what: 'the saved reply' });
  });
});

test('web#364: a chat that ends with an unanswered message and no running turn is left as it is', async () => {
  const world = createWorld();
  world.store.history = [...EARLIER, ASKED];
  world.opts.running = false;
  await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
    const h = await setup(d, world);
    await d.waitFor(() => world.runningPosts.length === 1, { what: 'the running check' });
    await d.settle(200);
    assert.equal(h.chat.streaming, false);
    assert.equal(h.chat.messages.length, EARLIER.length + 1, 'no placeholder reply');
  });
});

test('web#364: a followed turn whose chat moves on to another tab\'s next message, which then ends unsaved, does not say this tab did not save', async () => {
  const world = createWorld();
  world.store.history = [...EARLIER, ASKED];
  const now = Date.now;
  try {
    await withDom(server, { hash: `#/chat/${CHAT}`, handler: world.handler }, async (d) => {
      const h = await setup(d, world);
      await d.waitFor(() => h.chat.streaming === true, { what: 'the second tab following the turn' });
      // The first tab gets its reply saved, then sends the next message, whose turn ends without a save.
      await d.act(async () => {
        world.store.history = [...world.store.history, { role: 'assistant', content: FULL, model: 'm' }, { role: 'user', content: 'Next from the first tab' }];
        world.store.revision = 'rev-next';
        world.opts.running = false;
      });
      const asked = world.runningPosts.length;
      await d.waitFor(() => world.runningPosts.length > asked, { what: 'the server says nothing runs', timeout: 20000 });
      Date.now = () => now() + 31_000;
      await d.waitFor(() => h.chat.streaming === false, { what: 'the wait given up', timeout: 20000 });
      assert.equal(h.chat.saveError, null, 'nothing of this tab is unsaved');
      assert.equal(world.posts.length, 0, 'the second tab saves nothing');
    });
  } finally { Date.now = now; }
});
