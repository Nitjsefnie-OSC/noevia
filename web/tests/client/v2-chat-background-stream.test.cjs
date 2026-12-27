'use strict';
// P0 background chat streams: streams and their history saves live in chat-streams.ts keyed by chatId,
// so unmounting Chat or switching chats never aborts the reply or drops its save; returning to a live
// stream re-attaches without refetching history; only Stop and pagehide abort; markChatStreaming stays
// accurate while streaming in the background. jsdom through Vite SSR (not a real browser).
const { mergeSaved } = require('./chat-list-stub.cjs');
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function createWorld(initial = {}, opts = {}) {
  const chats = {
    'chat-a': { history: [{ role: 'user', content: 'Earlier in A' }, { role: 'assistant', content: 'Earlier reply A' }], revision: 'rev-a-1' },
    'chat-b': { history: [{ role: 'user', content: 'Hello B' }, { role: 'assistant', content: 'Reply B' }], revision: 'rev-b-1' },
    ...initial,
  };
  let seq = 10;
  const saves = [];
  const historyGets = [];
  const freeChatPosts = [];
  const projectChatPosts = [];
  const moves = [];
  let freeChatsList = opts.freeChats ?? Object.keys(chats).map((id, i) => ({ id, title: `Chat ${id}`, updatedAt: 100 - i, createdAt: 100 - i }));
  const projectsList = opts.projects ?? [];
  const streams = new Map(); // chatId -> { signal, push, finish, aborted }
  const streamList = [];
  let failAssistantSaves = false;
  let ignoreAbort = false;
  let abortDelayMs = 0;
  let freeChatsGate = null;
  let freeChatWaiters = 0;

  const handler = async (rel, method, body) => {
    if (rel === '/api/workspace') {
      return {
        projects: projectsList,
        freeChats: freeChatsList,
      };
    }
    let m;
    if ((m = /^\/api\/chats\/([^/]+)\/history$/.exec(rel))) {
      const id = decodeURIComponent(m[1]);
      if (method === 'GET') {
        historyGets.push(id);
        const rec = chats[id] || { history: [], revision: null };
        return { history: rec.history, revision: rec.revision, ...(rec.archived ? { archived: rec.archived } : {}) };
      }
      if (method === 'POST') {
        if (failAssistantSaves && body.history?.at(-1)?.role === 'assistant') {
          return json({ error: 'save failed' }, 500);
        }
        const rec = chats[id] || (chats[id] = { history: [], revision: null });
        if (rec.revision && body.baseRevision !== rec.revision) {
          return json({ history: rec.history, revision: rec.revision }, 409);
        }
        rec.history = body.history;
        rec.revision = `rev-${id}-${++seq}`;
        saves.push({ chatId: id, baseRevision: body.baseRevision ?? null, revision: rec.revision, history: body.history });
        return { ok: true, revision: rec.revision };
      }
    }
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel === '/api/freechats' && method === 'POST') {
      if (freeChatsGate) {
        freeChatWaiters += 1;
        await freeChatsGate.promise;
      }
      freeChatsList = mergeSaved(freeChatsList, body.chats);
      freeChatPosts.push(body);
      return { ok: true, skipped: [] };
    }
    if ((m = /^\/api\/projects\/([^/]+)\/chats$/.exec(rel)) && method === 'POST') {
      const pid = decodeURIComponent(m[1]);
      const proj = projectsList.find((p) => p.id === pid);
      if (proj) proj.chats = mergeSaved(proj.chats, body.chats);
      projectChatPosts.push({ projectId: pid, chats: body.chats });
      return { ok: true, skipped: [] };
    }
    if ((m = /^\/api\/chats\/([^/]+)\/move$/.exec(rel)) && method === 'POST') {
      const id = decodeURIComponent(m[1]);
      const targetProjectId = body.projectId ?? null;
      let moved = freeChatsList.find((c) => c.id === id);
      let from = null;
      if (moved) {
        freeChatsList = freeChatsList.filter((c) => c.id !== id);
      } else {
        for (const p of projectsList) {
          const found = (p.chats || []).find((c) => c.id === id);
          if (found) {
            moved = found;
            from = p.id;
            p.chats = (p.chats || []).filter((c) => c.id !== id);
            break;
          }
        }
      }
      if (moved) {
        if (targetProjectId === null) freeChatsList = [moved, ...freeChatsList];
        else {
          const dst = projectsList.find((p) => p.id === targetProjectId);
          if (dst) dst.chats = [moved, ...(dst.chats || [])];
        }
      }
      moves.push({ chatId: id, from, projectId: targetProjectId });
      return { ok: true, from };
    }
    if (rel === '/api/chats/' + 'chat-a' && method === 'DELETE') return { ok: true };
    if (/^\/api\/freechats\/[^/]+$/.test(rel) && method === 'DELETE') return { ok: true };
    if (rel === '/api/auth/logout' && method === 'POST') return { ok: true };
    if (rel === '/api/auth/session') return { user: { id: 'u1', username: 'someone', displayName: 'Someone', role: 'admin', disabled: false, diaryEnabled: true } };
    return undefined;
  };

  function installStreamFetch(d) {
    const inner = global.fetch;
    global.fetch = (input, init = {}) => {
      const rel = String(input).replace(/^https?:\/\/[^/]+/, '');
      if (rel !== '/api/chat') return inner(input, init);
      const body = init.body ? JSON.parse(init.body) : {};
      const chatId = body.chatId;
      d.requests.push({ url: '/api/chat', method: 'POST', body });
      const enc = new TextEncoder();
      let ctrl;
      const entry = {
        chatId,
        signal: init.signal,
        aborted: false,
        push(ev) {
          ctrl.enqueue(enc.encode(`data: ${JSON.stringify(ev)}\n\n`));
        },
        finish() {
          ctrl.enqueue(enc.encode(`data: ${JSON.stringify({ type: 'done', model: 'm' })}\n\n`));
          ctrl.close();
        },
      };
      streams.set(chatId, entry);
      streamList.push(entry);
      return Promise.resolve(new Response(new ReadableStream({
        start(controller) {
          ctrl = controller;
          init.signal?.addEventListener('abort', () => {
            entry.aborted = true;
            if (ignoreAbort) return;
            const rejectStream = () => {
              try { controller.error(Object.assign(new Error('aborted'), { name: 'AbortError' })); } catch { /* already closed */ }
            };
            if (abortDelayMs > 0) setTimeout(rejectStream, abortDelayMs);
            else rejectStream();
          });
        },
      }), { status: 200, headers: { 'content-type': 'text/event-stream' } }));
    };
  }

  return {
    chats,
    saves,
    historyGets,
    freeChatPosts,
    projectChatPosts,
    moves,
    streams,
    streamList,
    get freeChatWaiters() { return freeChatWaiters; },
    setFailAssistantSaves(v) { failAssistantSaves = v; },
    setIgnoreAbort(v) { ignoreAbort = v; },
    setAbortDelayMs(v) { abortDelayMs = v; },
    holdFreeChats() {
      let resolve;
      const promise = new Promise((r) => { resolve = r; });
      freeChatsGate = { promise, resolve };
    },
    releaseFreeChats() {
      const gate = freeChatsGate;
      freeChatsGate = null;
      gate?.resolve();
    },
    handler,
    installStreamFetch,
  };
}

