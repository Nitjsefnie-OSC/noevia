'use strict';
// Tests for post-stop 429 busy retry on sign-in models (Claude, ChatGPT, Gemini):
// - Pure classification and backoff schedule (0.3, 0.6, 1, 2, 3 s..., 15 s cap)
// - Real Chat.tsx + chat-streams.ts + use-steer-queue.ts + QueueStrip.tsx flows:
//   * Steer / Send now / quick Send next wait out HTTP 429 { code: 'busy' } and SSE busy sentences
//   * Zero error cards, zero duplicate user turns, zero history saves before acceptance
//   * Queue order preserved (Steer before queued items; queued items stay FIFO)
//   * Remove (take back) and Stop waiting cancel timers and send nothing further
//   * Reload during wait restores Queue paused with words intact
//   * Persistent 429 busy past 15 s pauses queue with words intact
//   * Non-busy errors (rate limit, 5xx, network error, broken stream), no own stop, and Home model NEVER auto-retry
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const enc = new TextEncoder();
const sseText = (...evs) => evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join('');
function liveStream() {
  let ctl;
  let closed = false;
  const body = new ReadableStream({
    start(c) { ctl = c; },
    cancel() { closed = true; },
  });
  return {
    response: () => new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } }),
    push: (ev) => { if (!closed) try { ctl.enqueue(enc.encode(sseText(ev))); } catch {} },
    abort: () => { if (!closed) { closed = true; try { ctl.error(Object.assign(new Error('aborted'), { name: 'AbortError' })); } catch {} } },
    end: () => { if (!closed) { closed = true; try { ctl.close(); } catch {} } },
  };
}

function wireBrowserAbort(getLastStream, onAbort) {
  const origFetch = global.fetch;
  global.fetch = (input, init = {}) => {
    const p = origFetch(input, init);
    if (String(input).endsWith('/api/chat') && init.signal) {
      const fire = () => { onAbort?.(); getLastStream()?.abort?.(); };
      if (init.signal.aborted) fire();
      else init.signal.addEventListener('abort', fire, { once: true });
    }
    return p;
  };
  return () => { global.fetch = origFetch; };
}

const CHAT_ID = 'c_busy_1';

function makeWorld({ chatId = CHAT_ID, modelMeta = { routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' }, onChat } = {}) {
  const streams = [];
  const posts = [];
  const historySaves = [];
  const savedHistory = [
    { role: 'user', content: 'Initial question' },
    { role: 'assistant', content: 'Initial answer.' },
  ];

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { steerQueue: true, perChatModel: true } };
    if (rel === '/api/workspace') return {
      projects: [],
      freeChats: [{ id: chatId, title: 'Sign-in chat', updatedAt: 3, createdAt: 1, ...modelMeta }],
    };
    const histMatch = /^\/api\/chats\/([^/]+)\/history$/.exec(rel);
    if (histMatch) {
      if (method === 'GET') return { history: savedHistory, revision: 'r1' };
      if (method === 'POST') {
        historySaves.push(body?.history ?? []);
        return { ok: true, revision: `r${historySaves.length + 1}` };
      }
    }
    if (rel === '/api/models/installed') return [{ name: 'Synthetic-35B', sizeGB: 20, loaded: true, labels: [], maxContext: 32768, suggested: true, chatCapable: true, servable: true }];
    if (rel === '/api/auto-roles') return { configured: true, roles: {}, machineModels: [] };
    if (rel === '/api/providers') return { providers: [{ id: 'claude-cli', kind: 'claude-cli', label: 'Claude', external: true, enabled: true, chatSource: 'cli:claude-cli', models: ['claude-sonnet-4-6'] }] };
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context')) return { project: null };
    if (rel === '/api/chat/stop' && method === 'POST') {
      const s = streams[streams.length - 1];
      if (s) s.end();
      return { stopped: true };
    }
    if (rel === '/api/chat' && method === 'POST') {
      posts.push({ message: body.message, source: body.source, model: body.model, at: Date.now() });
      const custom = onChat?.(body, posts.length, liveStream);
      if (custom) {
        if (custom.stream) streams.push(custom.stream);
        return custom.response ?? custom;
      }
      const s = liveStream();
      streams.push(s);
      s.push({ type: 'detach', kept: false });
      return s.response();
    }
    return undefined;
  };

  return { handler, streams, posts, historySaves };
}

