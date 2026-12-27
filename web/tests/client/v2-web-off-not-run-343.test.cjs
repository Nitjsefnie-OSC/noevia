'use strict';
// web#343: with the Web chip OFF the server refuses a web call and says so on the 'tool_result' event (`notRun: true, reason: 'webOff'`).
// The tool card then reads "Not run (web search is off)", never "Done", both as the reply streams and after the saved transcript is
// loaded again. A normal web search still reads "Done". The card state comes only from the event's flags, never from the tool's text.
// jsdom through Vite SSR with a fetch stub that streams the server's events.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const STEP = 'li[data-step-call="tavily_search"]';
const PROJECT = { id: 'p1', name: 'Space', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Rovers', updatedAt: 1, createdAt: 1 }], createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
const REPLY = 'QA reply about the rovers.';
const events = (result) => [
  { type: 'meta', model: 'm' },
  { type: 'tool', index: 0, name: 'tavily_search', args: '{"query":"Mars rovers"}' },
  { type: 'tool_result', index: 0, name: 'tavily_search', ...result },
  { type: 'delta', text: REPLY },
  { type: 'done', model: 'm' },
];
const REFUSED = { notRun: true, reason: 'webOff', text: 'ERROR: web search is off for this turn, so this call was not run.' };
const SEARCHED = { public: true, text: 'Synthetic search result.' };

function world(evs, saved, store) {
  return (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: saved, revision: 'r1' };
    if (rel === '/api/chats/c1/history' && method === 'POST') { if (store) store.history = body.history; return { ok: true, revision: 'r2' }; }
    if (rel === '/api/chat') return sse(...evs);
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
}
async function mountChat(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
}
async function ask(d) {
  await mountChat(d);
  await d.setValue(d.qa('textarea[aria-label="Message"]')[0], 'QA search the web for the latest news about the Mars rovers');
  await d.click(d.qa('button[aria-label="Send"]')[0]);
  await d.waitFor(() => d.text().includes(REPLY) && d.q('button[aria-label="Send"]'), { what: 'the finished reply' });
  await d.settle(200);
}
const header = async (d) => (await d.waitFor(() => d.q(`${STEP} button`), { what: 'the step' })).textContent;

async function liveThenReload(result) {
  const store = {};
  let live;
  await withDom(server, { hash: '#/chat/c1', role: 'member', handler: world(events(result), [], store) }, async (d) => {
    await ask(d);
    live = await header(d);
    await d.waitFor(() => Array.isArray(store.history) && store.history.some((m) => m.role === 'assistant' && m.toolCalls?.length), { what: 'the saved transcript' });
  });
  let reloaded;
  await withDom(server, { hash: '#/chat/c1', role: 'member', handler: world([], store.history) }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => d.text().includes(REPLY), { what: 'the reloaded reply' });
    reloaded = await header(d);
  });
  return { live, reloaded, saved: store.history.find((m) => m.role === 'assistant').toolCalls[0] };
}

test('web#343: a web call refused because web search is off reads "Not run (web search is off)", live and after a reload', async () => {
  const { live, reloaded, saved } = await liveThenReload(REFUSED);
  assert.equal(live, 'Searching: Mars roversNot run (web search is off)', 'the live step');
  assert.doesNotMatch(live, /Done/);
  assert.equal(saved.notRunReason, 'webOff', 'the saved call keeps why it was not run');
  assert.equal(saved.public, undefined, 'a refused call is never a public read');
  assert.equal(reloaded, live, 'the reloaded card reads the same');
});

test('web#343: a normal web search says nothing about not running, live and after a reload', async () => {
  const { live, reloaded, saved } = await liveThenReload(SEARCHED);
  assert.equal(live, 'Searching: Mars rovers');
  assert.equal(saved.notRunReason, undefined);
  assert.equal(reloaded, 'Searching: Mars rovers');
});

test('web#343: a refusal for another reason keeps its own wording, and the tool text alone never changes the state', async () => {
  const other = await liveThenReload({ notRun: true, text: 'ERROR: web search is off for this turn, so this call was not run.' });
  assert.equal(other.live, 'Searching: Mars roversStopped', 'not-run without the webOff reason stays "Stopped"');
  assert.equal(other.saved.notRunReason, undefined);
});