async function setupHarness(d, world, initialView = { mounted: true, chatId: 'chat-a', existing: true }) {
  try { (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams(); } catch { /* not present on origin/main */ }
  (await d.ssr('/src/v2/data/streaming-state.ts')).resetStreamingState();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  world.installStreamFetch(d);

  const { useChat } = await d.ssr('/src/v2/data/use-chat.ts');
  const { WorkspaceProvider, useWorkspace } = await d.ssr('/src/v2/data/workspace.tsx');
  const { React } = d;
  let latestChat = null;
  let latestWorkspace = null;
  let setView = null;

  function ChatProbe({ chatId, existing }) {
    const ws = useWorkspace();
    const row = ws.chats.find((c) => c.id === chatId) ?? null;
    const chat = useChat(chatId, row, existing, row?.projectId ?? null);
    latestWorkspace = ws;
    latestChat = chat;
    const last = chat.messages[chat.messages.length - 1];
    return React.createElement('div', { 'data-testid': 'probe', 'data-chat': chatId, 'data-streaming': String(chat.streaming), 'data-loading': String(chat.loading) },
      React.createElement('span', { 'data-testid': 'reply-text' }, last?.content ?? ''),
      React.createElement('span', { 'data-testid': 'reply-flags' }, JSON.stringify({
        stopped: Boolean(last?.stopped),
        interrupted: Boolean(last?.interrupted),
        senderLabel: last?.senderLabel ?? null,
      })),
    );
  }

  function Host() {
    const [view, setV] = React.useState(initialView);
    setView = setV;
    return view.mounted ? React.createElement(ChatProbe, { chatId: view.chatId, existing: view.existing }) : null;
  }

  await d.mount(React.createElement(WorkspaceProvider, null, React.createElement(Host)));
  await d.waitFor(() => latestChat && !latestChat.loading && latestChat.messages.length > 0, { what: 'initial history load' });
  return {
    get chat() { return latestChat; },
    get workspace() { return latestWorkspace; },
    async updateView(next) {
      await d.act(async () => { setView(next); });
      await d.settle(40);
    },
  };
}

test('(a) Unmount the chat mid-stream: fetch signal is not aborted, stream completes, and saveChatHistory saves full reply for that chatId', async () => {
  const world = createWorld();
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    await d.act(async () => { void h.chat.send('Question A'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'chat-a stream started' });
    const streamA = world.streams.get('chat-a');

    await d.act(async () => { streamA.push({ type: 'delta', text: 'Part 1 ' }); });
    await d.waitFor(() => d.q('[data-testid="reply-text"]')?.textContent === 'Part 1 ', { what: 'partial reply rendered' });

    // Unmount Chat while stream is still live.
    await h.updateView({ mounted: false, chatId: 'chat-a', existing: true });
    assert.equal(streamA.signal.aborted, false, 'unmounting Chat must NOT abort the fetch signal');
    assert.equal(streamA.aborted, false);

    // Finish stream while unmounted.
    await d.act(async () => {
      streamA.push({ type: 'delta', text: 'Part 2' });
      streamA.finish();
    });
    await d.waitFor(() => world.saves.some((s) => s.chatId === 'chat-a' && s.history.some((m) => m.role === 'assistant' && m.content === 'Part 1 Part 2')), {
      what: 'saveChatHistory called for chat-a with the full reply',
    });
    assert.equal(streamA.signal.aborted, false);
    const saved = world.saves.at(-1);
    assert.equal(saved.chatId, 'chat-a');
    assert.equal(saved.history.at(-1).content, 'Part 1 Part 2');
  });
});

test('(b) Switch chatId A -> B mid-stream: A is not aborted, A transcript saves under A, B loads its own history, and B can send concurrently', async () => {
  const world = createWorld();
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    await d.act(async () => { void h.chat.send('Prompt in A'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'stream A started' });
    const streamA = world.streams.get('chat-a');
    await d.act(async () => { streamA.push({ type: 'delta', text: 'Answer A1 ' }); });

    // Switch to chat-b while chat-a is streaming.
    await h.updateView({ mounted: true, chatId: 'chat-b', existing: true });
    await d.waitFor(() => h.chat.chatId === 'chat-b' && !h.chat.loading && h.chat.messages.some((m) => m.content === 'Reply B'), {
      what: 'chat-b loaded its own history',
    });
    assert.equal(streamA.signal.aborted, false, 'switching chats must NOT abort chat-a');
    assert.equal(h.chat.streaming, false, 'chat-b is not streaming');

    // Sending in B is allowed while A streams in the background.
    await d.act(async () => { void h.chat.send('Prompt in B'); });
    await d.waitFor(() => world.streams.has('chat-b'), { what: 'stream B started while A still open' });
    const streamB = world.streams.get('chat-b');
    await d.act(async () => { streamB.push({ type: 'delta', text: 'Answer B' }); streamB.finish(); });

    // Finish A in the background while viewing B.
    await d.act(async () => { streamA.push({ type: 'delta', text: 'Answer A2' }); streamA.finish(); });
    await d.waitFor(() => world.saves.some((s) => s.chatId === 'chat-a' && s.history.some((m) => m.content === 'Answer A1 Answer A2')), {
      what: 'chat-a saved full transcript under chat-a',
    });
    await d.waitFor(() => world.saves.some((s) => s.chatId === 'chat-b' && s.history.some((m) => m.content === 'Answer B')), {
      what: 'chat-b saved full transcript under chat-b',
    });
    // Viewing B still shows B's transcript, untouched by A.
    assert.ok(h.chat.messages.some((m) => m.content === 'Answer B'));
    assert.ok(!h.chat.messages.some((m) => String(m.content).includes('Answer A')));
  });
});

