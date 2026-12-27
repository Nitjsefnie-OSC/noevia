'use strict';
// PB41 polish (web#297 R5-1, R5-2, R5-3; Round 1 bug 5 and the filing-card friction) on a chat reply.
// R5-1: the server's `warning` event is a small notice after the answer, not a line that reads as the answer.
// R5-2: the "2 / 2" pager after Regenerate is named "Answer 2 of 2" (group name and tooltip).
// R5-3: the links a public read (web search) returned are listed as Sources under the reply.
// Round 1: a reply stopped before any text says "Stopped before answering." and the filing suggestion does not fill that empty reply; the suggestion
// stands after the first answer instead of moving down with every turn.
// jsdom through Vite SSR with a fetch stub that streams server events (not a real browser). Synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const CHAT = { id: 'c1', title: 'Weekly notes', updatedAt: 1, createdAt: 1 };
const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 };
const FRAME = { frame: { projectId: 'p1', kind: 'idea', tags: ['food'], links: [], confirmed: false, source: 'suggested' } };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });

function world({ events = [], saved = [], framing = false, freeChats = [CHAT] } = {}) {
  const w = { replies: [] };
  w.handler = (rel, method) => {
    if (rel === '/api/features') return { flags: framing ? { chatFraming: true } : {} };
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats };
    if (/^\/api\/chats\/[^/]+\/history$/.test(rel) && method === 'GET') return { history: saved, revision: 'r1' };
    if (/^\/api\/chats\/[^/]+\/history$/.test(rel) && method === 'POST') return { ok: true, revision: 'r2' };
    if (rel === '/api/chat') return sse(...(w.replies.shift() ?? events), { type: 'done', model: 'm' });
    if (rel === '/api/chat-framing/suggest') return FRAME;
    if (rel === '/api/chat-framing/preferences') return { autoAccept: false, keepReasoningTraces: false };
    if (rel === '/api/freechats' && method === 'POST') return { ok: true };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return w;
}
async function mountChat(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const h = d.React.createElement;
  await d.mount(h(TooltipProvider, null, h(WorkspaceProvider, null, h(ChatSurface))));
  await d.settle(250);
}
async function send(d, text) {
  await d.setValue(d.q('textarea[aria-label="Message"]'), text);
  await d.click(d.q('button[aria-label="Send"]'));
  await d.settle(300);
}

test('R5-1: the thinking-budget warning is a small notice after the answer, not text that reads as part of it', async () => {
  const note = 'Thinking reached its budget, so the answer was written without further reasoning.';
  const w = world({ events: [{ type: 'meta', model: 'm' }, { type: 'warning', text: note }, { type: 'delta', text: 'Version 24 is current.' }] });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await mountChat(d);
    await send(d, 'Which version is current?');
    await d.waitFor(() => d.text().includes('Version 24 is current.'), { what: 'the answer' });
    await d.settle(100);
    const reply = d.qa('[data-role="assistant"]').pop();
    const notice = reply.querySelector('[role="note"]');
    assert.ok(notice, 'a notice');
    assert.equal(notice.textContent, note);
    assert.match(notice.className, /text-xs/, 'small');
    assert.doesNotMatch(notice.className, /text-sm/);
    const answer = [...reply.querySelectorAll('div')].find((el) => el.textContent === 'Version 24 is current.' && /text-prose/.test(el.className));
    assert.ok(answer, 'the answer');
    assert.ok(answer.compareDocumentPosition(notice) & d.w.Node.DOCUMENT_POSITION_FOLLOWING, 'the notice comes after the answer');
  });
});

test('R5-2: the answer pager after Regenerate is named "Answer 2 of 2" for screen readers and on hover', async () => {
  const saved = [
    { role: 'user', content: 'Name a colour.', answers: [{ content: 'Blue.' }, { content: 'Green.' }], answer: 1 },
    { role: 'assistant', content: 'Green.' },
  ];
  await withDom(server, { hash: '#/chat/c1', handler: world({ saved }).handler }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => d.text().includes('Green.'), { what: 'the saved reply' });
    const count = d.qa('[data-role="assistant"] span.tabular-nums').find((s) => s.textContent === '2 / 2');
    assert.ok(count, 'the pager');
    const group = count.closest('[role="group"]');
    assert.equal(group.getAttribute('aria-label'), 'Answer 2 of 2');
    assert.equal(count.getAttribute('title'), 'Answer 2 of 2');
  });
});