async function mountChat(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/v2/data/use-steer-queue.ts')).resetSteerQueueState();
  (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(120);
}

async function startFirstStream(d, w) {
  await d.setValue(d.q('textarea[aria-label="Message"]'), 'First sign-in prompt');
  await d.click(d.q('button[aria-label="Send"]'));
  await d.settle(40);
  w.streams[0].push({ type: 'delta', text: 'Streaming from Claude...' });
  await d.settle(40);
}

test('signin-busy-retry: classifies only runner busy refusals and caps backoff at 15 s', async () => {
  await withDom(server, { hash: '#/chat' }, async (d) => {
    const h = await d.ssr('/src/v2/lib/signin-busy-retry.ts');
    assert.deepEqual([...h.SIGN_IN_BUSY_DELAYS_MS], [300, 600, 1000, 2000, 3000, 3000, 3000, 2100]);
    assert.equal(h.SIGN_IN_BUSY_DELAYS_MS.reduce((a, b) => a + b, 0), 15_000);
    assert.equal(h.nextBusyDelayMs(0, 0), 300);
    assert.equal(h.nextBusyDelayMs(1, 300), 600);
    assert.equal(h.nextBusyDelayMs(2, 900), 1000);
    assert.equal(h.nextBusyDelayMs(3, 1900), 2000);
    assert.equal(h.nextBusyDelayMs(4, 3900), 3000);
    assert.equal(h.nextBusyDelayMs(7, 14_500), 500);
    assert.equal(h.nextBusyDelayMs(0, 15_000), null);
    assert.equal(h.nextBusyDelayMs(8, 100), null);

    // Allowed busy refusals
    assert.equal(h.isSignInBusyError(Object.assign(new Error('Busy, try again in a moment.'), { code: 'busy' })), true);
    assert.equal(h.isSignInBusyError(Object.assign(new Error('The server is busy. Try again in a moment.'), { code: 'busy' })), true);
    assert.equal(h.isSignInBusyError(new Error('Claude is busy with another turn. Try again in a moment.')), true);
    assert.equal(h.isSignInBusyError(new Error('ChatGPT is busy with another turn. Try again in a moment.')), true);
    assert.equal(h.isSignInBusyError(new Error('Gemini is busy with another turn. Try again in a moment.')), true);

    // Rejected: provider rate limits, other codes, other account/tab, network/5xx/stream cut, abort
    for (const bad of [
      Object.assign(new Error("Claude has reached your plan's usage limit. Try again later."), { code: 'sign_in_limit' }),
      Object.assign(new Error('Claude turned this message down for now.'), { code: 'sign_in_turned_down' }),
      Object.assign(new Error('Too many requests'), { code: 'rate_limit' }),
      Object.assign(new Error('Rate limited'), { code: 'busy' }),
      Object.assign(new Error('Usage limit reached'), { code: 'busy' }),
      Object.assign(new Error('Quota exceeded'), { code: 'busy' }),
      Object.assign(new Error('Busy with another account turn.'), { code: 'busy' }),
      Object.assign(new Error('Busy with another tab.'), { code: 'busy' }),
      Object.assign(new Error('Engine busy'), { code: 'engine_busy' }),
      Object.assign(new Error('Gate busy'), { code: 'gate_busy' }),
      Object.assign(new Error('Not signed in'), { code: 'not_signed_in' }),
      Object.assign(new Error('aborted'), { name: 'AbortError' }),
      new TypeError('Failed to fetch'),
      new Error('Chat request failed (500). Please check the connection.'),
      new Error('Chat request failed (502). Please check the connection.'),
      new Error('Chat request failed (503). Please check the connection.'),
      new Error('The model connection ended before the answer completed.'),
      new Error('The Claude turn was interrupted.'),
    ]) {
      assert.equal(h.isSignInBusyError(bad), false, `must reject: ${bad.message} (${bad.code ?? bad.name})`);
    }

    // Own-stop gating and source check
    const now = 50_000;
    assert.equal(h.canRetryBusyAfterStop(undefined, now, 'cli:claude-cli'), false);
    assert.equal(h.canRetryBusyAfterStop(now - 15_000, now, 'cli:claude-cli'), false);
    assert.equal(h.canRetryBusyAfterStop(now - 500, now, 'local'), false);
    assert.equal(h.canRetryBusyAfterStop(now - 500, now, 'provider:openai'), false);
    assert.equal(h.canRetryBusyAfterStop(now - 500, now, 'cli:claude-cli'), true);
    assert.equal(h.canRetryBusyAfterStop(now - 500, now, 'cli:codex-cli'), true);
    assert.equal(h.canRetryBusyAfterStop(now - 500, now, 'cli:gemini-cli'), true);
    assert.equal(h.canRetryBusyAfterStop(now - 500, now, undefined), false);
    assert.equal(h.canRetryBusyAfterStop(now - 500, now, null), false);
    assert.equal(h.canRetryBusyAfterStop(now - 500, now, ''), false);
  });
});

test('Chat.tsx: Steer waits out 429 busy (HTTP JSON), keeps words visible & stored, sends once with no error card', async () => {
  let steerCalls = 0;
  const w = makeWorld({
    onChat: (body, _n, makeStream) => {
      if (body.message !== 'Steer after stop') return null;
      steerCalls += 1;
      if (steerCalls <= 2) return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      const s = makeStream();
      s.push({ type: 'detach', kept: false });
      s.push({ type: 'delta', text: 'Steer succeeded.' });
      s.push({ type: 'done' });
      s.end();
      return { stream: s, response: s.response() };
    },
  });
  await withDom(server, { hash: `#/chat/${CHAT_ID}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w);
    const savesBefore = w.historySaves.length;
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Steer after stop');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(80);

    // Waiting in queue strip with plain line, Stop waiting button, persisted in sessionStorage, no extra history save!
    const strip = d.q('[data-queue-strip="true"]');
    assert.ok(strip, 'queue strip must show waiting message');
    assert.equal(strip.getAttribute('data-queue-waiting'), 'busy');
    assert.match(strip.textContent || '', /Steer after stop/);
    assert.match(strip.textContent || '', /Waiting for the stopped reply to clear/);
    assert.equal(d.qa('[data-queue-strip="true"] button').some((b) => (b.textContent || '').includes('Stop waiting')), true);
    assert.equal(d.q('button[aria-label="Send queued message 1 now"]'), null, 'send now arrow must be hidden while head item waits');
    assert.ok(d.w.sessionStorage.getItem(`noevia:steer-queue:${CHAT_ID}`)?.includes('Steer after stop'), 'waiting words must survive reload');
    assert.equal(w.historySaves.filter((h) => h.some((m) => m.content === 'Steer after stop')).length, 0, 'unaccepted 429 must not write user message to history');

    await d.waitFor(() => steerCalls === 3, { timeout: 5000, what: '3rd steer attempt after 300+600 ms' });
    await d.settle(100);
    assert.equal(steerCalls, 3, 'must send once accepted and never again');
    assert.equal(d.qa('[data-queue-item]').length, 0, 'queue strip clears after acceptance');
    assert.equal(d.qa('[data-role="user"]').filter((el) => (el.textContent || '').includes('Steer after stop')).length, 1, 'exactly one user message in transcript');
    assert.match(d.text(), /Steer succeeded\./);
    assert.doesNotMatch(d.text(), /Busy, try again/);
    assert.ok(w.historySaves.length > savesBefore);
  });
});

test('Chat.tsx: Steer waits out real cli-turn-client SSE busy error after detach:false', async () => {
  let steerCalls = 0;
  const w = makeWorld({
    chatId: 'c_busy_sse',
    onChat: (body, _n, makeStream) => {
      if (body.message !== 'Steer SSE busy') return null;
      steerCalls += 1;
      const s = makeStream();
      s.push({ type: 'detach', kept: false });
      if (steerCalls === 1) {
        s.push({ type: 'error', text: 'Claude is busy with another turn. Try again in a moment.' });
        s.end();
        return { stream: s, response: s.response() };
      }
      s.push({ type: 'delta', text: 'SSE retry worked.' });
      s.push({ type: 'done' });
      s.end();
      return { stream: s, response: s.response() };
    },
  });
  await withDom(server, { hash: '#/chat/c_busy_sse', handler: w.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Steer SSE busy');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(60);
    assert.equal(d.q('[data-queue-strip="true"]')?.getAttribute('data-queue-waiting'), 'busy');

    await d.waitFor(() => steerCalls === 2, { timeout: 3000, what: 'SSE busy retry' });
    await d.settle(100);
    assert.equal(steerCalls, 2);
    assert.match(d.text(), /SSE retry worked\./);
    assert.equal(d.qa('[data-queue-item]').length, 0);
  });
});

test('Chat.tsx: queue order preserved when Steer hits 429 busy ahead of queued items', async () => {
  let steerCalls = 0;
  const w = makeWorld({
    chatId: 'c_busy_order',
    onChat: (body, _n, makeStream) => {
      if (body.message === 'First sign-in prompt') return null;
      if (body.message === 'Steer S') {
        steerCalls += 1;
        if (steerCalls === 1) return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      }
      const s = makeStream();
      s.push({ type: 'detach', kept: false });
      s.push({ type: 'delta', text: `Reply to ${body.message}` });
      s.push({ type: 'done' });
      s.end();
      return { stream: s, response: s.response() };
    },
  });
  await withDom(server, { hash: '#/chat/c_busy_order', handler: w.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w);
    for (const q of ['Q1', 'Q2']) {
      await d.setValue(d.q('textarea[aria-label="Message"]'), q);
      await d.click(d.q('button[aria-label="Queue message"]'));
      await d.settle(30);
    }
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Steer S');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(60);

    const waitingTexts = d.qa('[data-queue-item]').map((el) => el.textContent || '');
    assert.equal(waitingTexts.length, 3);
    assert.match(waitingTexts[0], /Steer S/);
    assert.match(waitingTexts[1], /Q1/);
    assert.match(waitingTexts[2], /Q2/);
    assert.equal(d.q('button[aria-label="Send queued message 1 now"]'), null, 'send now arrow must be hidden on waiting head item 1');
    assert.ok(d.q('button[aria-label="Send queued message 2 now"]'), 'send now arrow remains available on queued item 2');

    await d.waitFor(() => d.qa('[data-queue-item]').length === 0, { timeout: 5000, what: 'all 3 items sent' });
    await d.settle(100);
    const sentMsgs = w.posts.map((p) => p.message).slice(1);
    assert.deepEqual(sentMsgs, ['Steer S', 'Steer S', 'Q1', 'Q2']);
  });
});

test('Chat.tsx: Send now and quick Send next wait out 429 busy', async () => {
  let q2Calls = 0;
  const w = makeWorld({
    chatId: 'c_busy_promote',
    onChat: (body, _n, makeStream) => {
      if (body.message === 'First sign-in prompt') return null;
      if (body.message === 'Q2') {
        q2Calls += 1;
        if (q2Calls === 1) return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      }
      const s = makeStream();
      s.push({ type: 'detach', kept: false });
      s.push({ type: 'delta', text: `Done ${body.message}` });
      s.push({ type: 'done' });
      s.end();
      return { stream: s, response: s.response() };
    },
  });
  await withDom(server, { hash: '#/chat/c_busy_promote', handler: w.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Q1');
    await d.click(d.q('button[aria-label="Queue message"]'));
    await d.settle(30);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Q2');
    await d.click(d.q('button[aria-label="Queue message"]'));
    await d.settle(30);

    await d.click(d.q('button[aria-label="Send queued message 2 now"]'));
    await d.settle(60);
    assert.equal(d.q('[data-queue-strip="true"]')?.getAttribute('data-queue-waiting'), 'busy');

    await d.waitFor(() => d.qa('[data-queue-item]').length === 0, { timeout: 5000, what: 'Q2 then Q1 sent' });
    assert.deepEqual(w.posts.map((p) => p.message).slice(1), ['Q2', 'Q2', 'Q1']);
  });
});

test('Chat.tsx: Stop waiting and Remove cancel the retry timer without sending again', async () => {
  let calls = 0;
  const w = makeWorld({
    chatId: 'c_busy_cancel',
    onChat: (body) => {
      if (body.message === 'Cancel me') {
        calls += 1;
        return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      }
      return null;
    },
  });
  await withDom(server, { hash: '#/chat/c_busy_cancel', handler: w.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Cancel me');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(60);
    assert.equal(calls, 1);

    const stopBtn = d.qa('[data-queue-strip="true"] button').find((b) => (b.textContent || '').includes('Stop waiting'));
    assert.ok(stopBtn, 'Stop waiting button must be visible');
    await d.click(stopBtn);
    await d.settle(500);
    assert.equal(calls, 1, 'Stop waiting must prevent retries');
    assert.match(d.q('[data-queue-strip="true"]').textContent || '', /Queue paused \(1\)/);
    assert.match(d.q('[data-queue-strip="true"]').textContent || '', /Cancel me/);

    // Remove while paused clears cleanly
    await d.click(d.q('button[aria-label="Remove queued message 1"]'));
    await d.settle(40);
    assert.equal(d.qa('[data-queue-item]').length, 0);
  });

  // Also test Remove directly DURING active wait
  let remCalls = 0;
  const w2 = makeWorld({
    chatId: 'c_busy_rm',
    onChat: (body) => {
      if (body.message === 'Remove mid wait') {
        remCalls += 1;
        return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      }
      return null;
    },
  });
  await withDom(server, { hash: '#/chat/c_busy_rm', handler: w2.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w2);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Remove mid wait');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(60);
    assert.equal(remCalls, 1);
    await d.click(d.q('button[aria-label="Remove queued message 1"]'));
    await d.settle(500);
    assert.equal(remCalls, 1, 'Removing waiting item must cancel timer');
    assert.equal(d.qa('[data-queue-item]').length, 0);
  });

  // Removing waiting head while another item Q1 sits behind it must clear busyWaiting immediately and keep Q1 paused
  let remQCalls = 0;
  const w3 = makeWorld({
    chatId: 'c_busy_rm_head',
    onChat: (body) => {
      if (body.message === 'Remove head' || body.message === 'Keep Q1 paused') {
        remQCalls += 1;
        return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      }
      return null;
    },
  });
  await withDom(server, { hash: '#/chat/c_busy_rm_head', handler: w3.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w3);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Keep Q1 paused');
    await d.click(d.q('button[aria-label="Queue message"]'));
    await d.settle(30);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Remove head');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(60);
    assert.equal(d.q('[data-queue-strip="true"]')?.getAttribute('data-queue-waiting'), 'busy');
    await d.click(d.q('button[aria-label="Remove queued message 1"]'));
    await d.settle(40);
    assert.equal(d.q('[data-queue-strip="true"]')?.getAttribute('data-queue-waiting'), null, 'busyWaiting must clear immediately when waiting head is removed');
    assert.match(d.q('[data-queue-strip="true"]').textContent || '', /Queue paused \(1\)/);
    assert.match(d.q('[data-queue-strip="true"]').textContent || '', /Keep Q1 paused/);
    await d.settle(450);
    assert.equal(remQCalls, 1, 'Q1 must not auto-send after waiting head is removed');
  });
});

test('Chat.tsx: reload during busy wait restores Queue paused with words intact and no auto-send', async () => {
  const w = makeWorld({
    chatId: 'c_busy_reload',
    onChat: (body) => (body.message === 'Survive reload' ? { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) } : null),
  });
  await withDom(server, { hash: '#/chat/c_busy_reload', handler: w.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Survive reload');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(60);
    assert.ok(d.w.sessionStorage.getItem('noevia:steer-queue:c_busy_reload')?.includes('Survive reload'));

    // Simulate reload: drop in-memory state, keep sessionStorage, remount
    (await d.ssr('/src/v2/data/use-steer-queue.ts')).forgetSteerQueueMemory();
    (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.settle(150);

    const strip = d.q('[data-queue-strip="true"]');
    assert.ok(strip);
    assert.match(strip.textContent || '', /Queue paused \(1\)/);
    assert.match(strip.textContent || '', /Survive reload/);
    assert.equal(w.posts.filter((p) => p.message === 'Survive reload').length, 1, 'must not auto-send after reload');
  });
});

test('Chat.tsx: after 15 s of persistent 429 busy, queue pauses with words kept', async () => {
  let calls = 0;
  const origDateNow = Date.now;
  const origSetTimeout = global.setTimeout;
  const origClearTimeout = global.clearTimeout;
  let fakeNow = origDateNow();
  const realStart = fakeNow;
  const pending = new Set();
  const w = makeWorld({
    chatId: 'c_busy_timeout',
    onChat: (body) => {
      if (body.message === 'Forever busy') {
        calls += 1;
        return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      }
      return null;
    },
  });
  await withDom(server, { hash: '#/chat/c_busy_timeout', handler: w.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w);
    // Speed up only the 300-3000 ms busy retry timers while advancing virtual Date.now()
    Date.now = () => fakeNow;
    global.setTimeout = (fn, ms, ...args) => {
      if (ms >= 300 && ms <= 3000) {
        const id = origSetTimeout(() => {
          pending.delete(id);
          fakeNow += ms;
          fn(...args);
        }, 5);
        pending.add(id);
        return id;
      }
      return origSetTimeout(fn, ms, ...args);
    };
    global.clearTimeout = (id) => { pending.delete(id); return origClearTimeout(id); };
    try {
      await d.setValue(d.q('textarea[aria-label="Message"]'), 'Forever busy');
      await d.click(d.q('button[aria-label="Stop and send now"]'));
      await d.waitFor(() => (d.q('[data-queue-strip="true"]')?.textContent || '').includes('Queue paused (1)'), { timeout: 5000, what: 'Queue paused after 15 s budget' });
      const stripText = d.q('[data-queue-strip="true"]').textContent || '';
      assert.match(stripText, /Forever busy/);
      assert.match(stripText, /Still busy after waiting/);
      assert.ok(calls >= 8 && calls <= 10, `expected bounded retries over 15 s, got ${calls}`);
      assert.ok(fakeNow - realStart >= 14_500 && fakeNow - realStart <= 16_000, `elapsed ${fakeNow - realStart} ms`);
    } finally {
      for (const id of pending) origClearTimeout(id);
      Date.now = origDateNow;
      global.setTimeout = origSetTimeout;
      global.clearTimeout = origClearTimeout;
    }
  });
});

for (const [label, makeFail] of [
  ['provider usage limit', (s) => { s.push({ type: 'error', code: 'sign_in_limit', account: 'Claude', text: 'Limit reached.' }); s.end(); return { stream: s, response: s.response() }; }],
  ['HTTP 500', () => ({ response: json({ error: 'Server failed.' }, 500) })],
  ['network error', () => ({ response: Promise.reject(new TypeError('Failed to fetch')) })],
  ['broken stream', (s) => { s.end(); return { stream: s, response: s.response() }; }],
]) {
  test(`Chat.tsx: ${label} after own stop is NOT retried automatically`, async () => {
    let calls = 0;
    const cid = `c_nb_${label.replace(/[^a-z0-9]/gi, '_').slice(0, 10)}`;
    const w = makeWorld({
      chatId: cid,
      onChat: (body, _n, makeStream) => {
        if (body.message !== 'No retry msg') return null;
        calls += 1;
        return makeFail(makeStream());
      },
    });
    await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
      await mountChat(d);
      await startFirstStream(d, w);
      await d.setValue(d.q('textarea[aria-label="Message"]'), 'No retry msg');
      await d.click(d.q('button[aria-label="Stop and send now"]'));
      await d.settle(600);
      assert.equal(calls, 1, `${label} must never be retried automatically`);
      assert.equal(d.q('[data-queue-strip="true"]')?.getAttribute('data-queue-waiting') ?? null, null);
    });
  });
}

test('Chat.tsx: 429 busy WITHOUT an own stop (e.g. another tab) is NOT retried automatically', async () => {
  let calls = 0;
  const w = makeWorld({
    chatId: 'c_busy_nostop',
    onChat: (body) => {
      if (body.message === 'Direct send') {
        calls += 1;
        return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      }
      return null;
    },
  });
  await withDom(server, { hash: '#/chat/c_busy_nostop', handler: w.handler }, async (d) => {
    await mountChat(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Direct send');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(600);
    assert.equal(calls, 1, '429 busy without an own stop must not auto-retry');
    assert.equal(d.q('[data-queue-strip="true"]'), null);
  });
});

test('Chat.tsx: Home model (local) engine_busy after stop is NOT retried automatically', async () => {
  let calls = 0;
  const w = makeWorld({
    chatId: 'c_busy_home',
    modelMeta: { routing: 'manual', source: 'local', model: 'Synthetic-35B' },
    onChat: (body) => {
      if (body.message === 'Home steer') {
        calls += 1;
        return { response: json({ error: 'Engine busy.', code: 'engine_busy' }, 429) };
      }
      return null;
    },
  });
  await withDom(server, { hash: '#/chat/c_busy_home', handler: w.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Home steer');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(600);
    assert.equal(calls, 1, 'Home model must remain unchanged and not auto-retry');
  });
});

test('Review #4892 Finding 1: accepted kept:false sign-in steer never writes a stale keptTurn (Stop stays clean)', async () => {
  const cid = 'c_r4892_f1';
  const w = makeWorld({
    chatId: cid,
    onChat: (body, _n, makeStream) => {
      if (body.message !== 'Steer kept false') return null;
      const s = makeStream();
      s.push({ type: 'detach', kept: false });
      s.push({ type: 'delta', text: 'Streaming reply...' });
      return { stream: s, response: s.response() };
    },
  });
  await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
    const { isKeptTurnPending } = await d.ssr('/src/v2/data/chat-streams.ts');
    await mountChat(d);
    await startFirstStream(d, w);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Steer kept false');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(120);

    assert.equal(isKeptTurnPending(cid), false, 'accepted kept:false turn must never leave keptTurn pending');
    assert.equal(d.w.sessionStorage.getItem(`noevia:kept-turn:${cid}`), null, 'sessionStorage kept-turn must stay clear');

    // Stopping mid-stream must NOT lock the chat in kept-turn polling
    await d.click(d.q('button[aria-label="Stop generating"]'));
    await d.settle(80);
    assert.equal(isKeptTurnPending(cid), false, 'stopping accepted kept:false turn must leave keptTurn clear');
    assert.ok(d.q('button[aria-label="Send"]'), 'Send button must return immediately, not stay stuck streaming');
  });
});

test('Review #4892 Finding 2: Remove during in-flight retry aborts fetch and never sends removed text', async () => {
  const cid = 'c_r4892_f2';
  let attempt = 0;
  let retryAborted = false;
  let releaseRetry;
  const w = makeWorld({
    chatId: cid,
    onChat: (body, _n, makeStream) => {
      if (body.message !== 'Abort me in flight') return null;
      attempt += 1;
      if (attempt === 1) return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      return {
        response: new Promise((resolve) => {
          releaseRetry = (ok) => {
            if (!ok) { retryAborted = true; resolve(Promise.reject(Object.assign(new Error('aborted'), { name: 'AbortError' }))); return; }
            const s = makeStream();
            s.push({ type: 'detach', kept: false });
            s.push({ type: 'delta', text: 'Should never appear.' });
            s.push({ type: 'done' });
            s.end();
            resolve(s.response());
          };
        }),
      };
    },
  });
  await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
    const origFetch = global.fetch;
    global.fetch = (input, init = {}) => {
      if (String(input).endsWith('/api/chat') && init.signal && attempt === 1) {
        init.signal.addEventListener('abort', () => { retryAborted = true; releaseRetry?.(false); });
      }
      return origFetch(input, init);
    };
    try {
      await mountChat(d);
      await startFirstStream(d, w);
      await d.setValue(d.q('textarea[aria-label="Message"]'), 'Abort me in flight');
      await d.click(d.q('button[aria-label="Stop and send now"]'));
      await d.waitFor(() => attempt === 2, { timeout: 3000, what: 'retry attempt in flight' });
      // Click Remove while attempt 2 fetch is still hanging
      await d.click(d.q('button[aria-label="Remove queued message 1"]'));
      await d.settle(120);
      assert.equal(retryAborted, true, 'Remove during in-flight retry must abort the request');
      assert.equal(d.qa('[data-queue-item]').length, 0);
      assert.doesNotMatch(d.text(), /Should never appear\./);
      assert.equal(d.qa('[data-role="user"]').filter((el) => (el.textContent || '').includes('Abort me in flight')).length, 0);
    } finally {
      global.fetch = origFetch;
    }
  });
});

test('Review #4892 Finding 3: Attempt #0 words are stored immediately; pagehide & offline pause cleanly', async () => {
  const cid = 'c_r4892_f3';
  let attempt = 0;
  const w = makeWorld({
    chatId: cid,
    onChat: (body) => {
      if (body.message !== 'Saved before fetch') return null;
      attempt += 1;
      return { response: new Promise(() => {}) }; // hangs before answering
    },
  });
  await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Saved before fetch');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(60);

    // Words MUST already be in queue strip AND sessionStorage while Attempt #0 is still in flight
    assert.equal(attempt, 1);
    assert.match(d.q('[data-queue-strip="true"]')?.textContent || '', /Saved before fetch/);
    assert.ok(d.w.sessionStorage.getItem(`noevia:steer-queue:${cid}`)?.includes('Saved before fetch'));

    // pagehide during Attempt #0 pauses cleanly instead of freezing on "waiting"
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); });
    await d.settle(80);
    assert.equal(d.q('[data-queue-strip="true"]')?.getAttribute('data-queue-waiting') ?? null, null);
    assert.match(d.q('[data-queue-strip="true"]')?.textContent || '', /Queue paused \(1\)/);
    assert.match(d.q('[data-queue-strip="true"]')?.textContent || '', /Saved before fetch/);
  });

  // offline during retry timer wait pauses cleanly with no further POSTs
  const cid2 = 'c_r4892_f3_off';
  let offCalls = 0;
  const w2 = makeWorld({
    chatId: cid2,
    onChat: (body) => {
      if (body.message === 'Offline wait') {
        offCalls += 1;
        return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      }
      return null;
    },
  });
  await withDom(server, { hash: `#/chat/${cid2}`, handler: w2.handler }, async (d) => {
    await mountChat(d);
    await startFirstStream(d, w2);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Offline wait');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(60);
    assert.equal(d.q('[data-queue-strip="true"]')?.getAttribute('data-queue-waiting'), 'busy');
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('offline')); });
    await d.settle(500);
    assert.equal(offCalls, 1, 'offline during wait must cancel timer and stop sending');
    assert.equal(d.q('[data-queue-strip="true"]')?.getAttribute('data-queue-waiting') ?? null, null);
    assert.match(d.q('[data-queue-strip="true"]')?.textContent || '', /Queue paused \(1\)/);
  });
});