test('(c) Remount A while still streaming: live partial reply shows, further deltas appear, history is not refetched over it, and revision stays consistent', async () => {
  const world = createWorld();
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    const getsBeforeSend = world.historyGets.filter((id) => id === 'chat-a').length;

    await d.act(async () => { void h.chat.send('Stream while away'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'stream A started' });
    const streamA = world.streams.get('chat-a');
    await d.act(async () => { streamA.push({ type: 'delta', text: 'Before leave. ' }); });

    // Unmount and wait for a delta while away.
    await h.updateView({ mounted: false, chatId: 'chat-a', existing: true });
    await d.act(async () => { streamA.push({ type: 'delta', text: 'While away. ' }); });
    await d.settle(30);

    // Remount A while still streaming.
    await h.updateView({ mounted: true, chatId: 'chat-a', existing: true });
    assert.equal(h.chat.streaming, true, 'remounted A shows live streaming state');
    assert.equal(h.chat.loading, false, 'remounted A does not show loading');
    assert.equal(d.q('[data-testid="reply-text"]').textContent, 'Before leave. While away. ');
    assert.equal(world.historyGets.filter((id) => id === 'chat-a').length, getsBeforeSend, 'history must NOT be refetched over a live stream');

    // Second send to the same streaming chat stays blocked.
    const postCountBefore = d.requests.filter((r) => r.url === '/api/chat').length;
    await d.act(async () => { await h.chat.send('Blocked second send'); });
    assert.equal(d.requests.filter((r) => r.url === '/api/chat').length, postCountBefore, 'second send while streaming stays blocked');

    // Further deltas appear live.
    await d.act(async () => { streamA.push({ type: 'delta', text: 'After return.' }); });
    await d.waitFor(() => d.q('[data-testid="reply-text"]')?.textContent === 'Before leave. While away. After return.', {
      what: 'further deltas appear after remount',
    });

    await d.act(async () => { streamA.finish(); });
    await d.waitFor(() => !h.chat.streaming && world.saves.some((s) => s.chatId === 'chat-a' && s.history.at(-1).content === 'Before leave. While away. After return.'), {
      what: 'stream A settled and saved',
    });

    // Follow-up send uses the updated revision without a 409 conflict.
    await d.act(async () => { void h.chat.send('Follow-up after reattach'); });
    await d.waitFor(() => world.streams.get('chat-a')?.chatId === 'chat-a' && d.requests.filter((r) => r.url === '/api/chat').length === postCountBefore + 1, {
      what: 'follow-up stream started',
    });
    const streamA2 = world.streams.get('chat-a');
    await d.act(async () => { streamA2.push({ type: 'delta', text: 'Second reply' }); streamA2.finish(); });
    await d.waitFor(() => world.saves.some((s) => s.chatId === 'chat-a' && s.history.at(-1).content === 'Second reply'), {
      what: 'follow-up saved without revision conflict',
    });
    assert.equal(h.chat.saveError, null);
  });
});

test('(d) Stop still aborts and marks the reply stopped; pagehide still aborts and marks it interrupted', async () => {
  // Part 1: explicit Stop
  const worldStop = createWorld();
  await withDom(server, { hash: '#/chat/chat-a', handler: worldStop.handler }, async (d) => {
    const h = await setupHarness(d, worldStop);
    await d.act(async () => { void h.chat.send('Stop me'); });
    await d.waitFor(() => worldStop.streams.has('chat-a'), { what: 'stream started for stop' });
    const streamA = worldStop.streams.get('chat-a');
    await d.act(async () => { streamA.push({ type: 'delta', text: 'Partial before stop' }); });
    await d.waitFor(() => d.q('[data-testid="reply-text"]')?.textContent === 'Partial before stop');

    await d.act(async () => { h.chat.stop(); });
    await d.waitFor(() => !h.chat.streaming && h.chat.messages.at(-1)?.stopped === true, { what: 'reply marked stopped' });
    assert.equal(streamA.signal.aborted, true);
    assert.equal(h.chat.messages.at(-1).content, 'Partial before stop');
  });

  // Part 2: pagehide (including when backgrounded)
  const worldHide = createWorld();
  await withDom(server, { hash: '#/chat/chat-a', handler: worldHide.handler }, async (d) => {
    const h = await setupHarness(d, worldHide);
    await d.act(async () => { void h.chat.send('Unload me'); });
    await d.waitFor(() => worldHide.streams.has('chat-a'), { what: 'stream started for pagehide' });
    const streamA = worldHide.streams.get('chat-a');
    await d.act(async () => { streamA.push({ type: 'delta', text: 'Partial before pagehide' }); });

    // Even if unmounted, pagehide aborts the background stream and marks it interrupted.
    await h.updateView({ mounted: false, chatId: 'chat-a', existing: true });
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
    await d.waitFor(() => streamA.signal.aborted && worldHide.saves.some((s) => s.chatId === 'chat-a' && s.history.at(-1)?.interrupted === true), {
      what: 'pagehide aborted stream and persisted interrupted reply',
    });
    const saved = worldHide.saves.at(-1);
    assert.equal(saved.history.at(-1).content, 'Partial before pagehide');
    assert.equal(saved.history.at(-1).interrupted, true);
  });
});

test('(e) markChatStreaming stays true during a background stream and becomes false only after it settles', async () => {
  const world = createWorld();
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    const streamingState = await d.ssr('/src/v2/data/streaming-state.ts');
    assert.equal(streamingState.anyChatStreaming(), false);

    await d.act(async () => { void h.chat.send('Background check'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'stream started' });
    assert.equal(streamingState.anyChatStreaming(), true, 'true while mounted and streaming');

    // Switch away to chat-b and unmount altogether: anyChatStreaming must stay true.
    await h.updateView({ mounted: true, chatId: 'chat-b', existing: true });
    assert.equal(streamingState.anyChatStreaming(), true, 'true after switching to another chat');
    await h.updateView({ mounted: false, chatId: 'chat-b', existing: true });
    assert.equal(streamingState.anyChatStreaming(), true, 'true after unmounting Chat');

    // Complete the stream in the background.
    await d.act(async () => {
      const streamA = world.streams.get('chat-a');
      streamA.push({ type: 'delta', text: 'Done' });
      streamA.finish();
    });
    await d.waitFor(() => !streamingState.anyChatStreaming(), { what: 'anyChatStreaming false after stream finishes' });
    assert.equal(streamingState.anyChatStreaming(), false);
  });
});

