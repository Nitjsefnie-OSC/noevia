'use strict';
// Native steer & message queue strip in src/v2/ behind the off-by-default `steerQueue` flag.
// Verifies flag-off zero requests & unchanged Composer classes, per-chat client FIFO queue + Stop-then-Send
// steer on /api/chat (Blockers 1-5), Hermes gateway transport when backed by a real Hermes session ID,
// attachment gating, draft preservation, focus recovery, OS-specific Alt/Option hints, and all error mappings.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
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
    end: () => { if (!closed) { closed = true; try { ctl.close(); } catch {} } },
  };
}

const Q1 = 'q_0123456789abcdef0123456789abcdef';
const Q2 = 'q_fedcba9876543210fedcba9876543210';
const CHAT1 = { id: 'c_steer_1', title: 'Steer chat one', updatedAt: 3, createdAt: 1 };
const CHAT2 = { id: 'c_steer_2', title: 'Steer chat two', updatedAt: 2, createdAt: 1 };

function makeWorld({ flag = true, historyByChat = {}, failHistoryChat = null, silent = false, holdStop = false } = {}) {
  const streams = new Map();
  const all = [];
  const chatPosts = [];
  let releaseStop = () => undefined;
  const stopHeld = holdStop ? new Promise((r) => { releaseStop = r; }) : null;

  const defaultHistory = [
    { role: 'user', content: 'Initial prompt' },
    { role: 'assistant', content: 'Initial reply.' },
  ];

  const handler = (rel, method, body, requests) => {
    if (rel === '/api/features') return { flags: flag === 'absent' ? {} : { steerQueue: flag } };
    if (rel === '/api/workspace') return { projects: [], freeChats: [CHAT1, CHAT2] };
    const histMatch = /^\/api\/chats\/([^/]+)\/history$/.exec(rel);
    if (histMatch) {
      const cid = histMatch[1];
      if (method === 'GET') {
        if (cid === failHistoryChat) return json({ error: 'history_failed' }, 500);
        return { history: historyByChat[cid] ?? defaultHistory, revision: 'r1' };
      }
      if (method === 'POST') return { ok: true, revision: `r${requests.length}` };
    }
    if (rel === '/api/models/installed') return [{ name: 'Synthetic-35B', sizeGB: 20, loaded: true, labels: [], maxContext: 32768, suggested: true, chatCapable: true, servable: true }];
    if (rel === '/api/auto-roles') return { configured: true, roles: {}, machineModels: [] };
    if (rel === '/api/providers') return { providers: [] };
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context')) return { project: null };
    if (rel === '/api/chat/stop' && method === 'POST') {
      const s = streams.get(body.chatId);
      const answer = () => { if (s) s.end(); return { stopped: !!s }; };
      return stopHeld ? stopHeld.then(answer) : answer();
    }
    if (rel === '/api/chat' && method === 'POST') {
      chatPosts.push({ chatId: body.chatId, message: body.message, historyLen: (body.history || []).length });
      const s = liveStream();
      streams.set(body.chatId, s);
      all.push(s);
      // Silent: no first token yet, as with a slow prefill. The first turn only, so the steered one answers.
      if (!silent || chatPosts.length > 1) s.push({ type: 'delta', text: `Streaming ${chatPosts.length}...` });
      return s.response();
    }
    return undefined;
  };

  return {
    handler,
    getStream: (cid = CHAT1.id) => streams.get(cid),
    getChatPosts: () => chatPosts,
    releaseStop: () => releaseStop(),
    endAll: () => { for (const s of all) { s.push({ type: 'done' }); s.end(); } },
  };
}

async function mountChat(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/v2/data/steer-queue-api.ts'));
  (await d.ssr('/src/v2/data/use-steer-queue.ts')).resetSteerQueueState();
  (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(200);
}

for (const flag of [false, 'absent']) {
  test(`flag ${flag}: zero /hermes/ requests, no steer/queue UI, and Composer row classes identical to main`, async () => {
    const w = makeWorld({ flag });
    await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
      await mountChat(d);
      assert.equal(d.requests.filter((r) => r.url.includes('/hermes/')).length, 0);
      assert.equal(d.q('[data-queue-strip="true"]'), null);

      const box = d.q('textarea[aria-label="Message"]');
      const card = box.closest('div');
      const toolbarRow = card.lastElementChild;
      assert.equal(toolbarRow.className, 'comp-row');
      assert.equal(toolbarRow.children[0].className, 'flex min-w-0 flex-1 flex-nowrap items-center gap-0 @lg:gap-1.5');
      assert.equal(toolbarRow.children[1].className, 'flex min-w-0 shrink items-center gap-0.5 @lg:gap-1.5');

      await d.setValue(box, 'Check flag off streaming');
      await d.click(d.q('button[aria-label="Send"]'));
      await d.waitFor(() => d.q('button[aria-label="Stop generating"]') !== null, { what: 'Stop button shown' });
      assert.equal(toolbarRow.className, 'comp-row');
      assert.equal(d.q('button[aria-label="Queue message"]'), null);
      assert.equal(d.q('button[aria-label="Stop and send now"]'), null);
      assert.equal(d.requests.filter((r) => r.url.includes('/hermes/')).length, 0);

      w.getStream(CHAT1.id).push({ type: 'done' });
      w.getStream(CHAT1.id).end();
      await d.settle(80);
    });
  });
}

