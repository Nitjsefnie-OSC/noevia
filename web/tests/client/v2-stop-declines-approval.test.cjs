'use strict';
// sbstndalton/noevia-web#175 (port of noevia#2960 / #3458): Stop declines the approval cards the streaming reply waits on, before it aborts,
// so the server's question does not stay open for five minutes. jsdom through Vite SSR with a fetch stub whose /api/chat stream stays open
// until its request is aborted (not a real browser). Synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const CHAT = { id: 'c1', title: 'Weekly notes', updatedAt: 1, createdAt: 1 };
const CARD = { type: 'tool_pending', id: 'ap1', name: 'write_file', args: '{"path":"notes.md"}', target: 'notes.md', targetKind: 'drive' };

/** `order` records what reached the server and when the stream was aborted, so the test can say "denied first, then aborted". */
function world({ denyFails = false, elsewhere = [], hold = null } = {}) {
  const order = [];
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [CHAT] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: [], revision: 'r1' };
    if (rel === '/api/chats/c1/history' && method === 'POST') return { ok: true, revision: 'r2' };
    if (rel.startsWith('/api/tool-approvals?chat=')) return { pending: elsewhere };
    if (rel.startsWith('/api/tool-approvals/') && method === 'POST') {
      order.push(`${body.decision}:${rel.split('/').pop()}`);
      if (hold && body.decision !== 'deny') return hold.promise.then(() => ({ ok: true }));
      return denyFails ? json({ error: 'Stub: HTTP 500 /api/tool-approvals' }, 500) : { ok: true };
    }
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return { order, handler };
}

/** Wraps the harness fetch so /api/chat sends the given events, then stays open until the request is aborted. */
function openStream(d, order, events) {
  const inner = global.fetch;
  global.fetch = (input, init = {}) => {
    if (String(input).replace(/^https?:\/\/[^/]+/, '') !== '/api/chat') return inner(input, init);
    d.requests.push({ url: '/api/chat', method: 'POST' });
    const enc = new TextEncoder();
    return Promise.resolve(new Response(new ReadableStream({
      start(controller) {
        for (const ev of events) controller.enqueue(enc.encode(`data: ${JSON.stringify(ev)}\n\n`));
        init.signal?.addEventListener('abort', () => { order.push('abort'); controller.error(Object.assign(new Error('aborted'), { name: 'AbortError' })); });
      },
    }), { status: 200, headers: { 'content-type': 'text/event-stream' } }));
  };
}

async function sendAndWait(d, text) {
  // Approval ids are unique per request in real use; the tests reuse one, so each starts with nothing declined.
  (await d.ssr('/src/shared/stop-approvals.ts')).declinedOnStop.clear();
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
  await d.setValue(d.q('textarea[aria-label="Message"]'), text);
  await d.click(d.q('button[aria-label="Send"]'));
  await d.settle(300);
}
const denyPosts = (d) => d.requests.filter((r) => r.method === 'POST' && r.url.startsWith('/api/tool-approvals/'));

test('Stop declines the waiting card first, then aborts; the card shows Declined and offers nothing to answer', async () => {
  const { order, handler } = world();
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    openStream(d, order, [{ type: 'meta', model: 'm' }, CARD]);
    await sendAndWait(d, 'Update my notes');
    assert.ok(d.byText('button', 'Approve'), 'the card waits for an answer');
    assert.ok(d.byText('button', 'Allow for this chat'));
    await d.click(d.q('button[aria-label="Stop generating"]'));
    await d.settle(200);
    const posts = denyPosts(d);
    assert.equal(posts.length, 1, 'exactly one decline is sent');
    assert.equal(posts[0].url, '/api/tool-approvals/ap1');
    assert.deepEqual(posts[0].body, { decision: 'deny' });
    assert.deepEqual(order, ['deny:ap1', 'abort'], 'declined before the stream is aborted');
    assert.equal(d.byText('button', 'Approve'), undefined);
    assert.equal(d.byText('button', 'Allow for this chat'), undefined);
    assert.equal(d.byText('button', 'Deny'), undefined);
    assert.match(d.text(), /Declined/);
    assert.match(d.text(), /Stopped/);
  });
});

test('a failed decline still stops the reply and shows nothing scary', async () => {
  const { order, handler } = world({ denyFails: true });
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    openStream(d, order, [{ type: 'meta', model: 'm' }, CARD]);
    await sendAndWait(d, 'Update my notes');
    await d.click(d.q('button[aria-label="Stop generating"]'));
    await d.settle(200);
    assert.deepEqual(order, ['deny:ap1', 'abort']);
    assert.equal(d.q('[role="alert"]'), null, 'no error line');
    assert.doesNotMatch(d.text(), /\/api\/|HTTP 500|Stub/);
    assert.equal(d.byText('button', 'Approve'), undefined);
    assert.ok(d.q('textarea[aria-label="Message"]'), 'the composer is usable again');
    assert.ok(d.q('button[aria-label="Send"]'), 'streaming has ended (Send is back)');
  });
});