test('B1: clearChatStreams / sign-out / 401 / account-switch aborts streams, clears snapshots and blocks post-clear saveChatHistory or upsertChat', async () => {
  const world = createWorld();
  world.setIgnoreAbort(true); // simulate SSE chunks/done arriving after abort
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');
    const streamingState = await d.ssr('/src/v2/data/streaming-state.ts');
    const { SessionGate, useSession } = await d.ssr('/src/v2/data/session.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { useChat } = await d.ssr('/src/v2/data/use-chat.ts');
    streamsMod.resetChatStreams();
    streamingState.resetStreamingState();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    world.installStreamFetch(d);

    let chatRef;
    let sessionRef;
    function Probe() {
      sessionRef = useSession();
      chatRef = useChat('chat-a', null, true, null);
      return d.React.createElement('div', { 'data-testid': 'probe-b1' }, chatRef.messages.at(-1)?.content ?? '');
    }
    await d.mount(d.React.createElement(SessionGate, {
      signIn: () => d.React.createElement('div', { 'data-testid': 'signed-out' }, 'Signed out'),
    }, d.React.createElement(WorkspaceProvider, null, d.React.createElement(Probe))));
    await d.waitFor(() => chatRef && !chatRef.loading && chatRef.messages.length > 0, { what: 'session + chat loaded' });

    await d.act(async () => { void chatRef.send('Private prompt'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'stream started' });
    const streamA = world.streams.get('chat-a');
    await d.act(async () => { streamA.push({ type: 'delta', text: 'Private answer ' }); });
    await d.waitFor(() => d.q('[data-testid="probe-b1"]')?.textContent === 'Private answer ');

    streamsMod.rememberGeneratedTitle('chat-a', 'Private generated title');
    assert.equal(streamsMod.getGeneratedTitle('chat-a'), 'Private generated title');
    const savesBeforeClear = world.saves.length;
    const freePostsBeforeClear = world.freeChatPosts.length;

    // Trigger signOut on SessionGate -> calls clearChatStreams() and unmounts signed-in tree.
    await d.act(async () => { await sessionRef.signOut(); });
    await d.waitFor(() => d.q('[data-testid="signed-out"]'), { what: 'signed out screen rendered' });

    assert.equal(streamA.signal.aborted, true, 'stream signal aborted on signOut');
    assert.equal(streamsMod.hasChatStream('chat-a'), false, 'entry removed on clear');
    assert.equal(streamsMod.getChatStreamSnapshot('chat-a'), null, 'snapshot removed on clear');
    assert.equal(streamingState.anyChatStreaming(), false, 'streaming-state cleared');

    // Even if late SSE events + done arrive after clear, nothing is persisted, upserted, or re-populated.
    await d.act(async () => {
      streamA.push({ type: 'delta', text: 'Late secret' });
      streamA.push({ type: 'title', title: 'Secret title' });
      streamA.finish();
    });
    await d.settle(80);
    assert.equal(world.saves.length, savesBeforeClear, 'no saveChatHistory after clear');
    assert.equal(world.freeChatPosts.length, freePostsBeforeClear, 'no upsertChat after clear');
    assert.equal(streamsMod.getChatStreamSnapshot('chat-a'), null, 'no snapshot left after late finish');
    assert.equal(streamsMod.hasChatStream('chat-a'), false);
    assert.equal(streamingState.anyChatStreaming(), false);

    // Also verify clearChatStreams() on noevia:unauthorized and ACCOUNT_CHANGED_EVENT paths.
    const { ACCOUNT_CHANGED_EVENT } = await d.ssr('/src/shared/account-session.ts');
    assert.equal(typeof ACCOUNT_CHANGED_EVENT, 'string');
    assert.equal(typeof streamsMod.clearChatStreams, 'function');
  });
});

test('B2: Stop followed immediately by Send settles #1 cleanly so late abort rejection from #1 never clobbers #2', async () => {
  const world = createWorld();
  world.setAbortDelayMs(40); // stream #1 rejects asynchronously 40ms after abort()
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    const streamingState = await d.ssr('/src/v2/data/streaming-state.ts');
    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');

    await d.act(async () => { void h.chat.send('First prompt'); });
    await d.waitFor(() => world.streamList.length === 1, { what: 'stream #1 started' });
    const stream1 = world.streamList[0];
    await d.act(async () => { stream1.push({ type: 'delta', text: 'Partial 1' }); });
    await d.waitFor(() => d.q('[data-testid="reply-text"]')?.textContent === 'Partial 1');

    // Stop #1 and immediately Send #2 in the same tick before #1's delayed abort rejection fires.
    await d.act(async () => {
      h.chat.stop();
      void h.chat.send('Second prompt');
    });
    await d.waitFor(() => world.streamList.length === 2, { what: 'stream #2 started immediately after Stop' });
    const stream2 = world.streamList[1];
    assert.equal(stream1.signal.aborted, true);
    assert.equal(stream2.signal.aborted, false);

    await d.act(async () => { stream2.push({ type: 'delta', text: 'Delta for 2' }); });
    // Wait past the 40ms delayed rejection of stream #1.
    await d.settle(80);

    assert.equal(h.chat.streaming, true, 'stream #2 is still streaming after #1 settle fired late');
    assert.equal(streamsMod.isChatStreaming('chat-a'), true);
    assert.equal(streamingState.anyChatStreaming(), true);
    assert.equal(h.chat.messages.at(-2)?.content, 'Second prompt');
    assert.equal(h.chat.messages.at(-1)?.content, 'Delta for 2');
    assert.equal(Boolean(h.chat.messages.at(-1)?.stopped), false, 'stream #2 reply is not marked stopped');

    // Complete stream #2 cleanly.
    await d.act(async () => { stream2.finish(); });
    await d.waitFor(() => !h.chat.streaming && world.saves.some((s) => s.chatId === 'chat-a' && s.history.at(-1)?.content === 'Delta for 2'), {
      what: 'stream #2 completed and saved cleanly',
    });
    assert.equal(h.chat.saveError, null);
  });
});

test('B3: failed save while unviewed keeps entry and saveError; a later save that succeeds drops the entry', async () => {
  const world = createWorld();
  world.setFailAssistantSaves(true);
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');

    await d.act(async () => { void h.chat.send('Save failure test'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'stream started' });
    const streamA = world.streams.get('chat-a');
    await d.act(async () => { streamA.push({ type: 'delta', text: 'Unpersisted reply' }); });

    // Unmount before stream finishes.
    await h.updateView({ mounted: false, chatId: 'chat-a', existing: true });
    await d.act(async () => { streamA.finish(); });

    await d.waitFor(() => streamsMod.getChatStreamSnapshot('chat-a')?.saveError !== null, {
      what: 'saveError recorded on unviewed entry',
    });
    assert.equal(streamsMod.hasChatStream('chat-a'), true, 'entry is kept while saveError is non-null');
    assert.equal(streamsMod.getChatStreamSnapshot('chat-a').messages.at(-1).content, 'Unpersisted reply');

    // Remount shows the unpersisted reply and saveError without refetching stale history over it.
    const getsBeforeRemount = world.historyGets.filter((id) => id === 'chat-a').length;
    await h.updateView({ mounted: true, chatId: 'chat-a', existing: true });
    assert.equal(h.chat.messages.at(-1).content, 'Unpersisted reply');
    assert.ok(h.chat.saveError, 'saveError is shown on remount');
    assert.equal(world.historyGets.filter((id) => id === 'chat-a').length, getsBeforeRemount);

    // Now allow saves to succeed, trigger a save, and unmount: entry must be dropped once save succeeds.
    world.setFailAssistantSaves(false);
    await d.act(async () => {
      streamsMod.persistChatStream('chat-a', h.chat.messages);
    });
    await d.waitFor(() => h.chat.saveError === null && world.saves.some((s) => s.chatId === 'chat-a' && s.history.at(-1)?.content === 'Unpersisted reply'), {
      what: 'later save succeeded and cleared saveError',
    });
    await h.updateView({ mounted: false, chatId: 'chat-a', existing: true });
    assert.equal(streamsMod.hasChatStream('chat-a'), false, 'entry dropped once save succeeded and unviewed');
    assert.equal(streamsMod.getChatStreamSnapshot('chat-a'), null);
  });
});

