'use strict';
// Review B2: stream events classic handled that v2 dropped: where a reply was served and why (meta.routing), the routing flags the
// server saved (route_remembered), what the model was given (tools_scope, skills_scope) and the wait for the first word (telemetry).
// jsdom through Vite SSR with a fetch stub that streams server events (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Dinners', updatedAt: 1, createdAt: 1 }], createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });

function world(events) {
  return (rel, method) => {
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: [], revision: 'r1' };
    if (rel === '/api/chats/c1/history' && method === 'POST') return { ok: true, revision: 'r2' };
    if (rel === '/api/chat') return sse(...events, { type: 'done', model: 'm' });
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
}
async function sendOne(d, text) {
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

test('meta.routing shows a small badge saying where the reply was served and why', async () => {
  const events = [{ type: 'meta', model: 'small', routing: { route: 'local', reason: 'force-local' } }, { type: 'delta', text: 'Hello.' }];
  await withDom(server, { hash: '#/chat/c1', handler: world(events) }, async (d) => {
    await sendOne(d, 'hi');
    const badge = d.q('[data-testid="route-badge"]');
    assert.ok(badge, 'the badge is there');
    assert.equal(badge.textContent, 'Local');
    assert.equal(badge.getAttribute('data-route'), 'local');
    assert.equal(badge.getAttribute('aria-label'), 'Sent to Local: Force local is on for this chat');
    assert.match(d.text(), /Hello\./);
  });
});

test('a cloud route and a check that could not answer are each worded plainly; the reason code never shows', async () => {
  const events = [{ type: 'meta', model: 'big', routing: { route: 'cloud', reason: 'user-choice' } }, { type: 'delta', text: 'A.' }];
  await withDom(server, { hash: '#/chat/c1', handler: world(events) }, async (d) => {
    await sendOne(d, 'hi');
    assert.equal(d.q('[data-testid="route-badge"]').getAttribute('aria-label'), 'Sent to Cloud: your choice for this message');
  });
  const unavailable = [{ type: 'meta', model: 'small', routing: { route: 'local', reason: 'check-unavailable', detail: 'timeout' } }, { type: 'delta', text: 'B.' }];
  await withDom(server, { hash: '#/chat/c1', handler: world(unavailable) }, async (d) => {
    await sendOne(d, 'hi');
    const badge = d.q('[data-testid="route-badge"]');
    assert.equal(badge.getAttribute('aria-label'), 'Kept on this device. The privacy check was unavailable.');
    assert.equal(badge.getAttribute('data-detail'), 'timeout');
    assert.ok(!d.text().includes('timeout'));
  });
});

test('a routing record that is not a route target shows no badge', async () => {
  const events = [{ type: 'meta', model: 'small', routing: { route: 'moon', reason: 'whim' } }, { type: 'delta', text: 'C.' }];
  await withDom(server, { hash: '#/chat/c1', handler: world(events) }, async (d) => {
    await sendOne(d, 'hi');
    assert.equal(d.q('[data-testid="route-badge"]'), null);
    assert.match(d.text(), /C\./);
  });
});

test('tools_scope and skills_scope give a "Using … · Skill …" line for the reply', async () => {
  const events = [
    { type: 'tools_scope', text: 'Diary, Web search', boxes: [{ id: 'diary', label: 'Diary', inApp: true }, { id: 'web-search', label: 'Web search', inApp: true }] },
    { type: 'skills_scope', text: 'Meal planner' },
    { type: 'delta', text: 'D.' },
  ];
  await withDom(server, { hash: '#/chat/c1', handler: world(events) }, async (d) => {
    await sendOne(d, 'hi');
    const line = d.q('[data-testid="tool-scope"]');
    assert.ok(line);
    assert.match(line.textContent, /^Tools available: .*Diary.*Web search.* · Skill: Meal planner$/);
    assert.equal(line.getAttribute('title'), 'What noevia gave the model for this reply');
  });
});

test('"all tools" is said in words, and a reply with neither scope has no line', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: world([{ type: 'tools_scope', text: 'all tools' }, { type: 'delta', text: 'E.' }]) }, async (d) => {
    await sendOne(d, 'hi');
    assert.equal(d.q('[data-testid="tool-scope"]').textContent, 'Tools available: all tools');
  });
  await withDom(server, { hash: '#/chat/c1', handler: world([{ type: 'tools_scope', text: '' }, { type: 'delta', text: 'F.' }]) }, async (d) => {
    await sendOne(d, 'hi');
    assert.equal(d.q('[data-testid="tool-scope"]'), null);
  });
});

test('telemetry puts the wait for the first word on the reply\'s speed line', async () => {
  const events = [{ type: 'telemetry', phase: 'streaming', model: 'small', timeToFirstToken: 0.42 }, { type: 'delta', text: 'G.' }];
  await withDom(server, { hash: '#/chat/c1', handler: world(events) }, async (d) => {
    await sendOne(d, 'hi');
    assert.match(d.text(), /first word in 0\.42 s/);
  });
});

test('route_remembered patches the open chat with the saved routing flags', async () => {
  const events = [{ type: 'route_remembered', forceLocal: true, allowCloud: false }, { type: 'delta', text: 'H.' }];
  await withDom(server, { hash: '#/chat/c1', handler: world(events) }, async (d) => {
    await sendOne(d, 'hi');
    const saved = d.requests.filter((r) => r.method !== 'GET' && JSON.stringify(r.body ?? '').includes('"forceLocal":true'));
    assert.ok(saved.length >= 1, 'the chat list was saved with forceLocal on: ' + d.requests.map((r) => r.method + ' ' + r.url).join(', '));
    assert.ok(saved.some((r) => JSON.stringify(r.body).includes('"allowCloud":false')));
  });
});

test("#4034: tool-scope labels tools as available when no tool call ran, never falsely saying Using", async () => {
  const events = [
    { type: "tools_scope", text: "Core tools, Web search", boxes: [{ id: "core", label: "Core tools", inApp: true }, { id: "web-search", label: "Web search", inApp: true }] },
    { type: "delta", text: "Answered from memory without calling web search." },
  ];
  await withDom(server, { hash: "#/chat/c1", handler: world(events) }, async (d) => {
    await sendOne(d, "What is the official URL for the Rust programming language book?");
    const line = d.q("[data-testid=\"tool-scope\"]");
    assert.ok(line);
    assert.doesNotMatch(line.textContent, /^Using:/, "must not claim Using: when no tool ran");
    assert.match(line.textContent, /^Tools available:/);
  });
});

test("#4034: tool-scope says Using: once a tool call actually ran on the turn", async () => {
  const events = [
    { type: "tools_scope", text: "Core tools, Web search", boxes: [{ id: "core", label: "Core tools", inApp: true }, { id: "web-search", label: "Web search", inApp: true }] },
    { type: "tool", index: 0, name: "web_search", args: "{\"query\":\"sqlite wal\"}" },
    { type: "tool_result", index: 0, name: "web_search", text: "{\"results\":[]}", public: true },
    { type: "delta", text: "Checked the docs." },
  ];
  await withDom(server, { hash: "#/chat/c1", handler: world(events) }, async (d) => {
    await sendOne(d, "Search sqlite wal");
    const line = d.q('[data-testid="tool-scope"]');
    assert.ok(line);
    assert.match(line.textContent, /^Using: .*Web search/);
  });
});