test('Slice 1 /api/chat: enqueue, zero /hermes/, indexed labels, Mac/Alt hints, Stop-then-Send steer & promote, focus recovery', async () => {
  const w = makeWorld({ flag: true });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    Object.defineProperty(d.w.navigator, 'platform', { value: 'MacIntel', configurable: true });
    await mountChat(d);

    const box = () => d.q('textarea[aria-label="Message"]');
    await d.setValue(box(), 'First turn');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.waitFor(() => d.q('button[aria-label="Queue message"]') !== null, { what: 'Queue & Steer buttons shown' });
    assert.match(d.q('button[aria-label="Stop and send now"]').getAttribute('title'), /^Stops this reply and answers your new message \(⌥ Enter\)$/);
    // The word stands beside the icon as soon as there is something to send, on a phone too.
    const word = () => d.q('button[aria-label="Stop and send now"] span');
    assert.match(word().className, /hidden/);
    await d.setValue(box(), 'x');
    assert.equal(word().textContent, 'Stop and send now');
    assert.doesNotMatch(word().className, /hidden/);
    await d.setValue(box(), '');

    // Enqueue 2 items via Enter & Queue button
    await d.setValue(box(), 'Follow-up one');
    await d.act(async () => {
      box().dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    await d.waitFor(() => d.qa('[data-queue-item]').length === 1, { what: 'item 1 queued' });
    assert.equal(box().value, '');

    await d.setValue(box(), 'Follow-up two');
    await d.click(d.q('button[aria-label="Queue message"]'));
    await d.waitFor(() => d.qa('[data-queue-item]').length === 2, { what: 'item 2 queued' });

    // Indexed accessible names on row buttons (Follow-up 7)
    assert.equal(d.q('button[aria-label="Send queued message 1 now"]').getAttribute('title'), 'Stops this reply and answers your new message');
    assert.ok(d.q('button[aria-label="Edit queued message 2"]'));
    assert.ok(d.q('button[aria-label="Move queued message 2 up"]'));
    assert.ok(d.q('button[aria-label="Remove queued message 1"]'));

    // Reorder item 2 up -> becomes item 1
    await d.click(d.q('button[aria-label="Move queued message 2 up"]'));
    await d.waitFor(() => d.qa('[data-queue-item]')[0].textContent.includes('Follow-up two'), { what: 'item 2 moved up' });

    // Edit Escape cancels cleanly, then edit Save updates
    await d.click(d.q('button[aria-label="Edit queued message 1"]'));
    const inp1 = d.q('textarea[aria-label="Edit queued message 1 text"]');
    await d.setValue(inp1, 'Temporary');
    await d.act(async () => {
      inp1.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    await d.waitFor(() => d.q('textarea[aria-label="Edit queued message 1 text"]') === null, { what: 'edit cancelled' });
    assert.ok(d.qa('[data-queue-item]')[0].textContent.includes('Follow-up two'));

    // Promote item 1 while streaming -> stops turn 1 and starts real /api/chat turn 2!
    const postsBeforePromote = w.getChatPosts().length;
    await d.click(d.q('button[aria-label="Send queued message 1 now"]'));
    await d.waitFor(() => w.getChatPosts().length === postsBeforePromote + 1, { what: 'promote triggered new /api/chat turn' });
    assert.equal(w.getChatPosts().at(-1).message, 'Follow-up two');
    await d.waitFor(() => d.text().includes('Stopped that reply. Answering your new message.'), { what: 'the stop is said' });
    assert.equal(d.qa('[data-queue-item]').length, 1);

    // Direct Alt+Enter steer while streaming -> stops turn 2 and starts turn 3!
    const postsBeforeSteer = w.getChatPosts().length;
    await d.setValue(box(), 'Direct steer prompt');
    await d.act(async () => {
      box().dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', altKey: true, bubbles: true, cancelable: true }));
    });
    await d.waitFor(() => w.getChatPosts().length === postsBeforeSteer + 1, { what: 'direct steer triggered new /api/chat turn' });
    assert.equal(w.getChatPosts().at(-1).message, 'Direct steer prompt');
    assert.equal(box().value, '');

    // Remove final remaining queued item -> focus recovers to composer textarea (Follow-up 8)
    await d.click(d.q('button[aria-label="Remove queued message 1"]'));
    await d.waitFor(() => d.qa('[data-queue-item]').length === 0, { what: 'remaining item removed' });
    assert.equal(d.w.document.activeElement, box());

    assert.equal(d.requests.filter((r) => r.url.includes('/hermes/')).length, 0, 'Slice 1 /api/chat makes ZERO /hermes/ calls');

    w.getStream(CHAT1.id).push({ type: 'done' });
    w.getStream(CHAT1.id).end();
    await d.settle(80);
  });
});

test('Blocker 4 & Blocker 5(b): open edit blocks auto-drain until saved, and finished background chat drains upon returning', async () => {
  const w = makeWorld({ flag: true });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    const box = () => d.q('textarea[aria-label="Message"]');

    // Start streaming on Chat 1 and enqueue an item
    await d.setValue(box(), 'Chat1 base turn');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.waitFor(() => d.q('button[aria-label="Queue message"]') !== null);

    await d.setValue(box(), 'Original queued text');
    await d.click(d.q('button[aria-label="Queue message"]'));
    await d.waitFor(() => d.qa('[data-queue-item]').length === 1);

    // Blocker 4: Open inline editor BEFORE stream finishes
    await d.click(d.q('button[aria-label="Edit queued message 1"]'));
    const editInput = d.q('textarea[aria-label="Edit queued message 1 text"]');
    await d.setValue(editInput, 'Edited while stream ended');

    const postsAtStreamEnd = w.getChatPosts().length;
    w.getStream(CHAT1.id).push({ type: 'done' });
    w.getStream(CHAT1.id).end();
    await d.settle(120);

    // Must NOT auto-send old text while user is editing!
    assert.equal(w.getChatPosts().length, postsAtStreamEnd, 'auto-drain must wait while edit is open');
    assert.equal(editInput.value, 'Edited while stream ended', 'unsaved typing preserved');

    // Save edit -> state-based auto-drain immediately sends NEW edited text
    await d.click(d.byText('button', 'Save'));
    await d.waitFor(() => w.getChatPosts().length === postsAtStreamEnd + 1, { what: 'edited item auto-drained after Save' });
    assert.equal(w.getChatPosts().at(-1).message, 'Edited while stream ended');

    // Queue another item on Chat 1 while Chat 1 is streaming again
    await d.setValue(box(), 'Return-from-switch queued');
    await d.click(d.q('button[aria-label="Queue message"]'));
    await d.waitFor(() => d.qa('[data-queue-item]').length === 1);
    const s1Second = w.getStream(CHAT1.id);

    // Blocker 3 + Blocker 5(b): Switch to Chat 2 without unmounting ChatSurface
    await d.act(async () => {
      d.w.location.hash = `#/chat/${CHAT2.id}`;
      d.w.dispatchEvent(new d.w.Event('hashchange'));
    });
    await d.settle(150);
    // Chat 2 must have empty queue (no leak from Chat 1)
    assert.equal(d.qa('[data-queue-item]').length, 0, 'Chat 2 must not inherit Chat 1 queue');

    // Finish Chat 1's stream while user is on Chat 2
    const postsBeforeReturn = w.getChatPosts().length;
    s1Second.push({ type: 'done' });
    s1Second.end();
    await d.settle(120);

    // Switch back to Chat 1 -> state-based drain must send queued item upon return
    await d.act(async () => {
      d.w.location.hash = `#/chat/${CHAT1.id}`;
      d.w.dispatchEvent(new d.w.Event('hashchange'));
    });
    await d.waitFor(() => w.getChatPosts().length === postsBeforeReturn + 1, { what: 'returning to Chat 1 drained its item' });
    assert.equal(w.getChatPosts().at(-1).message, 'Return-from-switch queued');

    w.getStream(CHAT1.id).push({ type: 'done' });
    w.getStream(CHAT1.id).end();
    await d.settle(80);
  });
});