test('B4: deleting a chat mid-stream cancels and removes its stream without saving or resurrecting it', async () => {
  const world = createWorld();
  world.setIgnoreAbort(true); // simulate server events still arriving on the socket briefly after delete
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');
    const streamingState = await d.ssr('/src/v2/data/streaming-state.ts');

    await d.act(async () => { void h.chat.send('Delete me mid-stream'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'stream started' });
    const streamA = world.streams.get('chat-a');
    await d.act(async () => { streamA.push({ type: 'delta', text: 'Partial before delete' }); });
    await d.waitFor(() => d.q('[data-testid="reply-text"]')?.textContent === 'Partial before delete');

    const savesBeforeDelete = world.saves.length;
    const freePostsBeforeDelete = world.freeChatPosts.length;

    await d.act(async () => {
      await h.workspace.deleteChat({ id: 'chat-a', title: 'Chat chat-a', updatedAt: 100, projectId: null });
    });

    assert.equal(streamA.signal.aborted, true, 'deleteChat aborted the in-flight stream');
    assert.equal(streamsMod.hasChatStream('chat-a'), false, 'no entry left after delete');
    assert.equal(streamsMod.getChatStreamSnapshot('chat-a'), null, 'no snapshot left after delete');
    assert.equal(streamingState.anyChatStreaming(), false, 'markChatStreaming cleared');

    // Late SSE events / title / done must not save history or upsert the deleted chat.
    await d.act(async () => {
      streamA.push({ type: 'delta', text: ' zombie' });
      streamA.push({ type: 'title', title: 'Zombie Chat' });
      streamA.finish();
    });
    await d.settle(80);
    assert.equal(world.saves.length, savesBeforeDelete, 'no saveChatHistory after delete');
    assert.equal(world.freeChatPosts.length, freePostsBeforeDelete, 'no upsertChat after delete');
    assert.equal(streamsMod.hasChatStream('chat-a'), false);
  });
});

test('R1: pageshow resets pageUnloading after bfcache restore so a subsequent Stop is marked stopped, not interrupted', async () => {
  const world = createWorld();
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    await d.act(async () => { void h.chat.send('First before bfcache'); });
    await d.waitFor(() => world.streamList.length === 1);
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
    await d.waitFor(() => !h.chat.streaming && h.chat.messages.at(-1)?.interrupted === true);

    // Simulate bfcache restore via pageshow.
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pageshow')); });
    await d.act(async () => { void h.chat.send('After bfcache restore'); });
    await d.waitFor(() => world.streamList.length === 2);
    await d.act(async () => { world.streamList[1].push({ type: 'delta', text: 'Part' }); });
    await d.waitFor(() => d.q('[data-testid="reply-text"]')?.textContent === 'Part');
    await d.act(async () => { h.chat.stop(); });
    await d.waitFor(() => !h.chat.streaming);
    assert.equal(h.chat.messages.at(-1).stopped, true);
    assert.equal(Boolean(h.chat.messages.at(-1).interrupted), false);
  });
});

test('R3: renaming a chat mid-stream keeps the manual title when a late title event arrives', async () => {
  const world = createWorld(
    { 'chat-a': { history: [{ role: 'user', content: 'Earlier in A' }, { role: 'assistant', content: 'Earlier reply A' }], revision: 'rev-a-1' } },
    { freeChats: [{ id: 'chat-a', title: 'Earlier in A', updatedAt: 100, createdAt: 100 }, { id: 'chat-b', title: 'Chat chat-b', updatedAt: 99, createdAt: 99 }] },
  );
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    await d.waitFor(() => h.workspace.loaded && h.workspace.chats.some((c) => c.id === 'chat-a'), { what: 'workspace loaded' });

    await d.act(async () => { void h.chat.send('Follow-up prompt'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'stream A started' });
    const streamA = world.streams.get('chat-a');

    // Rename chat-a manually mid-stream, then switch to chat-b.
    await d.act(async () => {
      await h.workspace.patchChat(h.workspace.chats.find((c) => c.id === 'chat-a'), { title: 'My Manual Title' });
    });
    await h.updateView({ mounted: true, chatId: 'chat-b', existing: true });

    await d.act(async () => {
      streamA.push({ type: 'delta', text: 'Answer' });
      streamA.push({ type: 'title', title: 'Server Generated Title' });
      streamA.finish();
    });
    await d.waitFor(() => world.saves.some((s) => s.chatId === 'chat-a' && s.history.at(-1)?.content === 'Answer'), { what: 'chat-a saved' });
    await d.settle(80);

    assert.equal(h.workspace.chats.find((c) => c.id === 'chat-a')?.title, 'My Manual Title', 'manual rename must win over late title event');
    assert.equal(world.freeChatPosts.some((p) => p.chats.some((c) => c.id === 'chat-a' && c.title === 'Server Generated Title')), false);
  });
});

test('R3: moving a chat to another project mid-stream sends late route_remembered and title writes to the new project', async () => {
  const world = createWorld(
    { 'chat-a': { history: [{ role: 'user', content: 'Earlier in A' }, { role: 'assistant', content: 'Earlier reply A' }], revision: 'rev-a-1' } },
    {
      freeChats: [{ id: 'chat-a', title: 'Earlier in A', updatedAt: 100, createdAt: 100 }, { id: 'chat-b', title: 'Chat chat-b', updatedAt: 99, createdAt: 99 }],
      projects: [{ id: 'proj-1', name: 'Project 1', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 }],
    },
  );
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    await d.waitFor(() => h.workspace.loaded && h.workspace.chats.some((c) => c.id === 'chat-a'), { what: 'workspace loaded' });

    await d.act(async () => { void h.chat.send('Routing prompt'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'stream A started' });
    const streamA = world.streams.get('chat-a');

    // Move chat-a to proj-1 mid-stream, then switch away to chat-b.
    await d.act(async () => {
      await h.workspace.moveChat(h.workspace.chats.find((c) => c.id === 'chat-a'), 'proj-1');
    });
    await h.updateView({ mounted: true, chatId: 'chat-b', existing: true });
    const freePostsAfterMove = world.freeChatPosts.length;

    await d.act(async () => {
      streamA.push({ type: 'route_remembered', forceLocal: true });
      streamA.push({ type: 'title', title: 'Moved Chat Title' });
      streamA.push({ type: 'delta', text: 'Reply' });
      streamA.finish();
    });
    await d.waitFor(() => world.projectChatPosts.some((p) => p.projectId === 'proj-1' && p.chats.some((c) => c.id === 'chat-a' && c.forceLocal === true && c.title === 'Moved Chat Title')), {
      what: 'route_remembered and title written to new project proj-1',
    });

    assert.equal(world.freeChatPosts.length, freePostsAfterMove, 'no late write went to the old free-chat list');
    assert.equal(h.workspace.chats.find((c) => c.id === 'chat-a')?.projectId, 'proj-1');
  });
});

