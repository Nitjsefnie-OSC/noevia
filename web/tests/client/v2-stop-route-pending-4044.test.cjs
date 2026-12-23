'use strict';
// #4044: clicking Stop during the "This message looks sensitive" routing prompt must cancel the
// pending turn on the server (POST /api/chat/stop before abort), clear the prompt and waiting state,
// and return the composer from Steer/Queue to Send; while waiting for the user's choice, never show
// "Waiting for the model…". Synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function world({ stopStatus = 200 } = {}) {
  const order = [];
  const stopCalls = [];
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { features: { steerQueue: true, routingModes: true } };
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel === '/api/models/installed') return [{ id: 'synth-local', name: 'Synth Local' }];
    if (rel === '/api/health') return { ok: true, inferenceUp: true };
    if (rel === '/api/routing-default') return { routing: 'auto' };
    if (rel.startsWith('/api/chats/') && rel.endsWith('/history') && method === 'GET') return { history: [], revision: 'r1' };
    if (rel.startsWith('/api/chats/') && rel.endsWith('/history') && method === 'POST') return { ok: true, revision: 'r2' };
    if (rel === '/api/chat/stop' && method === 'POST') {
      order.push('stop');
      stopCalls.push(body);
      return stopStatus === 200 ? { stopped: true } : json({ error: 'stop failed' }, stopStatus);
    }
    if (rel.startsWith('/api/tool-approvals?chat=')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return { order, stopCalls, handler };
}

function installStreamStub(d, order, turns) {
  const inner = global.fetch;
  let index = 0;
  const chatHeaders = [];
  global.fetch = (input, init = {}) => {
    const rel = String(input).replace(/^https?:\/\/[^/]+/, '');
    if (rel !== '/api/chat') return inner(input, init);
    const headers = new Headers(init.headers);
    const turnId = headers.get('x-noevia-turn');
    chatHeaders.push({ detach: headers.get('x-noevia-detach'), turn: turnId });
    const spec = turns[index++] || { events: [{ type: 'delta', text: 'ok' }, { type: 'done' }], hold: false };
    const enc = new TextEncoder();
    return Promise.resolve(new Response(new ReadableStream({
      start(controller) {
        for (const ev of spec.events) controller.enqueue(enc.encode(`data: ${JSON.stringify(ev)}\n\n`));
        if (!spec.hold) {
          controller.close();
          return;
        }
        init.signal?.addEventListener('abort', () => {
          order.push('abort');
          controller.error(Object.assign(new Error('aborted'), { name: 'AbortError' }));
        });
      },
    }), { status: 200, headers: { 'content-type': 'text/event-stream' } }));
  };
  return { chatHeaders };
}

async function mountNewChat(d) {
  (await d.ssr('/src/shared/stop-approvals.ts')).declinedOnStop.clear();
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/v2/data/chat-streams.ts')).clearChatStreams();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
}

test('#4044: route_pending hides Waiting for the model, Stop cancels server turn and unlocks Send', async () => {
  const { order, stopCalls, handler } = world();
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const { chatHeaders } = installStreamStub(d, order, [
      { events: [{ type: 'route_pending', id: 'rp-1', flag: 'secret' }], hold: true },
      { events: [{ type: 'detach', kept: false }, { type: 'meta', model: 'synth-local' }, { type: 'delta', text: 'Follow-up answer.' }, { type: 'done' }], hold: false },
    ]);
    await mountNewChat(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'List synthetic fruit names');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(300);

    // 1. Sensitivity prompt is shown, and "Waiting for the model…" is NOT shown while waiting for user.
    assert.match(d.text(), /This message looks sensitive\./);
    assert.ok(d.byText('button', 'Keep local'), 'Keep local button is rendered');
    assert.ok(d.byText('button', 'Send to cloud'), 'Send to cloud button is rendered');
    assert.doesNotMatch(d.text(), /Waiting for the model/, 'do not show Waiting for the model while awaiting user routing choice');

    // 2. Clicking Stop cancels the turn on the server before aborting and returns composer to Send.
    const stopBtn = d.q('button[aria-label="Stop generating"]');
    assert.ok(stopBtn, 'Stop button is rendered');
    await d.click(stopBtn);
    await d.settle(250);

    assert.doesNotMatch(d.text(), /This message looks sensitive\./, 'sensitivity prompt cleared on Stop');
    assert.doesNotMatch(d.text(), /Waiting for the model/, 'no waiting status after Stop');
    assert.ok(d.q('button[aria-label="Send"]'), 'composer returns to Send button');
    assert.equal(d.q('button[aria-label="Stop generating"]'), null, 'Stop button is gone');
    assert.equal(stopCalls.length, 1, 'POST /api/chat/stop sent to cancel pending server turn');
    assert.equal(stopCalls[0].turn, chatHeaders[0].turn, 'stop names the pending turn id');
    assert.deepEqual(order, ['stop', 'abort'], 'server stop sent before stream abort');

    // 3. Follow-up message runs normally after Stop.
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Second synthetic message');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(300);
    assert.match(d.text(), /Follow-up answer\./, 'follow-up turn completes normally');
  });
});

test('#4044: Stop during route_pending after detach kept:true clears kept wait immediately (no wedged Steer/Queue)', async () => {
  const { order, stopCalls, handler } = world();
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    installStreamStub(d, order, [
      { events: [{ type: 'detach', kept: true }, { type: 'route_pending', id: 'rp-2', flag: 'router' }], hold: true },
    ]);
    await mountNewChat(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Check synthetic notes');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(300);

    assert.match(d.text(), /This message looks sensitive\./);
    assert.doesNotMatch(d.text(), /Waiting for the model/);

    await d.click(d.q('button[aria-label="Stop generating"]'));
    await d.settle(250);

    assert.doesNotMatch(d.text(), /This message looks sensitive\./, 'sensitivity prompt cleared');
    assert.doesNotMatch(d.text(), /Waiting for the model/, 'waiting text cleared immediately');
    assert.ok(d.q('button[aria-label="Send"]'), 'composer immediately returns to Send (not wedged in Steer/Queue)');
    assert.equal(stopCalls.length, 1, 'POST /api/chat/stop sent');
    assert.deepEqual(order, ['stop', 'abort']);
  });
});

test('"Keep local" and "Send to cloud" are sent as the bare word: a locked account may only say a plain no', async () => {
  for (const [label, decision] of [['Keep local', 'local'], ['Send to cloud', 'cloud']]) {
    const { order, handler } = world();
    const answers = [];
    const answering = (rel, method, body) => {
      if (rel !== '/api/tool-approvals/rp-3' || method !== 'POST') return handler(rel, method, body);
      answers.push(body);
      return { ok: true };
    };
    await withDom(server, { hash: '#/chat', handler: answering }, async (d) => {
      installStreamStub(d, order, [
        { events: [{ type: 'route_pending', id: 'rp-3', flag: 'secret' }], hold: true },
      ]);
      await mountNewChat(d);
      await d.setValue(d.q('textarea[aria-label="Message"]'), 'List synthetic fruit names');
      await d.click(d.q('button[aria-label="Send"]'));
      await d.settle(300);
      await d.click(d.byText('button', label));
      await d.settle(150);
      assert.deepEqual(answers, [{ decision }]);
    });
  }
});