test('Blocker 5(a)/(c) & Follow-up 11: genuine pauseDrain contrast, late enqueue drain, failed drain pauses & shows Send next', async () => {
  const { resetSteerQueueState, useSteerQueue } = await server.ssrLoadModule('/src/v2/data/use-steer-queue.ts');
  await withDom(server, { hash: `#/chat/${CHAT1.id}` }, async (d) => {
    resetSteerQueueState();
    const sent = [];
    let sendShouldSucceed = true;
    let ctrl;

    function Harness({ streaming, canAutoDrain, chatId = 'h_1', turnKey = 't1' }) {
      ctrl = useSteerQueue({
        chatId,
        enabled: true,
        streaming,
        loading: false,
        canAutoDrain,
        turnKey,
        onSendPrompt: (text) => {
          if (!sendShouldSucceed) return false;
          sent.push(text);
          return true;
        },
        onStopForSteer: async () => 'stopped',
      });
      return null;
    }

    // 1. Contrast test WITH pauseDrain=false vs pauseDrain=true under IDENTICAL canAutoDrain=true
    await d.mount(d.React.createElement(Harness, { streaming: true, canAutoDrain: true, turnKey: 'turn_a' }));
    await d.act(async () => { await ctrl.enqueue('Auto item'); });
    // First WITHOUT calling pauseDrain(): transitioning idle drains immediately
    await d.mount(d.React.createElement(Harness, { streaming: false, canAutoDrain: true, turnKey: 'turn_a' }));
    await d.waitFor(() => sent.length === 1, { what: 'without pauseDrain, transition drains' });
    assert.equal(sent[0], 'Auto item');

    // Now WITH pauseDrain() BEFORE the exact same streaming=true->false, canAutoDrain=true transition
    await d.mount(d.React.createElement(Harness, { streaming: true, canAutoDrain: true, turnKey: 'turn_b' }));
    await d.act(async () => { await ctrl.enqueue('Paused item'); });
    await d.act(async () => { ctrl.pauseDrain(); });
    await d.mount(d.React.createElement(Harness, { streaming: false, canAutoDrain: true, turnKey: 'turn_b' }));
    await d.settle(80);
    assert.equal(sent.length, 1, 'with pauseDrain(), same transition must NOT drain');
    assert.equal(ctrl.paused, true);

    // 2. Blocker 5(a): item enqueued when already idle auto-drains when unpaused & armed
    resetSteerQueueState();
    await d.mount(d.React.createElement(Harness, { chatId: 'h_2', streaming: false, canAutoDrain: true, turnKey: 'turn_late' }));
    await d.act(async () => { await ctrl.enqueue('Late enqueue'); });
    await d.waitFor(() => sent.length === 2, { what: 'enqueue right around end of turn auto-drains' });
    assert.equal(sent[1], 'Late enqueue');

    // 3. Blocker 5(c): failed drain sets paused=true and does not hot-loop
    sendShouldSucceed = false;
    await d.mount(d.React.createElement(Harness, { chatId: 'h_3', streaming: true, canAutoDrain: true, turnKey: 'turn_fail' }));
    await d.act(async () => { await ctrl.enqueue('Will fail once'); });
    await d.mount(d.React.createElement(Harness, { chatId: 'h_3', streaming: false, canAutoDrain: true, turnKey: 'turn_fail' }));
    await d.waitFor(() => ctrl.paused === true && ctrl.error !== null, { what: 'failed drain sets paused + error' });
    assert.equal(ctrl.items.length, 1);

    // Even unpaused + idle + armed=false items still show Send next in QueueStrip
    const { QueueStrip } = await d.ssr('/src/v2/components/QueueStrip.tsx');
    await d.mount(d.React.createElement(QueueStrip, {
      enabled: true,
      chatKey: 'h_3',
      items: [{ id: Q1, text: 'Idle stranded check', position: 0, created_at_ms: 1, updated_at_ms: 1 }],
      paused: false,
      streaming: false,
      busy: false,
      status: null,
      error: null,
      onEdit: async () => true,
      onMove: async () => true,
      onPromote: async () => true,
      onRemove: async () => true,
      onClear: async () => true,
      onDrainNext: async () => true,
    }));
    assert.ok(d.byText('button', 'Send next'), 'Send next visible whenever idle & items > 0, even if not paused');
  });
});

test('Composer guards (Follow-ups 1, 2, 9, 10): draft preserve during async write, attachments gating, Mac vs Win hint, historyFailed hides buttons', async () => {
  await withDom(server, { hash: `#/chat/${CHAT1.id}` }, async (d) => {
    const { Composer } = await d.ssr('/src/v2/components/Composer.tsx');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');

    // Follow-up 1: slow onQueue where user types more mid-flight -> draft preserved!
    let resolveSlow;
    Object.defineProperty(d.w.navigator, 'platform', { value: 'Linux x86_64', configurable: true });
    await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(UnfinishedProvider, null,
      d.React.createElement(Composer, {
        streaming: true,
        showModel: false,
        draftKey: 'slow-draft',
        onQueue: () => new Promise((r) => { resolveSlow = r; }),
        onSteer: async () => true,
      }),
    )));
    assert.match(d.q('button[aria-label="Stop and send now"]').getAttribute('title'), /Alt\+Enter/);
    const box = d.q('textarea[aria-label="Message"]');
    await d.setValue(box, 'Original text');
    await d.click(d.q('button[aria-label="Queue message"]'));
    await d.setValue(box, 'Original text plus newly typed tail');
    await d.act(async () => { resolveSlow(true); });
    await d.settle(50);
    assert.equal(box.value, 'Original text plus newly typed tail', 'must not erase text typed during slow request');

    // Follow-up 2: attachments staged disables Queue & Steer
    const stagedAttachments = { items: [{ name: 'notes.txt', path: 'notes.txt', image: false }], rows: [], error: null, busy: false, inProject: false, addFiles: async () => {}, remove: async () => {}, clearRows: () => {}, take: () => ({ files: [], turnImageIds: [] }) };
    await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(UnfinishedProvider, null,
      d.React.createElement(Composer, {
        streaming: true,
        showModel: false,
        draftKey: 'att-draft',
        attachments: stagedAttachments,
        onQueue: async () => true,
        onSteer: async () => true,
      }),
    )));
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Message with staged file');
    assert.equal(d.q('button[aria-label="Queue message"]').disabled, true);
    assert.equal(d.q('button[aria-label="Stop and send now"]').disabled, true);
  });

  // Follow-up 9: historyFailed hides Queue & Steer buttons
  const wFail = makeWorld({ flag: true, failHistoryChat: CHAT1.id });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: wFail.handler }, async (d) => {
    await mountChat(d);
    assert.equal(d.q('button[aria-label="Queue message"]'), null);
    assert.equal(d.q('button[aria-label="Stop and send now"]'), null);
  });
});

