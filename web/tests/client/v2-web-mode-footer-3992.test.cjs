'use strict';
// #3992: UI copy (no removed "Web chip", actionable Tools sheet guidance in all locales),
// Tools sheet account web-permission state, and turn footer rendering.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROJECT = { id: 'p1', name: 'Synthetic', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Alpha', updatedAt: 2, createdAt: 2 }], createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
const box = (id, label, extra = {}) => ({ id, label, description: '', source: 'mcp', state: 'available', reason: null, reasonCode: null, active: false, tools: [{ name: `${id}_tool`, description: '', write: false, permission: 'allowed', reason: null }], ...extra });

test('#3992 locales: actionable web-off hint & blocked strings exist in every chat locale and never mention Web chip', () => {
  const dir = path.join(__dirname, '..', '..', 'src', 'v2', 'i18n', 'chat');
  const files = fs.readdirSync(dir).filter((f) => f.endsWith('.ts') && f !== 'index.ts' && f !== 'en-US.ts').sort();
  assert.ok(files.length >= 9, `expected >=9 chat locales, got ${files.length}`);
  for (const file of files) {
    const text = fs.readFileSync(path.join(dir, file), 'utf8');
    assert.doesNotMatch(text, /web\s*chip/i, `${file} must not mention removed Web chip`);
    for (const key of ['chat.tool.notRunWebOff', 'chat.tool.notRunWebOffHint', 'chat.tools.webBlocked', 'chat.tools.webUnavailable']) {
      assert.match(text, new RegExp(`"${key.replace(/\./g, '\\.')}"\\s*:\\s*"[^"]+"`), `${file} must define ${key}`);
    }
  }
});

test('#3992 UI: refused webOff tool card shows actionable Tools sheet guidance when expanded', async () => {
  const REPLY = 'Web search was off for this message.';
  const handler = (rel, method) => {
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: [], revision: 'r1' };
    if (rel === '/api/chats/c1/history' && method === 'POST') return { ok: true, revision: 'r2' };
    if (rel === '/api/chat') return sse(
      { type: 'meta', model: 'm' },
      { type: 'tool', index: 0, name: 'tavily_search', args: '{"query":"rust release"}' },
      { type: 'tool_result', index: 0, name: 'tavily_search', notRun: true, reason: 'webOff', text: 'ERROR: tavily_search was not run: Web search is off for this message, so nothing was sent to the web. Ask the user to set Web search to On or Auto in the Tools sheet.' },
      { type: 'delta', text: REPLY },
      { type: 'done', model: 'm' },
    );
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [box('core', 'Core'), box('web-search', 'Web search')] };
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    (await d.ssr('/src/v2/data/chat-tools.ts')).resetChatTools();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.settle(200);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Latest Rust version');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.waitFor(() => d.text().includes(REPLY) && d.q('button[aria-label="Send"]'), { what: 'reply finished' });
    const line = await d.waitFor(() => d.q('[data-live-steps="over"] [data-steps-toggle]'), { what: 'the steps' });
    assert.match(line.getAttribute('aria-label'), /Not run \(web search is off\)$/, 'said without opening anything');
    await d.click(line);
    const trigger = d.q('li[data-step-call="tavily_search"] button');
    assert.match(trigger.textContent, /^Searching.*Not run \(web search is off\)$/);
    await d.click(trigger);
    const hint = await d.waitFor(() => d.q('[data-web-off-hint]'), { what: 'actionable Tools sheet hint' });
    assert.match(hint.textContent, /Tools/i);
    assert.doesNotMatch(hint.textContent, /Web chip/i);
  });
});

test('#3992 UI: Tools sheet disables Web search On when web-search is blocked for the account', async () => {
  const handler = (rel, method) => {
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: [], revision: 'r1' };
    if (rel === '/api/account/preferences' && method === 'GET') return { notifications: { replyFinished: true, approvalNeeded: true }, sendKey: 'enter', locale: 'system' };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.startsWith('/api/toolboxes/permitted')) return {
      mode: 'chat',
      boxes: [
        box('core', 'Core', { source: 'builtin' }),
        box('web-search', 'Web search', { state: 'unavailable', reasonCode: 'blocked', reason: 'Blocked in your tool permissions.' }),
      ],
    };
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    (await d.ssr('/src/v2/data/chat-tools.ts')).resetChatTools();
    (await d.ssr('/src/shared/user-preferences.ts')).clearPreferences();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.settle(200);
    await d.click(await d.waitFor(() => d.q('button[data-control="tools"]'), { what: 'Tools button' }));
    await d.waitFor(() => d.q('[data-tools-sheet]'), { what: 'Tools sheet' });
    const notice = await d.waitFor(() => d.q('[data-web-blocked-note]'), { what: 'blocked web notice' });
    assert.match(notice.textContent, /account|permission|administrator/i);
    const onBtn = d.q('[role="radiogroup"][aria-label="Web search"] [data-choice="on"]');
    assert.equal(onBtn.disabled, true, 'On choice is disabled when web search is blocked for the account');
  });
});