test('Review #4892 Finding 4: Auto/Home chat (source undefined) stopped before detach never enters busy retry', async () => {
  const cid = 'c_r4892_f4';
  let steerCalls = 0;
  const w = makeWorld({
    chatId: cid,
    modelMeta: { routing: 'auto' },
    onChat: (body, _n, makeStream) => {
      if (body.message === 'Early auto prompt') {
        const s = makeStream(); // NO detach sent yet
        return { stream: s, response: s.response() };
      }
      if (body.message === 'Auto steer') {
        steerCalls += 1;
        return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      }
      return null;
    },
  });
  await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Early auto prompt');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(40);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Auto steer');
    await d.click(d.q('button[aria-label="Stop and send now"]'));
    await d.settle(600);
    assert.equal(steerCalls, 1, 'Auto/Home chat with undefined source must never auto-retry busy');
    assert.equal(d.q('[data-queue-strip="true"]')?.getAttribute('data-queue-waiting') ?? null, null);
  });
});

test('Review #4892 R2 DEEP-1A/DEEP-1B: promoteItem never resurrects an accepted item during stop (kept:false and kept:true)', async () => {
  for (const keptFlag of [false, true]) {
    const cid = keptFlag ? 'c_r4892_d1b' : 'c_r4892_d1a';
    let attempt = 0;
    let releaseAccept;
    let lastStream = null;
    const w = makeWorld({
      chatId: cid,
      onChat: (body, _n, makeStream) => {
        if (body.message !== 'Race item 1') return null;
        attempt += 1;
        if (attempt === 1) return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
        const s = makeStream();
        lastStream = s;
        s.push({ type: 'detach', kept: keptFlag });
        releaseAccept = () => {
          s.push({ type: 'delta', text: 'Accepted reply.' });
          s.push({ type: 'done' });
          s.end();
        };
        return { stream: s, response: s.response() };
      },
    });
    await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
      const unwrapFetch = wireBrowserAbort(() => w.streams[w.streams.length - 1]);
      try {
        const { useSteerQueue, resetSteerQueueState } = await d.ssr('/src/v2/data/use-steer-queue.ts');
        const { startChatStream, stopChatStream, resetChatStreams } = await d.ssr('/src/v2/data/chat-streams.ts');
        resetSteerQueueState();
        resetChatStreams();
        let api;
        let finishStop;
        let stopStarted = false;
        function Harness() {
          const [streaming, setStreaming] = d.React.useState(false);
          const onSendPrompt = d.React.useCallback((text, hooks) => {
            setStreaming(true);
            void startChatStream({
              chatId: cid,
              home: null,
              getChat: () => ({ id: cid, title: 'T', updatedAt: 1, routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' }),
              modelChoice: { routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' },
              text,
              turn: hooks,
              fallbackMessages: [],
              initialRevision: 'r1',
              initialSaveQueue: Promise.resolve(),
              upsertChat: async () => undefined,
              patchChat: async () => undefined,
            }).then(() => setStreaming(false));
            return true;
          }, []);
          const onStopForSteer = d.React.useCallback(() => {
            stopStarted = true;
            return new Promise((resolve) => {
              finishStop = () => {
                void stopChatStream(cid);
                resolve('stopped');
              };
            });
          }, []);
          api = useSteerQueue({
            chatId: cid,
            enabled: true,
            streaming,
            canAutoDrain: true,
            onSendPrompt,
            onStopForSteer,
          });
          return d.React.createElement('div', { id: 'probe' }, api.items.map((x) => x.text).join('|'));
        }
        await d.mount(d.React.createElement(Harness));
        await d.settle(30);
        const baseProm = startChatStream({
          chatId: cid,
          home: null,
          getChat: () => ({ id: cid, title: 'T', updatedAt: 1, routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' }),
          modelChoice: { routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' },
          text: 'Base turn',
          fallbackMessages: [],
          initialRevision: 'r1',
          initialSaveQueue: Promise.resolve(),
          upsertChat: async () => undefined,
          patchChat: async () => undefined,
        });
        await d.settle(20);
        await stopChatStream(cid);
        await baseProm;
        await d.settle(20);

        await d.act(async () => { await api.steer('Race item 1'); });
        await d.waitFor(() => attempt === 2 && Boolean(releaseAccept), { timeout: 3000, what: 'attempt 2 stream ready' });
        const itemId = api.items[0]?.id;
        assert.ok(itemId, 'waiting item must be in strip');

        // Also test the exact accept-before-stop race (no ?? target resurrection):
        await d.act(async () => {
          const p = api.promoteItem(itemId);
          releaseAccept();
          await new Promise((r) => setTimeout(r, 30));
          if (stopStarted && finishStop) finishStop();
          await p;
        });
        await d.settle(80);
        assert.equal(attempt, 2, `kept:${keptFlag} must never resend item (got attempt=${attempt})`);
        assert.equal(w.posts.filter((p) => p.message === 'Race item 1').length, 2, `kept:${keptFlag} must have exactly 2 POSTs total (1 busy + 1 attempt 2)`);
      } finally {
        unwrapFetch();
      }
    });
  }
});

test('Review #4892 R2 DEEP-2: promoteItem while Attempt #2 is in flight after detach:false aborts without duplicate POST #3', async () => {
  const cid = 'c_r4892_d2';
  let attempt = 0;
  let abortedAttempt2 = false;
  let lastStream = null;
  const w = makeWorld({
    chatId: cid,
    onChat: (body, _n, makeStream) => {
      if (body.message !== 'Inflight item 1') return null;
      attempt += 1;
      if (attempt === 1) return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
      const s = makeStream();
      lastStream = s;
      s.push({ type: 'detach', kept: false });
      return { stream: s, response: s.response() };
    },
  });
  await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
    const unwrapFetch = wireBrowserAbort(() => w.streams[w.streams.length - 1], () => { if (attempt === 2) abortedAttempt2 = true; });
    try {
      const { useSteerQueue, resetSteerQueueState } = await d.ssr('/src/v2/data/use-steer-queue.ts');
      const { startChatStream, stopChatStream, resetChatStreams } = await d.ssr('/src/v2/data/chat-streams.ts');
      resetSteerQueueState();
      resetChatStreams();
      let api;
      function Harness() {
        const [streaming, setStreaming] = d.React.useState(false);
        const onSendPrompt = d.React.useCallback((text, hooks) => {
          setStreaming(true);
          void startChatStream({
            chatId: cid,
            home: null,
            getChat: () => ({ id: cid, title: 'T', updatedAt: 1, routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' }),
            modelChoice: { routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' },
            text,
            turn: hooks,
            fallbackMessages: [],
            initialRevision: 'r1',
            initialSaveQueue: Promise.resolve(),
            upsertChat: async () => undefined,
            patchChat: async () => undefined,
          }).then(() => setStreaming(false));
          return true;
        }, []);
        const onStopForSteer = d.React.useCallback(async () => {
          await stopChatStream(cid);
          return 'stopped';
        }, []);
        api = useSteerQueue({
          chatId: cid,
          enabled: true,
          streaming,
          canAutoDrain: true,
          onSendPrompt,
          onStopForSteer,
        });
        return d.React.createElement('div', null, api.items.map((x) => x.text).join('|'));
      }
      await d.mount(d.React.createElement(Harness));
      await d.settle(30);
      const baseProm = startChatStream({
        chatId: cid,
        home: null,
        getChat: () => ({ id: cid, title: 'T', updatedAt: 1, routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' }),
        modelChoice: { routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' },
        text: 'Base turn',
        fallbackMessages: [],
        initialRevision: 'r1',
        initialSaveQueue: Promise.resolve(),
        upsertChat: async () => undefined,
        patchChat: async () => undefined,
      });
      await d.settle(20);
      await stopChatStream(cid);
      w.streams[0]?.end();
      await baseProm;
      await d.settle(20);

      await d.act(async () => { await api.steer('Inflight item 1'); });
      await d.waitFor(() => attempt === 2, { timeout: 3000, what: 'attempt 2 in flight after detach:false' });
      await d.settle(30);
      const itemId = api.items[0]?.id;
      assert.ok(itemId);

      await d.act(async () => { await api.promoteItem(itemId); });
      await d.settle(150);
      assert.equal(abortedAttempt2, true, 'promoteItem must abort in-flight attempt 2');
      assert.equal(attempt, 2, 'promoteItem must NOT fire duplicate POST #3');
      assert.equal(w.posts.filter((p) => p.message === 'Inflight item 1').length, 2);
      assert.equal(api.busyWaiting, false);
      assert.equal(api.paused, true);
      assert.equal(api.items.length, 1);
    } finally {
      unwrapFetch();
    }
  });
});

test('Review #4892 R2 DEEP-1A/1B (accept during onStopForSteer): dropping ?? target prevents resend when item leaves strip mid-stop', async () => {
  for (const keptFlag of [false, true]) {
    const cid = keptFlag ? 'c_r4892_drop_kept' : 'c_r4892_drop_unkept';
    let attempt = 0;
    let lastStream = null;
    const w = makeWorld({
      chatId: cid,
      onChat: (body, _n, makeStream) => {
        if (body.message !== 'Accept mid stop') return null;
        attempt += 1;
        if (attempt === 1) return { response: json({ error: 'Busy, try again in a moment.', code: 'busy' }, 429) };
        const s = makeStream();
        lastStream = s;
        s.push({ type: 'detach', kept: keptFlag });
        s.push({ type: 'delta', text: 'Done.' });
        s.push({ type: 'done' });
        s.end();
        return { stream: s, response: s.response() };
      },
    });
    await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
      const unwrapFetch = wireBrowserAbort(() => w.streams[w.streams.length - 1]);
      try {
        const { useSteerQueue, resetSteerQueueState } = await d.ssr('/src/v2/data/use-steer-queue.ts');
        const { resetChatStreams } = await d.ssr('/src/v2/data/chat-streams.ts');
        resetSteerQueueState();
        resetChatStreams();
        let api;
        let removeDuringStop = null;
        function Harness() {
          const [streaming] = d.React.useState(true);
          const onSendPrompt = d.React.useCallback((text) => {
            attempt += 1;
            return true;
          }, []);
          const onStopForSteer = d.React.useCallback(async () => {
            // Simulate item leaving strip during stop (e.g. accepted by an earlier attempt)
            if (removeDuringStop) await removeDuringStop();
            return 'stopped';
          }, []);
          api = useSteerQueue({
            chatId: cid,
            enabled: true,
            streaming,
            canAutoDrain: true,
            onSendPrompt,
            onStopForSteer,
          });
          return d.React.createElement('div', null, api.items.map((x) => x.text).join('|'));
        }
        await d.mount(d.React.createElement(Harness));
        await d.settle(20);
        await d.act(async () => { await api.enqueue('Accept mid stop'); });
        const itemId = api.items[0]?.id;
        assert.ok(itemId);
        removeDuringStop = () => api.removeItem(itemId);
        const ok = await d.act(async () => api.promoteItem(itemId));
        assert.equal(ok, false);
        assert.equal(attempt, 0, `kept:${keptFlag} must NOT resurrect stale target after item left strip`);
      } finally {
        unwrapFetch();
      }
    });
  }
});

test('Review #4892 R2 EDGE-1: cancelling right as a buffered delta arrives skips stale history save and clears kept turn', async () => {
  for (const keptFlag of [false, true]) {
    const cid = keptFlag ? 'c_r4892_e1_kept' : 'c_r4892_e1_unkept';
    let abortHandle = null;
    let streamRef = null;
    const w = makeWorld({
      chatId: cid,
      onChat: (body, _n, makeStream) => {
        if (body.message !== 'Buffered delta') return null;
        const s = makeStream();
        streamRef = s;
        s.push({ type: 'detach', kept: keptFlag });
        return { stream: s, response: s.response() };
      },
    });
    await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
      const { startChatStream, stopChatStream, isKeptTurnPending, getChatStreamMessages, resetChatStreams } = await d.ssr('/src/v2/data/chat-streams.ts');
      resetChatStreams();
      const baseProm = startChatStream({
        chatId: cid,
        home: null,
        getChat: () => ({ id: cid, title: 'T', updatedAt: 1, routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' }),
        modelChoice: { routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' },
        text: 'Base turn',
        fallbackMessages: [],
        initialRevision: 'r1',
        initialSaveQueue: Promise.resolve(),
        upsertChat: async () => undefined,
        patchChat: async () => undefined,
      });
      await d.settle(20);
      await stopChatStream(cid);
      w.streams[0]?.end();
      await baseProm;
      await d.settle(30);
      const savesBefore = w.historySaves.length;

      let acceptedCalled = false;
      const attemptProm = startChatStream({
        chatId: cid,
        home: null,
        getChat: () => ({ id: cid, title: 'T', updatedAt: 1, routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' }),
        modelChoice: { routing: 'manual', source: 'cli:claude-cli', model: 'claude-sonnet-4-6' },
        text: 'Buffered delta',
        turn: {
          busyRetry: true,
          busyAttempt: 0,
          onAttemptStart: (abortFn) => { abortHandle = abortFn; },
          onAccepted: () => { acceptedCalled = true; },
        },
        fallbackMessages: [{ id: 'u0', role: 'user', content: 'Base turn', at: 1 }],
        initialRevision: 'r2',
        initialSaveQueue: Promise.resolve(),
        upsertChat: async () => undefined,
        patchChat: async () => undefined,
      });
      await d.waitFor(() => Boolean(streamRef && abortHandle), { timeout: 2000, what: 'stream detached' });
      await d.settle(20);

      // Enqueue delta AND cancel synchronously on the same turn so `cancelledBeforeAccept` is true when delta is read
      const cancelProm = abortHandle();
      streamRef.push({ type: 'delta', text: 'Too late delta' });
      streamRef.end();
      const outcome = await cancelProm;
      await attemptProm;
      await d.settle(60);

      assert.equal(outcome, 'not_accepted', `kept:${keptFlag} must settle not_accepted`);
      assert.equal(acceptedCalled, false, `kept:${keptFlag} must not call onAccepted`);
      assert.equal(w.historySaves.length, savesBefore, `kept:${keptFlag} must NOT issue a stale POST /history (before=${savesBefore}, after=${w.historySaves.length})`);
      assert.equal(isKeptTurnPending(cid), false, `kept:${keptFlag} must clear keptTurn on cancel`);
      assert.equal(d.w.sessionStorage.getItem(`noevia:kept-turn:${cid}`), null, `kept:${keptFlag} sessionStorage kept-turn must be empty`);
      const shown = getChatStreamMessages(cid) ?? [];
      assert.equal(shown.some((m) => m.content === 'Buffered delta' || (m.content || '').includes('Too late delta')), false, `kept:${keptFlag} must not show cancelled message in chat`);
    });
  }
});