test('Hermes gateway mode (Blockers 1, 3 + Follow-ups 3, 4, 5, 12): strict session gate, Blocker 3 multi-session busy reset, error codes, bad_response & AbortController', async () => {
  const api = await server.ssrLoadModule('/src/v2/data/steer-queue-api.ts');
  assert.equal(api.isValidSessionId('sess_1.a-b'), true);
  assert.equal(api.isValidSessionId('..'), false);
  assert.equal(api.isValidSessionId('bad/id'), false);
  assert.equal(api.isValidQueueItemId(Q1), true);
  assert.equal(api.isValidQueueItemId('q_short'), false);

  // Zero /api/hermes paths in src/v2
  const v2Root = path.join(__dirname, '..', '..', 'src', 'v2');
  const stack = [v2Root];
  while (stack.length) {
    const dir = stack.pop();
    for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, ent.name);
      if (ent.isDirectory()) stack.push(full);
      else if (/\.(ts|tsx)$/.test(ent.name)) {
        assert.doesNotMatch(fs.readFileSync(full, 'utf8'), /\/api\/hermes/, `${path.relative(v2Root, full)} must use /hermes/api/sessions/...`);
      }
    }
  }

  // Follow-up 3: steer/promote/drain 2xx body validation
  await withDom(server, {}, async (d) => {
    const origFetch = global.fetch;
    global.fetch = async (url) => {
      if (String(url).endsWith('/steer')) return json({ session_id: 's1', run_id: 'r1', mode: 'steered', accepted: false });
      if (String(url).endsWith('/promote')) return json({ session_id: 's1', item_id: Q1, run_id: 'r1', mode: 'weird', accepted: true });
      return json({ session_id: 's1', drained: true, item_id: null, run_id: null });
    };
    try {
      await assert.rejects(api.steerSession('s1', 'hi'), (e) => e.code === 'bad_response');
      await assert.rejects(api.promoteSessionQueueItem('s1', Q1), (e) => e.code === 'bad_response');
      await assert.rejects(api.drainSessionQueue('s1'), (e) => e.code === 'bad_response');
    } finally {
      global.fetch = origFetch;
    }
  });

  // Hermes hook integration: AbortController on switch (Follow-up 12), Blocker 3 busy isolation,
  // Follow-ups 4 & 5 error mapping + auto-refresh + 404 delete resilience
  const { resetSteerQueueState, useSteerQueue } = await server.ssrLoadModule('/src/v2/data/use-steer-queue.ts');
  await withDom(server, {}, async (d) => {
    resetSteerQueueState();
    const signals = [];
    let releaseSlowEnqueue;
    let patchErrorCode = null;
    let itemsA = [{ id: Q1, text: 'Server item A', position: 0, created_at_ms: 1, updated_at_ms: 1 }];
    let ctrl;

    const origFetch = global.fetch;
    global.fetch = async (input, init = {}) => {
      const u = String(input);
      const m = (init.method || 'GET').toUpperCase();
      if (init.signal) signals.push({ url: u, signal: init.signal });

      if (u === '/hermes/api/sessions/sess_A/queue' && m === 'GET') {
        return json({ session_id: 'sess_A', active_run_id: null, items: itemsA });
      }
      if (u === '/hermes/api/sessions/sess_B/queue' && m === 'GET') {
        return json({ session_id: 'sess_B', active_run_id: null, items: [] });
      }
      if (u === '/hermes/api/sessions/sess_A/queue' && m === 'POST') {
        await new Promise((r) => { releaseSlowEnqueue = r; });
        const made = { id: Q2, text: 'Slow B3 item', position: 1, created_at_ms: 2, updated_at_ms: 2 };
        itemsA = [...itemsA, made];
        return json({ session_id: 'sess_A', item: made, queue_len: itemsA.length }, 201);
      }
      if (u === `/hermes/api/sessions/sess_A/queue/${Q1}` && m === 'PATCH') {
        if (patchErrorCode) {
          const code = patchErrorCode;
          patchErrorCode = null;
          itemsA = [{ id: Q1, text: 'Refreshed from server', position: 0, created_at_ms: 1, updated_at_ms: 2 }];
          return json({ error: code }, 409);
        }
        return json({ error: 'queue_item_in_flight' }, 409);
      }
      if (u === `/hermes/api/sessions/sess_A/queue/${Q1}` && m === 'DELETE') {
        return json({ error: 'not_found' }, 404);
      }
      if (u === '/hermes/api/sessions/sess_A/steer' && m === 'POST') {
        return json({ error: 'run_not_accepting_steer' }, 409);
      }
      return json({ error: 'not_found' }, 404);
    };

    try {
      function HermesHarness({ sessionId }) {
        ctrl = useSteerQueue({
          chatId: 'chat_ignored',
          hermesSessionId: sessionId,
          hermesSteerCapable: true,
          enabled: true,
          streaming: false,
          canAutoDrain: false,
          onSendPrompt: () => true,
          onStopForSteer: async () => 'stopped',
        });
        return null;
      }

      await d.mount(d.React.createElement(HermesHarness, { sessionId: 'sess_A' }));
      await d.waitFor(() => ctrl.items.length === 1, { what: 'sess_A loaded' });

      // Start slow enqueue on sess_A, then switch to sess_B before it resolves
      let enqPromise;
      await d.act(async () => { enqPromise = ctrl.enqueue('Slow B3 item'); });
      assert.equal(ctrl.busy, true);

      await d.mount(d.React.createElement(HermesHarness, { sessionId: 'sess_B' }));
      await d.settle(50);
      assert.equal(ctrl.busy, false, 'Blocker 3: sess_B must not appear busy while sess_A request is in flight');
      assert.equal(ctrl.items.length, 0, 'Blocker 3: sess_B must not see sess_A items');
      assert.ok(signals.some((s) => s.url === '/hermes/api/sessions/sess_A/queue' && s.signal.aborted), 'Follow-up 12: AbortController aborted previous list request on switch');

      // Resolve slow enqueue on sess_A while viewing sess_B, then return to sess_A -> busy MUST be false!
      releaseSlowEnqueue();
      await d.act(async () => { await enqPromise; });
      await d.mount(d.React.createElement(HermesHarness, { sessionId: 'sess_A' }));
      await d.waitFor(() => ctrl.items.length === 2, { what: 'back on sess_A' });
      assert.equal(ctrl.busy, false, 'Blocker 3: busy must not stick on after settling while switched away');

      // Follow-up 4 & 5: queue_item_in_flight (neutral error), queue_order_mismatch (auto-refresh), run_not_accepting_steer, 404 DELETE resilience
      await d.act(async () => { await ctrl.editItem(Q1, 'x'); });
      assert.match(ctrl.error, /already being sent/);
      assert.doesNotMatch(ctrl.error, /still in the box/, 'Follow-up 5: non-enqueue/steer errors omit "still in the box"');

      patchErrorCode = 'queue_order_mismatch';
      await d.act(async () => { await ctrl.editItem(Q1, 'y'); });
      await d.waitFor(() => ctrl.items[0]?.text === 'Refreshed from server', { what: 'queue_order_mismatch refreshed list' });

      await d.act(async () => { await ctrl.steer('steer attempt'); });
      assert.match(ctrl.error, /cannot be steered right now/);

      let delOk;
      await d.act(async () => { delOk = await ctrl.removeItem(Q1); });
      assert.equal(delOk, true, 'Follow-up 4: 404 on DELETE removes ghost item cleanly');
      assert.equal(ctrl.items.length, 0);
    } finally {
      global.fetch = origFetch;
    }
  });
});

// ---- web#369 round-2 blockers: one test each ----

const box = (d) => d.q('textarea[aria-label="Message"]');
const key = (d, el, init) => d.act(async () => { el.dispatchEvent(new d.w.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init })); });
const startTurn = async (d, text) => {
  await d.setValue(box(d), text);
  await d.click(d.q('button[aria-label="Send"]'));
  await d.waitFor(() => d.q('button[aria-label="Queue message"]') !== null, { what: 'reply streaming' });
};
const queue = async (d, text) => {
  const before = d.qa('[data-queue-item]').length;
  await d.setValue(box(d), text);
  await d.click(d.q('button[aria-label="Queue message"]'));
  await d.waitFor(() => d.qa('[data-queue-item]').length === before + 1, { what: `queued ${text}` });
};
const editor = (d, n = 1) => d.q(`textarea[aria-label="Edit queued message ${n} text"]`);
const stored = (d) => d.w.sessionStorage.getItem(`noevia:steer-queue:${CHAT1.id}`);

test('web#369 r2-1: editing a multi-line queued message keeps its line breaks, and Shift+Enter does not save', async () => {
  const w = makeWorld();
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Base turn');
    await queue(d, 'Fix this:\nfoo()\nbar()');
    await d.click(d.q('button[aria-label="Edit queued message 1"]'));
    assert.ok(editor(d), 'the editor is a textarea');
    assert.equal(editor(d).value, 'Fix this:\nfoo()\nbar()');
    await d.setValue(editor(d), 'Fix this:\nfoo()\nbaz()');
    await key(d, editor(d), { key: 'Enter', shiftKey: true });
    assert.ok(editor(d), 'Shift+Enter adds a line and keeps the editor open');
    await key(d, editor(d), { key: 'Enter' });
    await d.waitFor(() => editor(d) === null, { what: 'Enter saved' });
    assert.equal(JSON.parse(stored(d))[0].text, 'Fix this:\nfoo()\nbaz()');
    w.endAll();
    await d.waitFor(() => w.getChatPosts().length === 2, { what: 'saved item drained' });
    assert.equal(w.getChatPosts()[1].message, 'Fix this:\nfoo()\nbaz()');
    w.endAll();
    await d.settle(80);
  });
});