test('pre-stream abort during upsertChat await settles streaming to false and allows Send', async () => {
  const world = createWorld();
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    await d.waitFor(() => h.workspace.loaded, { what: 'workspace loaded' });
    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');
    const streamingState = await d.ssr('/src/v2/data/streaming-state.ts');

    world.holdFreeChats();
    await d.act(async () => { void h.chat.send('Held in upsert'); });
    await d.waitFor(() => world.freeChatWaiters === 1, { what: 'upsertChat in flight' });
    assert.equal(h.chat.streaming, true);
    assert.equal(world.streams.has('chat-a'), false);

    // Abort pre-stream via pagehide while upsertChat is still awaiting, then release upsertChat.
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
    await d.act(async () => { world.releaseFreeChats(); });

    await d.waitFor(() => !h.chat.streaming && !streamsMod.isChatStreaming('chat-a') && !streamingState.anyChatStreaming(), {
      what: 'streaming settled to false after pre-stream abort in upsertChat',
    });
    assert.equal(h.chat.messages.at(-1)?.interrupted, true);

    // Simulate bfcache restore and verify Send works cleanly.
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pageshow')); });
    await d.act(async () => { void h.chat.send('After upsert abort'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'new stream started after pre-stream abort' });
    const streamA = world.streams.get('chat-a');
    await d.act(async () => {
      streamA.push({ type: 'delta', text: 'Recovered after upsert abort' });
      streamA.finish();
    });
    await d.waitFor(() => !h.chat.streaming && world.saves.some((s) => s.chatId === 'chat-a' && s.history.at(-1)?.content === 'Recovered after upsert abort'), {
      what: 'follow-up send after pre-stream upsert abort saved',
    });

    // Also verify Stop during upsertChat await settles immediately and lets a new Send run cleanly.
    world.holdFreeChats();
    await d.act(async () => { void h.chat.send('Stop in upsert'); });
    await d.waitFor(() => world.freeChatWaiters === 2, { what: 'second upsertChat in flight' });
    await d.act(async () => { h.chat.stop(); });
    assert.equal(h.chat.streaming, false);
    assert.equal(streamsMod.isChatStreaming('chat-a'), false);
    await d.act(async () => { void h.chat.send('After stop in upsert'); });
    await d.act(async () => { world.releaseFreeChats(); });
    await d.waitFor(() => world.streamList.length === 2, { what: 'stream after stop in upsert started' });
    const stream2 = world.streamList[1];
    await d.act(async () => {
      stream2.push({ type: 'delta', text: 'After stop worked' });
      stream2.finish();
    });
    await d.waitFor(() => !h.chat.streaming && world.saves.some((s) => s.chatId === 'chat-a' && s.history.at(-1)?.content === 'After stop worked'), {
      what: 'send after stop in upsert saved',
    });
  });
});

async function runB1SessionEventTest(eventName, waitForClearedScreen) {
  const world = createWorld();
  world.setIgnoreAbort(true);
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');
    const streamingState = await d.ssr('/src/v2/data/streaming-state.ts');
    const { SessionGate } = await d.ssr('/src/v2/data/session.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { useChat } = await d.ssr('/src/v2/data/use-chat.ts');
    streamsMod.resetChatStreams();
    streamingState.resetStreamingState();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    world.installStreamFetch(d);

    let chatRef;
    function Probe() {
      chatRef = useChat('chat-a', null, true, null);
      return d.React.createElement('div', { 'data-testid': 'probe-b1-event' }, chatRef.messages.at(-1)?.content ?? '');
    }
    await d.mount(d.React.createElement(SessionGate, {
      signIn: () => d.React.createElement('div', { 'data-testid': 'signed-out' }, 'Signed out'),
    }, d.React.createElement(WorkspaceProvider, null, d.React.createElement(Probe))));
    await d.waitFor(() => chatRef && !chatRef.loading && chatRef.messages.length > 0, { what: 'session + chat loaded' });

    await d.act(async () => { void chatRef.send('Private prompt'); });
    await d.waitFor(() => world.streams.has('chat-a'), { what: 'stream started' });
    const streamA = world.streams.get('chat-a');
    await d.act(async () => { streamA.push({ type: 'delta', text: 'Private answer ' }); });
    await d.waitFor(() => d.q('[data-testid="probe-b1-event"]')?.textContent === 'Private answer ');

    const savesBeforeClear = world.saves.length;
    const freePostsBeforeClear = world.freeChatPosts.length;

    await d.act(async () => {
      d.w.dispatchEvent(new d.w.Event(eventName));
    });
    await waitForClearedScreen(d);

    assert.equal(streamA.signal.aborted, true, `stream signal aborted on ${eventName}`);
    assert.equal(streamsMod.hasChatStream('chat-a'), false, `entry removed on ${eventName}`);
    assert.equal(streamsMod.getChatStreamSnapshot('chat-a'), null, `snapshot removed on ${eventName}`);
    assert.equal(streamingState.anyChatStreaming(), false, `streaming-state cleared on ${eventName}`);
    assert.equal(streamsMod.getGeneratedTitle('chat-a'), null, `auto-title map cleared on ${eventName}`);
    assert.equal((await d.ssr('/src/shared/safe-storage.ts')).safeSession.get('noevia:auto-titles'), null, `sessionStorage auto-titles cleared on ${eventName}`);

    await d.act(async () => {
      streamA.push({ type: 'delta', text: 'Late secret' });
      streamA.push({ type: 'title', title: 'Secret title' });
      streamA.finish();
    });
    await d.settle(80);
    assert.equal(world.saves.length, savesBeforeClear, `no saveChatHistory after ${eventName}`);
    assert.equal(world.freeChatPosts.length, freePostsBeforeClear, `no upsertChat after ${eventName}`);
    assert.equal(streamsMod.getChatStreamSnapshot('chat-a'), null);
    assert.equal(streamsMod.hasChatStream('chat-a'), false);
    assert.equal(streamingState.anyChatStreaming(), false);
  });
}

test('B1: dispatching noevia:unauthorized clears running streams and blocks post-clear saveChatHistory or upsertChat', async () => {
  await runB1SessionEventTest('noevia:unauthorized', (d) => d.waitFor(() => d.q('[data-testid="signed-out"]'), { what: 'signed out screen rendered' }));
});

test('B1: dispatching ACCOUNT_CHANGED_EVENT clears running streams and blocks post-clear saveChatHistory or upsertChat', async () => {
  let accountChangedEvent;
  await withDom(server, { hash: '#/chat/chat-a', handler: () => undefined }, async (d) => {
    accountChangedEvent = (await d.ssr('/src/shared/account-session.ts')).ACCOUNT_CHANGED_EVENT;
  });
  await runB1SessionEventTest(accountChangedEvent, (d) => d.waitFor(() => !d.q('[data-testid="probe-b1-event"]'), { what: 'signed-in tree unmounted on account change' }));
});