test('R5-3: links a public read returned show as Sources under the reply (each once, at most five); a private tool\'s links never do', async () => {
  const result = 'Results:\n1. https://nodejs.org/en/about/releases (release list).\n2. https://www.example.org/node-24, and https://nodejs.org/en/about/releases again';
  const events = [
    { type: 'meta', model: 'm' },
    { type: 'tool', index: 0, name: 'search_tool', args: '{}' },
    { type: 'tool_result', index: 0, name: 'search_tool', text: result, public: true },
    { type: 'tool', index: 1, name: 'private_notes', args: '{}' },
    { type: 'tool_result', index: 1, name: 'private_notes', text: 'see https://private.example.net/secret' },
    { type: 'delta', text: 'Node 24 is current.' },
  ];
  await withDom(server, { hash: '#/chat/c1', handler: world({ events }).handler }, async (d) => {
    await mountChat(d);
    await send(d, 'Which Node version is current?');
    await d.waitFor(() => d.text().includes('Node 24 is current.'), { what: 'the answer' });
    await d.settle(100);
    const group = d.q('[data-role="assistant"] [role="group"][aria-label="Sources"]');
    assert.ok(group, 'a Sources list');
    const links = [...group.querySelectorAll('a')];
    assert.deepEqual(links.map((a) => a.textContent), ['nodejs.org', 'example.org']);
    assert.deepEqual(links.map((a) => a.getAttribute('href')), ['https://nodejs.org/en/about/releases', 'https://www.example.org/node-24']);
    assert.ok(links.every((a) => a.getAttribute('rel') === 'noopener noreferrer' && a.getAttribute('target') === '_blank'));
    assert.doesNotMatch(group.textContent, /private\.example\.net/);
    assert.doesNotMatch(group.textContent, /search_tool/, 'no tool name in the list');
  });
});

/** /api/chat sends `events`, then stays open until its request is aborted (Stop). */
function holdStream(d, events) {
  const inner = global.fetch;
  global.fetch = (input, init = {}) => {
    if (String(input).replace(/^https?:\/\/[^/]+/, '') !== '/api/chat') return inner(input, init);
    d.requests.push({ url: '/api/chat', method: 'POST' });
    const enc = new TextEncoder();
    return Promise.resolve(new Response(new ReadableStream({
      start(controller) {
        for (const ev of events) controller.enqueue(enc.encode(`data: ${JSON.stringify(ev)}\n\n`));
        init.signal?.addEventListener('abort', () => controller.error(Object.assign(new Error('aborted'), { name: 'AbortError' })));
      },
    }), { status: 200, headers: { 'content-type': 'text/event-stream' } }));
  };
}

test('Round 1 bug 5: Stop before any text says "Stopped before answering." and the filing suggestion does not fill the empty reply', async () => {
  const w = world({ framing: true, freeChats: [] });
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
    await mountChat(d);
    holdStream(d, [{ type: 'meta', model: 'm' }]);
    await send(d, 'Plan dinners for the week');
    await d.click(await d.waitFor(() => d.q('button[aria-label="Stop generating"]'), { what: 'Stop' }));
    await d.waitFor(() => d.q('button[aria-label="Send"]'), { what: 'the stream to end' });
    await d.settle(200);
    assert.ok(d.requests.some((r) => r.url === '/api/chat-framing/suggest'), 'the suggestion was asked for');
    const reply = d.qa('[data-role="assistant"]').pop();
    assert.match(reply.textContent, /Stopped before answering\./);
    assert.doesNotMatch(reply.textContent, /Stopped\./);
    assert.equal(!!d.q('section[aria-label="Suggested project and tags"]'), false, 'no filing card for an empty reply');
  });
});

test('Round 1 friction: the filing suggestion stands after the first answer and does not move down with each new reply', async () => {
  const w = world({ framing: true, freeChats: [] });
  w.replies.push([{ type: 'delta', text: 'Here is a plan.' }], [{ type: 'delta', text: 'Here is a list.' }]);
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
    await mountChat(d);
    await send(d, 'Plan dinners for the week');
    await d.waitFor(() => d.text().includes('Here is a plan.'), { what: 'the first reply' });
    await d.waitFor(() => d.q('section[aria-label="Suggested project and tags"]'), { what: 'the suggestion' });
    await send(d, 'And a shopping list');
    await d.waitFor(() => d.text().includes('Here is a list.'), { what: 'the second reply' });
    await d.settle(150);
    const cards = d.qa('section[aria-label="Suggested project and tags"]');
    assert.equal(cards.length, 1, 'one card');
    const users = d.qa('[data-role="user"]');
    assert.equal(users.length, 2);
    assert.ok(cards[0].compareDocumentPosition(users[1]) & d.w.Node.DOCUMENT_POSITION_FOLLOWING, 'above the second message');
    assert.ok(d.qa('[data-role="assistant"]')[0].compareDocumentPosition(cards[0]) & d.w.Node.DOCUMENT_POSITION_FOLLOWING, 'after the first answer');
  });
});