test('web#369 r2-2: Send next cannot send the old text while the first item is open in the editor', async () => {
  const w = makeWorld();
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Base turn');
    await queue(d, 'Old text');
    await d.click(d.q('button[aria-label="Stop generating"]'));
    await d.waitFor(() => d.byText('button', 'Send next'), { what: 'Send next shown' });
    await d.click(d.q('button[aria-label="Edit queued message 1"]'));
    await d.setValue(editor(d), 'New text');
    assert.equal(d.byText('button', 'Send next').disabled, true);
    await d.click(d.byText('button', 'Send next'));
    await d.settle(80);
    assert.equal(w.getChatPosts().length, 1, 'nothing sent over the open editor');
    assert.equal(editor(d).value, 'New text', 'the typing is still there');
    await d.click(d.byText('button', 'Save'));
    await d.waitFor(() => d.byText('button', 'Send next').disabled === false, { what: 'Send next back' });
    await d.click(d.byText('button', 'Send next'));
    await d.waitFor(() => w.getChatPosts().length === 2, { what: 'sent after save' });
    assert.equal(w.getChatPosts()[1].message, 'New text');
    w.endAll();
    await d.settle(80);
  });

  // The hook refuses too, whatever the button says.
  const { resetSteerQueueState, useSteerQueue } = await server.ssrLoadModule('/src/v2/data/use-steer-queue.ts');
  await withDom(server, {}, async (d) => {
    resetSteerQueueState();
    const sent = [];
    let ctrl;
    function Harness() {
      ctrl = useSteerQueue({ chatId: 'h_edit', enabled: true, streaming: true, canAutoDrain: false, onSendPrompt: (text) => { sent.push(text); return true; }, onStopForSteer: async () => 'stopped' });
      return null;
    }
    await d.mount(d.React.createElement(Harness));
    await d.act(async () => { await ctrl.enqueue('Held while editing'); });
    await d.act(async () => { ctrl.setEditing(true); });
    let ok;
    await d.act(async () => { ok = await ctrl.drainNext(); });
    assert.equal(ok, false);
    assert.deepEqual(sent, []);
    assert.equal(ctrl.items.length, 1);
  });
});

test('web#369 r2-3: a second Enter, Alt+Enter or Send during an early steer sends the message once', async () => {
  const w = makeWorld({ silent: true, holdStop: true });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Slow first turn');
    await d.waitFor(() => w.getChatPosts().length === 1, { what: 'first turn sent' });
    await d.setValue(box(d), 'Steer X');
    await key(d, box(d), { key: 'Enter', altKey: true });
    // The reply has not answered: the composer is idle again while POST /api/chat/stop is still in flight.
    await d.waitFor(() => d.q('button[aria-label="Send"]') !== null, { what: 'idle composer during the stop' });
    assert.equal(box(d).value, 'Steer X');
    assert.equal(d.q('button[aria-label="Send"]').disabled, true);
    await key(d, box(d), { key: 'Enter', altKey: true, repeat: true });
    await key(d, box(d), { key: 'Enter', altKey: true });
    await key(d, box(d), { key: 'Enter' });
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(80);
    assert.equal(w.getChatPosts().length, 1, 'nothing else went out during the stop');
    w.releaseStop();
    await d.waitFor(() => w.getChatPosts().length === 2, { what: 'steer sent' });
    await d.settle(200);
    assert.deepEqual(w.getChatPosts().map((p) => p.message), ['Slow first turn', 'Steer X']);
    assert.equal(box(d).value, '');
    assert.doesNotMatch(d.text(), /Could not send your message now/);
    w.endAll();
    await d.settle(80);
  });
});

test('web#369 r2-3: a steer gives up when another turn started during the stop', async () => {
  const w = makeWorld({ silent: true, holdStop: true });
  await withDom(server, {}, async (d) => {
    const streams = await d.ssr('/src/v2/data/chat-streams.ts');
    streams.resetChatStreams();
    global.fetch = async (input, init = {}) => {
      const out = await w.handler(String(input), (init.method || 'GET').toUpperCase(), init.body ? JSON.parse(init.body) : undefined, []);
      return out instanceof Response ? out : json(out ?? {}, out === undefined ? 404 : 200);
    };
    const start = (text) => streams.startChatStream({ chatId: 'c_super', home: null, getChat: () => null, modelChoice: null, text, fallbackMessages: [], initialRevision: null, initialSaveQueue: Promise.resolve(), upsertChat: async () => {}, patchChat: async () => {} });
    void start('one');
    await d.settle(60);
    const stop = streams.stopChatStreamForSteer('c_super');
    void start('two');
    await d.settle(60);
    w.releaseStop();
    assert.equal(await stop, 'superseded');
    w.endAll();
    await d.settle(60);
    streams.resetChatStreams();
  });

  const { resetSteerQueueState, useSteerQueue } = await server.ssrLoadModule('/src/v2/data/use-steer-queue.ts');
  await withDom(server, {}, async (d) => {
    resetSteerQueueState();
    const sent = [];
    let ctrl;
    function Harness() {
      ctrl = useSteerQueue({ chatId: 'h_super', enabled: true, streaming: true, canAutoDrain: false, onSendPrompt: (text) => { sent.push(text); return true; }, onStopForSteer: async () => 'superseded' });
      return null;
    }
    await d.mount(d.React.createElement(Harness));
    await d.act(async () => { await ctrl.enqueue('Waiting'); });
    let ok;
    await d.act(async () => { ok = await ctrl.steer('Late steer'); });
    assert.equal(ok, false);
    assert.deepEqual(sent, []);
    assert.equal(ctrl.paused, true);
    assert.match(ctrl.error, /Another reply started first/);
  });
});

