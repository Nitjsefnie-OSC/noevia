'use strict';
// A message Gemini turned down (a 429, which may or may not be the plan's limit): the page words it from the event's code, in the interface language, and keeps the
// server's sentence for anything it does not know. jsdom through Vite SSR; the events have the shape core/server/chat.cjs sends.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const HISTORY = [{ role: 'user', content: 'Hi' }, { role: 'assistant', content: 'Hello.', model: 'gemini-cli' }];
const by = { kind: 'account', label: 'Gemini', provider: 'gemini-cli' };

async function failed(event) {
  let said = null;
  const handler = (rel, method) => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { perChatModel: true, cliSignIn: true, aiPane: true } };
    if (p === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', title: 'Dinners', updatedAt: 1, createdAt: 1, source: 'cli:gemini-cli', model: 'gemini-cli' }] };
    if (p === '/api/chats/c1/history' && method === 'GET') return { history: HISTORY, revision: 'r1' };
    if (p === '/api/chat') return new Response([{ type: 'meta', model: 'gemini-cli', answeredBy: by }, event].map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
    if (p.startsWith('/api/tool-approvals')) return { pending: [] };
    if (p.includes('/context-window')) return { meter: null };
    if (p.includes('/context')) return { project: null };
    return method === 'GET' ? undefined : { ok: true };
  };
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.waitFor(() => /Hello\./.test(d.text()), { what: 'the chat' });
    await d.setValue(d.qa('textarea[aria-label="Message"]')[0], 'And now?');
    await d.click(d.qa('button[aria-label="Send"]')[0]);
    await d.waitFor(() => d.qa('[data-role="assistant"] [role="alert"]').length, { what: 'the failure' });
    said = d.qa('[data-role="assistant"] [role="alert"] span')[0].textContent;
  });
  return said;
}

test('what a sign-in turned down is said in the page\'s own words, and never as a reached limit', async () => {
  const said = await failed({ type: 'error', text: 'Server words.', code: 'sign_in_turned_down', account: 'Gemini' });
  assert.equal(said, 'Gemini turned this message down for now. That can be your plan’s limit. Try again later, or pick another model.');
});

test('a code or a name the page does not know keeps the server\'s sentence', async () => {
  assert.equal(await failed({ type: 'error', text: 'Server words.', code: 'sign_in_turned_down', account: 'Moon' }), 'Server words.');
  assert.equal(await failed({ type: 'error', text: 'Server words.' }), 'Server words.');
});