test('Stop with nothing waiting sends no decline; a question open in another place is left alone', async () => {
  const { order, handler } = world({ elsewhere: [{ id: 'other-chat-card', kind: 'write', card: { id: 'other-chat-card', name: 'write_file', args: '{}' } }] });
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    openStream(d, order, [{ type: 'meta', model: 'm' }, { type: 'delta', text: 'Working on it' }]);
    await sendAndWait(d, 'Hello');
    await d.click(d.q('button[aria-label="Stop generating"]'));
    await d.settle(200);
    assert.equal(denyPosts(d).length, 0);
    assert.deepEqual(order, ['abort']);
    assert.match(d.text(), /Stopped\./);
  });
});

test('two waiting cards of the reply are both declined, and a second press of the same Stop button declines nothing more', async () => {
  const { order, handler } = world();
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    openStream(d, order, [{ type: 'meta', model: 'm' },
      { type: 'tool_pending', id: 'apA', name: 'write_file', args: '{}', index: 0 },
      { type: 'tool_pending', id: 'apB', name: 'edit_file', args: '{}', index: 1 }]);
    await sendAndWait(d, 'Two edits');
    const stopButton = d.q('button[aria-label="Stop generating"]');
    assert.ok(stopButton, 'the real Stop button is shown while the reply streams');
    // Two presses before the screen redraws: the same button, the same handler, twice.
    await d.act(async () => {
      stopButton.dispatchEvent(new d.w.MouseEvent('click', { bubbles: true, cancelable: true }));
      stopButton.dispatchEvent(new d.w.MouseEvent('click', { bubbles: true, cancelable: true }));
    });
    await d.settle(200);
    assert.deepEqual(denyPosts(d).map((r) => r.url).sort(), ['/api/tool-approvals/apA', '/api/tool-approvals/apB'], 'each card is declined once');
    assert.equal(d.q('button[aria-label="Stop generating"]'), null, 'the Stop button is gone once the reply has stopped');
  });
});

test('race: Approve is still on its way when Stop is pressed; Stop does not decline that card, and the card is never shown as Declined', async () => {
  let release;
  const hold = { promise: new Promise((r) => { release = r; }) };
  const { order, handler } = world({ hold });
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    openStream(d, order, [{ type: 'meta', model: 'm' }, CARD]);
    await sendAndWait(d, 'Update my notes');
    await d.click(d.byText('button', 'Approve'));
    assert.deepEqual(order, ['approve:ap1'], 'the approve post is on its way, not answered yet');
    await d.click(d.q('button[aria-label="Stop generating"]'));
    await d.settle(100);
    assert.deepEqual(denyPosts(d).map((r) => r.body.decision), ['approve'], 'no deny post for the card whose answer is in flight');
    assert.deepEqual(order, ['approve:ap1', 'abort']);
    assert.doesNotMatch(d.text(), /Declined/, 'the card is not marked Declined while the server may have taken the approval');
    await d.act(async () => { release(); });
    await d.settle(100);
    assert.deepEqual(denyPosts(d).map((r) => r.body.decision), ['approve'], 'still only the approve post');
    assert.doesNotMatch(d.text(), /Declined/);
    const shared = await d.ssr('/src/shared/stop-approvals.ts');
    assert.equal(shared.answerInFlight.size, 0, 'the in-flight mark is cleared once the answer came back');
    assert.equal(shared.declinedOnStop.has('ap1'), false);
  });
});

test('the helper only looks at the reply it is given: other replies, answered, finished and id-less calls are skipped', async () => {
  const { waitingApprovalIds, declineOnStop, declinedOnStop } = await server.ssrLoadModule('/src/shared/stop-approvals.ts');
  declinedOnStop.clear();
  const reply = { toolCalls: [
    { name: 'a', args: '{}', status: 'pending', approvalId: 'ap-open' },
    { name: 'b', args: '{}', status: 'pending', approvalId: 'ap-open' },
    { name: 'c', args: '{}', status: 'done', approvalId: 'ap-done' },
    { name: 'd', args: '{}', status: 'running', approvalId: 'ap-running' },
    { name: 'e', args: '{}', status: 'pending' },
  ] };
  assert.deepEqual(waitingApprovalIds(reply), ['ap-open']);
  assert.deepEqual(waitingApprovalIds(undefined), []);
  const denied = [];
  assert.deepEqual(declineOnStop(reply, async (id) => { denied.push(id); }), ['ap-open']);
  assert.deepEqual(declineOnStop(reply, async (id) => { denied.push(id); }), [], 'a card is declined once');
  assert.deepEqual(declineOnStop({ toolCalls: [{ name: 'x', args: '{}', status: 'pending', approvalId: 'ap-other' }] }, async () => { throw new Error('offline'); }), ['ap-other'], 'a failing post is swallowed');
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(denied, ['ap-open']);
  assert.ok(declinedOnStop.has('ap-open'), 'a declined card is not answered again by decideTool');
  // A card Stop declined is not listed as an open question again (src/shared/open-approvals.ts), while the server still lists it.
  const { parseOpenApprovals } = await server.ssrLoadModule('/src/shared/open-approvals.ts');
  const listed = { pending: [{ id: 'ap-open', kind: 'write', card: { id: 'ap-open', name: 'write_file', args: '{}' } }, { id: 'ap-new', kind: 'route' }] };
  assert.deepEqual(parseOpenApprovals(listed).map((q) => q.id), ['ap-new']);
  declinedOnStop.clear();
  assert.deepEqual(parseOpenApprovals(listed).map((q) => q.id), ['ap-open', 'ap-new']);
});