test('web#369 r2-4: after Stop, a normal Send does not un-pause the queue', async () => {
  const w = makeWorld();
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Base turn');
    await queue(d, 'Paused one');
    await queue(d, 'Paused two');
    await d.click(d.q('button[aria-label="Stop generating"]'));
    await d.waitFor(() => d.text().includes('Queue paused (2)'), { what: 'paused' });
    await startTurn(d, 'A different question');
    w.endAll();
    await d.settle(300);
    assert.deepEqual(w.getChatPosts().map((p) => p.message), ['Base turn', 'A different question'], 'no queued message went out');
    assert.match(d.text(), /Queue paused \(2\)/);
    await d.click(d.byText('button', 'Send next'));
    await d.waitFor(() => w.getChatPosts().length === 3, { what: 'Send next resumes' });
    assert.equal(w.getChatPosts()[2].message, 'Paused one');
    w.endAll();
    await d.waitFor(() => w.getChatPosts().length === 4, { what: 'and the rest follows' });
    assert.equal(w.getChatPosts()[3].message, 'Paused two');
    w.endAll();
    await d.settle(80);
  });

  // Stop with nothing queued leaves no pause behind to hold the next queue.
  const { resetSteerQueueState, useSteerQueue } = await server.ssrLoadModule('/src/v2/data/use-steer-queue.ts');
  await withDom(server, {}, async (d) => {
    resetSteerQueueState();
    const sent = [];
    let ctrl;
    function Harness({ streaming }) {
      ctrl = useSteerQueue({ chatId: 'h_empty_stop', enabled: true, streaming, canAutoDrain: true, turnKey: 't', onSendPrompt: (text) => { sent.push(text); return true; }, onStopForSteer: async () => 'stopped' });
      return null;
    }
    await d.mount(d.React.createElement(Harness, { streaming: true }));
    await d.act(async () => { ctrl.pauseDrain(); });
    await d.mount(d.React.createElement(Harness, { streaming: false }));
    await d.mount(d.React.createElement(Harness, { streaming: true }));
    await d.act(async () => { await ctrl.enqueue('Fresh item'); });
    assert.equal(ctrl.paused, false);
    await d.mount(d.React.createElement(Harness, { streaming: false }));
    await d.waitFor(() => sent.length === 1, { what: 'fresh queue drains' });
  });
});

test('web#369 r2-5: a reload keeps the queued messages, paused; sign-out removes them', async () => {
  const w = makeWorld();
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Base turn');
    await queue(d, 'Keep me one');
    await queue(d, 'Keep me two\nsecond line');
    assert.deepEqual(JSON.parse(stored(d)).map((x) => x.text), ['Keep me one', 'Keep me two\nsecond line']);

    // The reload: the screen and every module's memory go, this tab's storage stays.
    const hook = await d.ssr('/src/v2/data/use-steer-queue.ts');
    const streams = await d.ssr('/src/v2/data/chat-streams.ts');
    await d.mount(null);
    hook.forgetSteerQueueMemory();
    streams.resetChatStreams();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.waitFor(() => d.qa('[data-queue-item]').length === 2, { what: 'queue restored' });
    await d.settle(300);
    assert.match(d.text(), /Queue paused \(2\)/);
    assert.equal(w.getChatPosts().length, 1, 'nothing sends on its own after a reload');
    await d.click(d.byText('button', 'Send next'));
    await d.waitFor(() => w.getChatPosts().length === 2, { what: 'Send next after reload' });
    assert.equal(w.getChatPosts()[1].message, 'Keep me one');
    assert.deepEqual(JSON.parse(stored(d)).map((x) => x.text), ['Keep me two\nsecond line']);

    // A message queued after the reload gets its own id.
    await d.waitFor(() => d.q('button[aria-label="Queue message"]') !== null);
    await queue(d, 'Added after reload');
    assert.equal(new Set(d.qa('[data-queue-item]').map((n) => n.getAttribute('data-queue-item'))).size, 2);

    await d.act(async () => { (await d.ssr('/src/v2/data/streaming-state.ts')).clearChatStreams(); });
    assert.equal(stored(d), null, 'sign-out removes the stored queue');
    assert.equal(d.qa('[data-queue-item]').length, 0);
    w.endAll();
    await d.settle(80);
  });

  // And from the logout path, for a page that never opened a chat.
  await withDom(server, {}, async (d) => {
    d.w.sessionStorage.setItem('noevia:steer-queue:c_other', '[]');
    (await d.ssr('/src/shared/account-device-state.ts')).clearDeviceState();
    assert.equal(d.w.sessionStorage.getItem('noevia:steer-queue:c_other'), null);
  });
});

// Production chat turns are kept by the server: aborting does not end them, so a steer has to ask for the Stop, wait for the
// saved reply, and only then send.
test('web#369: steering a kept reply asks the server to stop, waits for the saved reply, then sends once', async () => {
  const saved = [{ role: 'user', content: 'Initial prompt' }, { role: 'assistant', content: 'Initial reply.' }];
  const posts = [];
  const order = [];
  const streams = [];
  let releaseSave = null;
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { steerQueue: true } };
    if (rel === '/api/workspace') return { projects: [], freeChats: [CHAT1] };
    if (rel === `/api/chats/${CHAT1.id}/history`) return method === 'GET' ? { history: [...saved], revision: `r${saved.length}` } : { ok: true, revision: `p${posts.length}` };
    if (rel === '/api/chat/stop') {
      order.push('stop');
      // The server saves the reply so far a moment after it answers the Stop.
      releaseSave = () => { saved.push({ role: 'user', content: 'Kept turn' }, { role: 'assistant', content: 'Part so far', stopped: true }); };
      return { stopped: true };
    }
    if (rel === '/api/chat' && method === 'POST') {
      posts.push(body.message);
      order.push(`send ${body.message}`);
      const s = liveStream();
      streams.push(s);
      s.push({ type: 'detach', kept: true });
      s.push({ type: 'delta', text: 'Part so far' });
      return s.response();
    }
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Kept turn');
    await d.waitFor(() => d.text().includes('Part so far'), { what: 'kept reply streaming' });
    await d.setValue(box(d), 'Steer the kept reply');
    await key(d, box(d), { key: 'Enter', altKey: true });
    await d.waitFor(() => releaseSave !== null, { what: 'stop asked' });
    await d.settle(150);
    assert.deepEqual(posts, ['Kept turn'], 'nothing is sent before the stopped reply is saved');
    releaseSave();
    await d.waitFor(() => posts.length === 2, { what: 'steer sent after the save', timeout: 8000 });
    await d.settle(150);
    assert.deepEqual(order, ['send Kept turn', 'stop', 'send Steer the kept reply']);
    assert.equal(box(d).value, '');
    assert.doesNotMatch(d.text(), /Could not send your message now/);
    for (const s of streams) { s.push({ type: 'done' }); s.end(); }
    await d.settle(80);
  });
});

// ---- web#369 follow-up: what has to hold before the steerQueue flag is switched on. ----

// A world for steering one turn: `stop` answers POST /api/chat/stop (it may add to `saved`, the server's transcript). `kept`
// turns are the production ones the server finishes and saves itself; otherwise the turn stays silent (no first word).
function steerWorld({ stop, kept = true }) {
  const saved = [{ role: 'user', content: 'Initial prompt' }, { role: 'assistant', content: 'Initial reply.' }];
  const posts = [];
  const streams = [];
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { steerQueue: true } };
    if (rel === '/api/workspace') return { projects: [], freeChats: [CHAT1, CHAT2] };
    const hist = /^\/api\/chats\/([^/]+)\/history$/.exec(rel);
    if (hist) {
      if (method !== 'GET') return { ok: true, revision: `p${posts.length}` };
      return { history: hist[1] === CHAT1.id ? [...saved] : [], revision: `r${saved.length}` };
    }
    if (rel === '/api/chat/stop') return stop(saved);
    if (rel === '/api/chat' && method === 'POST') {
      posts.push({ chatId: body.chatId, message: body.message, history: body.history });
      const s = liveStream();
      streams.push(s);
      if (kept) { s.push({ type: 'detach', kept: true }); s.push({ type: 'delta', text: 'Part so far' }); }
      return s.response();
    }
    if (rel === '/api/chat/running') return { running: false };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return { handler, saved, posts, sent: () => posts.map((p) => p.message), endAll: () => { for (const s of streams) { s.push({ type: 'done' }); s.end(); } } };
}
const steer = async (d, text) => {
  await d.setValue(box(d), text);
  await key(d, box(d), { key: 'Enter', altKey: true });
};
const stopButton = (d) => d.q('button[aria-label="Stop generating"]');