test('#4105: edit-and-re-run on turn 1 resets and regenerates the chat title (including after a server-generated title)', async () => {
  const promptA = 'What is the exact total cost across all rows in sample.csv?';
  const promptB = 'Which item in sample.csv has the highest quantity?';
  const world = createWorld(
    { 'chat-4105': { history: [], revision: null } },
    { freeChats: [] },
  );
  await withDom(server, { hash: '#/chat/chat-4105', handler: world.handler }, async (d) => {
    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');
    streamsMod.resetChatStreams();
    (await d.ssr('/src/v2/data/streaming-state.ts')).resetStreamingState();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    streamsMod.clearGeneratedTitle('chat-4105');
    world.installStreamFetch(d);
    const { WorkspaceProvider, useWorkspace } = await d.ssr('/src/v2/data/workspace.tsx');
    const { useChat } = await d.ssr('/src/v2/data/use-chat.ts');

    let chatRef;
    let wsRef;
    function Probe() {
      wsRef = useWorkspace();
      const row = wsRef.chats.find((c) => c.id === 'chat-4105') ?? null;
      chatRef = useChat('chat-4105', row, Boolean(row), row?.projectId ?? null);
      const title = row?.title ?? '';
      return d.React.createElement('div', { 'data-testid': 'probe-4105' }, title);
    }
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Probe)));
    await d.waitFor(() => chatRef && !chatRef.loading && wsRef.loaded, { what: 'chat loaded' });

    // Turn 1: send prompt A, receive answer + server-generated title.
    await d.act(async () => { void chatRef.send(promptA); });
    await d.waitFor(() => world.streamList.length === 1, { what: 'first stream started' });
    const s1 = world.streamList[0];
    await d.act(async () => {
      s1.push({ type: 'delta', text: 'The total cost is $12.50.' });
      s1.push({ type: 'done', model: 'm' });
      s1.push({ type: 'title', title: 'Sample CSV Total Cost' });
      s1.finish();
    });
    await d.waitFor(() => d.q('[data-testid="probe-4105"]')?.textContent === 'Sample CSV Total Cost', { what: 'generated title A adopted' });

    // Edit-and-re-run turn 1 with prompt B: title must immediately update from prompt A's title to prompt B,
    // and then adopt the regenerated server title for prompt B.
    const turn1Id = chatRef.messages.find((m) => m.role === 'user')?.id;
    assert.ok(turn1Id, 'turn 1 user message id present');
    await d.act(async () => { chatRef.editAndRerun(turn1Id, promptB); });
    await d.waitFor(() => world.streamList.length === 2, { what: 'edit-and-rerun stream started' });
    await d.waitFor(() => d.q('[data-testid="probe-4105"]')?.textContent === promptB, { what: 'title reset to prompt B' });

    const s2 = world.streamList[1];
    await d.act(async () => {
      s2.push({ type: 'delta', text: 'Apples have the highest quantity.' });
      s2.push({ type: 'done', model: 'm' });
      s2.push({ type: 'title', title: 'Highest Quantity Item' });
      s2.finish();
    });
    await d.waitFor(() => d.q('[data-testid="probe-4105"]')?.textContent === 'Highest Quantity Item', { what: 'regenerated title B adopted' });
  });
});

test('#3546: switched-away kept chat still adopts post-done title event and does not overwrite it on later sends', async () => {
  const promptA = 'QA 3546 switched-away prompt';
  const world = createWorld(
    { 'chat-3546-a': { history: [], revision: null }, 'chat-3546-b': { history: [], revision: null } },
    { freeChats: [{ id: 'chat-3546-b', title: 'Chat B', updatedAt: 50, createdAt: 50 }] },
  );
  await withDom(server, { hash: '#/chat/chat-3546-a', handler: world.handler }, async (d) => {
    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');
    streamsMod.resetChatStreams();
    (await d.ssr('/src/v2/data/streaming-state.ts')).resetStreamingState();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    streamsMod.clearGeneratedTitle('chat-3546-a');
    world.installStreamFetch(d);
    const { WorkspaceProvider, useWorkspace } = await d.ssr('/src/v2/data/workspace.tsx');
    const { useChat } = await d.ssr('/src/v2/data/use-chat.ts');

    let chatRef;
    let wsRef;
    let setActiveId;
    function ChatView({ chatId }) {
      wsRef = useWorkspace();
      const row = wsRef.chats.find((c) => c.id === chatId) ?? null;
      chatRef = useChat(chatId, row, Boolean(row), row?.projectId ?? null);
      return d.React.createElement('div', { 'data-testid': 'active-chat' }, chatId);
    }
    function Shell() {
      const [active, setActive] = d.React.useState('chat-3546-a');
      setActiveId = setActive;
      wsRef = useWorkspace();
      const titleA = wsRef.chats.find((c) => c.id === 'chat-3546-a')?.title ?? '';
      return d.React.createElement(
        'div',
        null,
        d.React.createElement('div', { 'data-testid': 'title-a' }, titleA),
        d.React.createElement(ChatView, { key: active, chatId: active }),
      );
    }
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Shell)));
    await d.waitFor(() => chatRef && !chatRef.loading && wsRef.loaded, { what: 'chat A loaded' });

    // Send in chat A (server marks turn kept), then switch away to chat B so viewers(chat-3546-a) == 0.
    await d.act(async () => { void chatRef.send(promptA); });
    await d.waitFor(() => world.streamList.length === 1, { what: 'stream A started' });
    const sA = world.streamList[0];
    await d.act(async () => {
      sA.push({ type: 'detach', kept: true });
      sA.push({ type: 'delta', text: 'Answer for A.' });
    });
    await d.act(async () => { setActiveId('chat-3546-b'); });
    await d.waitFor(() => d.q('[data-testid="active-chat"]')?.textContent === 'chat-3546-b', { what: 'switched to chat B' });

    // Server sends done, then title (as contract §1.3 requires).
    await d.act(async () => { sA.push({ type: 'done', model: 'm' }); });
    await d.settle(20);
    await d.act(async () => {
      sA.push({ type: 'title', chatId: 'chat-3546-a', title: 'QA Background Title' });
      sA.finish();
    });
    await d.waitFor(
      () => d.q('[data-testid="title-a"]')?.textContent === 'QA Background Title',
      { what: 'post-done title adopted while switched away' },
    );
    const savedA = world.freeChatPosts.at(-1)?.chats?.find((c) => c.id === 'chat-3546-a');
    assert.equal(savedA?.title, 'QA Background Title', 'workspace freeChats post carries generated title');
  });
});