for (const kept of [false, true]) {
  test(`web#369 F1: a Stop that never answers (${kept ? 'kept reply' : 'before the first word'}) gives up and frees the composer`, async () => {
    let release;
    const hung = new Promise((r) => { release = r; });
    const w = steerWorld({ kept, stop: () => hung.then(() => ({ stopped: true })) });
    await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
      await mountChat(d);
      await startTurn(d, 'Stuck turn');
      await d.waitFor(() => w.posts.length === 1, { what: 'turn sent' });
      await steer(d, 'Steer into a hung stop');
      await d.waitFor(() => d.text().includes('Could not send your message now'), { what: 'the steer gives up', timeout: 9000 });
      assert.deepEqual(w.sent(), ['Stuck turn']);
      assert.equal(box(d).value, 'Steer into a hung stop', 'the text stays to send again');
      const retry = d.q(kept ? 'button[aria-label="Stop and send now"]' : 'button[aria-label="Send"]');
      assert.equal(retry.disabled, false, 'the composer takes input again');
      // A Stop answered after the steer was given up sends nothing.
      release();
      await d.settle(300);
      assert.deepEqual(w.sent(), ['Stuck turn']);
      w.endAll();
      await d.settle(80);
    });
  });
}

test('web#369 F2: a Stop that saved nothing ends the wait and the steer is sent once', async () => {
  const w = steerWorld({ stop: () => ({ stopped: true }) });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Kept turn');
    await d.waitFor(() => d.text().includes('Part so far'), { what: 'kept reply streaming' });
    await steer(d, 'Steer anyway');
    await d.waitFor(() => w.posts.length === 2 || d.text().includes('Could not send your message now'), { what: 'steer settled', timeout: 9000 });
    await d.settle(200);
    assert.deepEqual(w.sent(), ['Kept turn', 'Steer anyway']);
    assert.doesNotMatch(d.text(), /Could not send your message now/);
    assert.equal(box(d).value, '');
    w.endAll();
    await d.settle(80);
  });
});

test('web#369 F2: after a reload, a Stop that saved nothing sends the steer without the unsaved placeholder', async () => {
  const w = steerWorld({ stop: () => ({ stopped: true }) });
  w.saved.push({ role: 'user', content: 'Turn from before the reload' });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    const streams = await d.ssr('/src/v2/data/chat-streams.ts');
    await d.mount(null);
    streams.resetChatStreams();
    d.w.sessionStorage.setItem(`noevia:kept-turn:${CHAT1.id}`, JSON.stringify({ message: 'Turn from before the reload', partial: 'Half a reply', finished: false, ended: false, since: Date.now(), turn: 'qa-turn' }));
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.waitFor(() => d.text().includes('Half a reply') && stopButton(d), { what: 'waiting for the kept reply' });
    await steer(d, 'Steer after reload');
    await d.waitFor(() => w.posts.length === 1 || d.text().includes('Could not send your message now'), { what: 'steer settled', timeout: 9000 });
    assert.deepEqual(w.sent(), ['Steer after reload']);
    assert.deepEqual(w.posts[0].history.map((h) => h.content), w.saved.map((h) => h.content));
    assert.doesNotMatch(d.text(), /Half a reply/);
    w.endAll();
    await d.settle(80);
  });
});

test('web#369 F2: the steered message carries the saved copy of the stopped reply', async () => {
  const w = steerWorld({
    stop: (saved) => {
      // The server's copy is longer than what this page had received, and lands a moment after the answer.
      setTimeout(() => saved.push({ role: 'user', content: 'Kept turn' }, { role: 'assistant', content: 'Part so far, and the words still on the way', stopped: true }), 400);
      return { stopped: true };
    },
  });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Kept turn');
    await d.waitFor(() => d.text().includes('Part so far'), { what: 'kept reply streaming' });
    await steer(d, 'Steer on');
    await d.waitFor(() => w.posts.length === 2, { what: 'steer sent', timeout: 9000 });
    assert.deepEqual(w.posts[1].history.map((h) => [h.role, h.content]), w.saved.map((h) => [h.role, h.content]));
    w.endAll();
    await d.settle(80);
  });
});

test('web#369 F2: a Stop the server refuses sends nothing over the running turn', async () => {
  const w = steerWorld({ stop: () => json({ error: 'stop_failed' }, 500) });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Kept turn');
    await d.waitFor(() => d.text().includes('Part so far'), { what: 'kept reply streaming' });
    await steer(d, 'Do not send this yet');
    await d.waitFor(() => d.text().includes('Could not send your message now'), { what: 'refused' });
    await d.settle(2500);
    assert.deepEqual(w.sent(), ['Kept turn']);
    assert.equal(box(d).value, 'Do not send this yet');
    assert.equal(d.q('button[aria-label="Stop and send now"]').disabled, false);
    assert.ok(stopButton(d), 'the turn still counts as running');
    w.endAll();
    await d.settle(80);
  });
});

test('web#369 F2: opening another chat during the wait sends nothing for the one left behind', async () => {
  let release;
  const held = new Promise((r) => { release = r; });
  const w = steerWorld({ stop: () => held.then(() => ({ stopped: true })) });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Kept turn');
    await d.waitFor(() => d.text().includes('Part so far'), { what: 'kept reply streaming' });
    await steer(d, 'Steer, then leave');
    await d.act(async () => {
      d.w.location.hash = `#/chat/${CHAT2.id}`;
      d.w.dispatchEvent(new d.w.Event('hashchange'));
    });
    await d.settle(150);
    release();
    await d.settle(3000);
    assert.deepEqual(w.sent(), ['Kept turn']);
    w.endAll();
    await d.settle(80);
  });
});

// ---- noevia#4497: the server answers a Stop once the stopped reply is saved, and says what became of it (`save`). ----

const KEPT_COPY = [{ role: 'user', content: 'Kept turn' }, { role: 'assistant', content: 'Part so far, and the words still on the way', stopped: true }];
const wait = (ms) => new Promise((r) => { setTimeout(r, ms); });
async function steerKept(d, w, text) {
  await mountChat(d);
  await startTurn(d, 'Kept turn');
  await d.waitFor(() => d.text().includes('Part so far'), { what: 'kept reply streaming' });
  const at = Date.now();
  await steer(d, text);
  return at;
}

test('noevia#4497: a save that takes 3 seconds is waited for, and the steer carries the saved copy', async () => {
  const w = steerWorld({ stop: async (saved) => { await wait(3000); saved.push(...KEPT_COPY); return { stopped: true, save: 'saved', revision: 'r4' }; } });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await steerKept(d, w, 'Steer after a slow save');
    // The reply stops on screen at once; only the steer waits.
    await d.settle(100);
    const { getChatStreamSnapshot } = await d.ssr('/src/v2/data/chat-streams.ts');
    const reply = getChatStreamSnapshot(CHAT1.id).messages.at(-1);
    assert.deepEqual([reply.content, reply.stopped], ['Part so far', true]);
    await d.settle(2400);
    assert.deepEqual(w.sent(), ['Kept turn'], 'nothing is sent before the reply is saved');
    await d.waitFor(() => w.posts.length === 2 || d.text().includes('Could not send your message now'), { what: 'steer settled', timeout: 9000 });
    assert.deepEqual(w.sent(), ['Kept turn', 'Steer after a slow save']);
    assert.deepEqual(w.posts[1].history.map((h) => h.content), w.saved.map((h) => h.content));
    assert.equal(box(d).value, '');
    w.endAll();
    await d.settle(80);
  });
});