test('#3546: project chat starting with New task placeholder adopts generated title while free chat New task does not', async () => {
  const prompt = 'QA 3546 project prompt';
  const world = createWorld(
    { 'p-chat-1': { history: [], revision: null }, 'f-chat-1': { history: [], revision: null } },
    {
      freeChats: [{ id: 'f-chat-1', title: 'New task', updatedAt: 10, createdAt: 10 }],
      projects: [{ id: 'proj-3546', name: 'QA Project', chats: [{ id: 'p-chat-1', title: 'New task', updatedAt: 10, createdAt: 10 }] }],
    },
  );
  await withDom(server, { hash: '#/chat/p-chat-1', handler: world.handler }, async (d) => {
    const streamsMod = await d.ssr('/src/v2/data/chat-streams.ts');
    streamsMod.resetChatStreams();
    (await d.ssr('/src/v2/data/streaming-state.ts')).resetStreamingState();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    world.installStreamFetch(d);
    const { WorkspaceProvider, useWorkspace } = await d.ssr('/src/v2/data/workspace.tsx');
    const { useChat } = await d.ssr('/src/v2/data/use-chat.ts');

    let chatRef;
    let wsRef;
    function Probe({ chatId }) {
      wsRef = useWorkspace();
      const row = wsRef.chats.find((c) => c.id === chatId) ?? null;
      chatRef = useChat(chatId, row, Boolean(row), row?.projectId ?? null);
      return d.React.createElement('div', { 'data-testid': 'probe-title' }, row?.title ?? '');
    }
    // 1. Project chat with "New task" placeholder must adopt generated title.
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Probe, { chatId: 'p-chat-1' })));
    await d.waitFor(() => chatRef && !chatRef.loading && wsRef.loaded, { what: 'project chat loaded' });
    await d.act(async () => { void chatRef.send(prompt); });
    await d.waitFor(() => world.streamList.length === 1, { what: 'project stream started' });
    const sp = world.streamList[0];
    await d.act(async () => {
      sp.push({ type: 'delta', text: 'Project answer.' });
      sp.push({ type: 'done', model: 'm' });
      sp.push({ type: 'title', chatId: 'p-chat-1', title: 'QA Project Title' });
      sp.finish();
    });
    await d.waitFor(() => d.q('[data-testid="probe-title"]')?.textContent === 'QA Project Title', { what: 'project chat title adopted' });

    // 2. Free chat manually named "New task" (f-chat-1) must NOT be overwritten by first send or generated title.
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Probe, { chatId: 'f-chat-1' })));
    await d.waitFor(() => chatRef && !chatRef.loading && wsRef.loaded && d.q('[data-testid="probe-title"]')?.textContent === 'New task', { what: 'free chat f-chat-1 loaded' });
    await d.act(async () => { void chatRef.send(prompt); });
    await d.waitFor(() => world.streamList.length === 2, { what: 'free chat stream started' });
    const sf = world.streamList[1];
    await d.act(async () => {
      sf.push({ type: 'delta', text: 'Free answer.' });
      sf.push({ type: 'done', model: 'm' });
      sf.push({ type: 'title', chatId: 'f-chat-1', title: 'QA Overwrite Attempt' });
      sf.finish();
    });
    await d.settle(40);
    assert.equal(d.q('[data-testid="probe-title"]')?.textContent, 'New task', 'free chat named New task must not be overwritten');
    const savedFree = world.freeChatPosts.at(-1)?.chats?.find((c) => c.id === 'f-chat-1');
    assert.equal(savedFree?.title, 'New task', 'freeChats post must preserve New task on free chat');

    // 3. Also verify startChatStream adopts generated title when row is absent and upsert meta is undefined.
    const upserted = [];
    const sRes = streamsMod.startChatStream({
      chatId: 'brand-new-3546',
      home: 'proj-3546',
      text: prompt,
      prior: [],
      fallbackMessages: [],
      initialRevision: null,
      initialSaveQueue: Promise.resolve(),
      getLatestInitialRevision: () => null,
      modelChoice: null,
      getChat: () => null,
      patchChat: async () => {},
      upsertChat: async (_home, _id, make) => { upserted.push(make(undefined)); },
    });
    await d.waitFor(() => world.streamList.length === 3, { what: 'brand-new stream started' });
    const sn = world.streamList[2];
    await d.act(async () => {
      sn.push({ type: 'delta', text: 'Answer.' });
      sn.push({ type: 'done', model: 'm' });
      sn.push({ type: 'title', chatId: 'brand-new-3546', title: 'QA Unlisted Title' });
      sn.finish();
    });
    await sRes;
    assert.equal(upserted.at(-1)?.title, 'QA Unlisted Title', 'missing meta on title event must adopt generated title');
  });
});

test('#4581: a tab that has sent nothing since it loaded the chat switches an answer: what is archived by now does not come back', async () => {
  const question = { role: 'user', content: 'Q2', answers: [{ content: 'first' }, { content: 'second' }], answer: 1 };
  const stored = [{ role: 'user', content: 'Q1' }, { role: 'assistant', content: 'A1' }, question, { role: 'assistant', content: 'second' }];
  const world = createWorld({ 'chat-a': { history: stored, revision: 'r1' } });
  await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
    const h = await setupHarness(d, world);
    const reads = world.historyGets.length;
    // Another device wrote on, and the first two messages were archived.
    world.chats['chat-a'] = { history: [...stored.slice(2), { role: 'user', content: 'Elsewhere', at: 9 }], revision: 'r2', archived: 2 };
    await d.act(async () => { h.chat.chooseAnswer(h.chat.messages[2].id, 0); });
    await d.waitFor(() => world.saves.length === 1, { what: 'the merged save' });
    assert.deepEqual(world.saves[0].history.map((m) => m.content), ['Q2', 'first', 'Elsewhere']);
    assert.deepEqual(world.saves[0].history[0].answers.map((v) => v.content), ['first', 'second']);
    assert.equal(world.historyGets.length, reads + 1, 'asked once whether there is an archive');
  });
});

test('#4638: a second switch of a version, or a message, right after a first one keeps what another device wrote', async () => {
  const question = { role: 'user', content: 'Q', answers: [{ content: 'first' }, { content: 'second' }], answer: 1 };
  const stored = [question, { role: 'assistant', content: 'second' }];
  const elsewhere = { role: 'user', content: 'Elsewhere', at: 9 };
  for (const [what, then, saves, end] of [
    ['a second switch', (h) => h.chat.chooseAnswer(h.chat.messages[0].id, 1), 2, ['Q', 'second', 'Elsewhere']],
    ['a message', (h) => { void h.chat.send('Mine'); }, 2, ['Q', 'first', 'Elsewhere', 'Mine']],
  ]) {
    const world = createWorld({ 'chat-a': { history: stored, revision: 'r1' } });
    await withDom(server, { hash: '#/chat/chat-a', handler: world.handler }, async (d) => {
      const h = await setupHarness(d, world);
      world.chats['chat-a'] = { history: [...stored, elsewhere], revision: 'r2' };
      await d.act(async () => { h.chat.chooseAnswer(h.chat.messages[0].id, 0); then(h); });
      await d.waitFor(() => world.saves.length >= saves, { what: `${what}: both saves` });
      await d.settle(40);
      assert.deepEqual(world.chats['chat-a'].history.map((m) => m.content), end, `${what}: stored`);
      assert.deepEqual(h.chat.messages.map((m) => m.content).filter(Boolean), end, `${what}: on screen`);
      assert.deepEqual(world.chats['chat-a'].history[0].answers.map((v) => v.content), ['first', 'second'], `${what}: both answers can still be chosen`);
    });
  }
});