test('noevia#4497: a server that says there was nothing to save is believed at once', async () => {
  const w = steerWorld({ stop: () => ({ stopped: true, save: 'none' }) });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    const at = await steerKept(d, w, 'Steer at once');
    await d.waitFor(() => w.posts.length === 2, { what: 'steer sent', timeout: 9000 });
    assert.ok(Date.now() - at < 1500, `no 2 second search (${Date.now() - at} ms)`);
    w.endAll();
    await d.settle(80);
  });
});

test('noevia#4497: at the limit with the save still going on, a copy that lands a moment later is still used', async () => {
  const w = steerWorld({ stop: (saved) => { setTimeout(() => saved.push(...KEPT_COPY), 2600); return { stopped: true, save: 'pending' }; } });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await steerKept(d, w, 'Steer past the limit');
    await d.waitFor(() => w.posts.length === 2 || d.text().includes('Could not send your message now'), { what: 'steer settled', timeout: 9000 });
    assert.deepEqual(w.sent(), ['Kept turn', 'Steer past the limit']);
    assert.deepEqual(w.posts[1].history.map((h) => h.content), w.saved.map((h) => h.content));
    w.endAll();
    await d.settle(80);
  });
});

test('noevia#4497: a save that does not end sends nothing over it: the steer says so, and the reply shows once it lands', async () => {
  const w = steerWorld({ stop: () => ({ stopped: true, save: 'pending' }) });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await steerKept(d, w, 'Steer over an open save');
    await d.waitFor(() => w.posts.length === 2 || d.text().includes('Could not send your message now'), { what: 'steer settled', timeout: 9000 });
    assert.deepEqual(w.sent(), ['Kept turn']);
    assert.equal(box(d).value, 'Steer over an open save', 'the text stays to send again');
    assert.match(d.text(), /Part so far/);
    w.saved.push(...KEPT_COPY);
    await d.waitFor(() => d.text().includes('the words still on the way'), { what: 'the saved copy shown', timeout: 5000 });
    // The chat is free again, and the text can be sent as it is.
    await d.waitFor(() => d.q('button[aria-label="Send"]')?.disabled === false, { what: 'Send is back' });
    await d.click(d.q('button[aria-label="Send"]'));
    await d.waitFor(() => w.posts.length === 2, { what: 'sent' });
    assert.deepEqual(w.posts[1].history.map((h) => h.content), w.saved.map((h) => h.content));
    w.endAll();
    await d.settle(80);
  });
});

test('noevia#4497: after a reload, a save that failed keeps the part of the reply this page has', async () => {
  const w = steerWorld({ stop: () => ({ stopped: true, save: 'failed' }) });
  w.saved.push({ role: 'user', content: 'Turn from before the reload' });
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await d.mount(null);
    (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
    d.w.sessionStorage.setItem(`noevia:kept-turn:${CHAT1.id}`, JSON.stringify({ message: 'Turn from before the reload', partial: 'Half a reply', finished: false, ended: false, since: Date.now(), turn: 'qa-turn' }));
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.waitFor(() => d.text().includes('Half a reply') && stopButton(d), { what: 'waiting for the kept reply' });
    await steer(d, 'Steer after reload');
    await d.waitFor(() => w.posts.length === 1 || d.text().includes('Could not send your message now'), { what: 'steer settled', timeout: 9000 });
    assert.deepEqual(w.sent(), ['Steer after reload']);
    assert.deepEqual(w.posts[0].history.map((h) => h.content), [...w.saved.map((h) => h.content), 'Half a reply']);
    assert.match(d.text(), /Half a reply/);
    w.endAll();
    await d.settle(80);
  });
});

test('web#369 F3: a queue that cannot be stored leaves no older copy to come back after a reload', async () => {
  const { resetSteerQueueState, forgetSteerQueueMemory, useSteerQueue } = await server.ssrLoadModule('/src/v2/data/use-steer-queue.ts');
  await withDom(server, {}, async (d) => {
    resetSteerQueueState();
    let ctrl;
    function Harness() {
      ctrl = useSteerQueue({ chatId: 'h_quota', enabled: true, streaming: true, canAutoDrain: false, onSendPrompt: () => true, onStopForSteer: async () => 'stopped' });
      return null;
    }
    const at = () => d.w.sessionStorage.getItem('noevia:steer-queue:h_quota');
    const reload = async () => {
      await d.mount(null);
      forgetSteerQueueMemory();
      await d.mount(d.React.createElement(Harness));
    };
    await d.mount(d.React.createElement(Harness));
    await d.act(async () => { await ctrl.enqueue('Sent one'); await ctrl.enqueue('Still waiting'); });
    assert.match(at(), /Sent one/);

    const proto = Object.getPrototypeOf(d.w.sessionStorage);
    const real = proto.setItem;
    proto.setItem = () => { throw new Error('QuotaExceededError'); };
    try {
      const first = ctrl.items[0].id;
      await d.act(async () => { await ctrl.promoteItem(first); });
    } finally {
      proto.setItem = real;
    }
    assert.deepEqual(ctrl.items.map((x) => x.text), ['Still waiting']);
    await reload();
    assert.deepEqual(ctrl.items.map((x) => x.text), [], 'the sent message does not come back');

    // The stored size is capped the same way.
    await d.act(async () => { await ctrl.enqueue('Small'); });
    assert.match(at(), /Small/);
    await d.act(async () => { await ctrl.enqueue('x'.repeat(200_001)); });
    assert.equal(at(), null);
    assert.equal(ctrl.items.length, 2, 'this page still has both');
    resetSteerQueueState();
  });
});

test('web#369: while one queued message is open in the editor, the other rows cannot be opened over it', async () => {
  const w = makeWorld();
  await withDom(server, { hash: `#/chat/${CHAT1.id}`, handler: w.handler }, async (d) => {
    await mountChat(d);
    await startTurn(d, 'Base turn');
    await queue(d, 'Row one');
    await queue(d, 'Row two');
    await d.click(d.q('button[aria-label="Edit queued message 1"]'));
    assert.equal(d.q('button[aria-label="Edit queued message 2"]').disabled, true);
    await key(d, editor(d), { key: 'Escape' });
    assert.equal(d.q('button[aria-label="Edit queued message 2"]').disabled, false);
    w.endAll();
    await d.settle(80);
  });
});

test('web#369: a different account signing in on this tab drops the queued messages; the same one keeps them', async () => {
  await withDom(server, {}, async (d) => {
    const device = await d.ssr('/src/shared/account-device-state.ts');
    const at = () => d.w.sessionStorage.getItem('noevia:steer-queue:c_a');
    try {
      device.claimDeviceState('qa-user-a');
      d.w.sessionStorage.setItem('noevia:steer-queue:c_a', '[]');
      device.claimDeviceState('qa-user-a');
      assert.equal(at(), '[]');
      device.claimDeviceState('qa-user-b');
      assert.equal(at(), null);
    } finally {
      device.clearDeviceState();
    }
  });
});
