'use strict';
// C22 search beyond chats (places, Settings pages, project files) and C16 the speed line under a reply (docs/qa/v2-parity-matrix-2026-11-29.md).
// jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

// ── C22 ─────────────────────────────────────────────────────────────────────────────────────

const PAGES = ['Appearance', 'Layout', 'Account', 'Devices', 'Assistant', 'Memory', 'Integrations', 'Privacy', 'Your data', 'Engine'];
const ALL = ['chat', 'agents', 'projects', 'diary', 'engine'];

test('search rules: places and Settings pages that match (a task word says why), files by name in the person\'s own projects, short text finds nothing', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/rail-search.ts');
  assert.deepEqual(m.destinationHits('d', ALL, PAGES), [], 'one letter is not a search');
  assert.equal(m.destinationHits('diary', ALL, PAGES)[0].label, 'Diary', 'a place comes before Settings pages that mention it');
  assert.deepEqual(m.destinationHits('diary', ['chat', 'engine'], PAGES).filter((d) => d.kind === 'place'), [], 'a place this account is not offered is never found');
  const exp = m.destinationHits('export', ALL, PAGES);
  assert.deepEqual(exp.map((d) => [d.kind, d.label, d.slug, d.via]), [['settings', 'Settings · Your data', 'your-data', 'export']]);
  assert.ok(m.destinationHits('passkey', ALL, PAGES).some((d) => d.slug === 'account'));
  assert.deepEqual(m.destinationHits('backup', ALL, PAGES), [], 'Backups is not among the pages offered');
  assert.ok(m.destinationHits('backup', ALL, [...PAGES, 'Backups']).some((d) => d.slug === 'backups'));
  assert.ok(m.destinationHits('e', ALL, PAGES).length === 0);
  assert.ok(m.destinationHits('en', ALL, PAGES).length <= m.MAX_DESTINATIONS);
  const projects = [
    { id: 'p1', name: 'Kitchen', archived: false, files: [{ name: 'dinner-plan.md' }, { name: 'shopping.csv' }, { name: null }] },
    { id: 'p2', name: 'Old', archived: true, files: [{ name: 'dinner-notes.md' }] },
    { id: 'p3', name: 'Garden', files: [{ name: 'Dinner party.pdf' }] },
  ];
  assert.deepEqual(m.fileHits(projects, 'dinner'), [{ projectId: 'p1', projectName: 'Kitchen', file: 'dinner-plan.md' }, { projectId: 'p3', projectName: 'Garden', file: 'Dinner party.pdf' }]);
  assert.deepEqual(m.fileHits(projects, 'd'), []);
  assert.deepEqual(m.fileHits([{ id: 'x', name: 'X' }], 'dinner'), [], 'a project with no file list never throws');
  const many = [{ id: 'p', name: 'P', files: Array.from({ length: 30 }, (_, i) => ({ name: `note-${i}.md` })) }];
  assert.equal(m.fileHits(many, 'note').length, m.MAX_FILES);
});

const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [{ name: 'dinner-plan.md' }, { name: 'shopping.csv' }], chats: [], createdAt: 1, updatedAt: 1 };
const CHATS = [{ id: 'c1', title: 'Dinner ideas', updatedAt: 3, createdAt: 1 }, { id: 'c2', title: 'Budget', updatedAt: 2, createdAt: 1 }];
const opened = [];
async function rail(d) {
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const shell = { isMobile: false, isTablet: false, openSettings: (page) => opened.push(page) };
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/api.ts')).resetProjectFileTextSearch();
  const { CommandPalette } = await d.ssr('/src/v2/shell/CommandPalette.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const h = d.React.createElement;
  await d.mount(h(ShellContext.Provider, { value: shell }, h(TooltipProvider, null, h(WorkspaceProvider, null, h(CommandPalette)))));
  await d.settle(250);
  await d.act(async () => { d.w.dispatchEvent(new d.w.Event('noevia:palette-open')); });
}
const handler = (rel) => (rel === '/api/workspace' ? { projects: [PROJECT], freeChats: CHATS } : rel === '/api/features' ? { flags: {} } : rel.startsWith('/api/chats/search') ? { chats: [] } : undefined);

test('typing in the ⌘K palette also lists places, Settings pages and project files; each opens the right thing; a member is not offered administrator pages', async () => {
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    await rail(d);
    const { PALETTE_EVENT } = await d.ssr('/src/v2/shell/CommandPalette.tsx');
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event(PALETTE_EVENT)); });
    const input = d.q('input[aria-label^="Search chats"]');
    assert.ok(input, 'the search box opens');
    assert.match(input.getAttribute('aria-label'), /files, places and settings/);
    await d.setValue(input, 'dinner');
    await d.settle(60);
    assert.match(d.q('[role="group"][aria-label="Files in your projects"]').textContent, /dinner-plan\.md/);
    assert.match(d.text(), /Dinner ideas/, 'chats still match');
    await d.setValue(input, 'export');
    await d.settle(60);
    const go = d.q('[role="group"][aria-label="Go to"]');
    assert.match(go.textContent, /Settings · Your data/);
    assert.match(go.textContent, /matches “export”/);
    await d.click(go.querySelector('button'));
    assert.deepEqual(opened, ['Your data'], 'opens Settings on that page');
    assert.equal(d.w.location.hash, '#/chat', 'over the page the person is on (#365)');
    assert.equal(d.q('input[aria-label^="Search chats"]'), null, 'choosing a result closes the palette');
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event(PALETTE_EVENT)); });
    await d.setValue(d.q('input[aria-label^="Search chats"]'), 'backup');
    await d.settle(60);
    assert.equal(d.q('[role="group"][aria-label="Go to"]'), null, 'Backups is an administrator page: a member never finds it');
    await d.setValue(d.q('input[aria-label^="Search chats"]'), 'dinner');
    await d.settle(60);
    await d.click(d.q('[role="group"][aria-label="Files in your projects"] button'));
    assert.equal(d.w.location.hash, '#/projects/p1/file/dinner-plan.md', 'a file opens in its project');
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event(PALETTE_EVENT)); });
    await d.setValue(d.q('input[aria-label^="Search chats"]'), 'zzzz');
    await d.waitFor(() => /Nothing matches “zzzz”/.test(d.text()), { what: 'the no-match line, once the files were asked too' });
    assert.doesNotMatch(d.text(), /but see above/);
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/admin/')).length, 0);
  });
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await rail(d);
    const { PALETTE_EVENT } = await d.ssr('/src/v2/shell/CommandPalette.tsx');
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event(PALETTE_EVENT)); });
    await d.setValue(d.q('input[aria-label^="Search chats"]'), 'backup');
    await d.settle(60);
    assert.match(d.q('[role="group"][aria-label="Go to"]').textContent, /Settings · Backups/);
  });
});

// ── C16 ─────────────────────────────────────────────────────────────────────────────────────

test('the usage event adds the first-word time and the speed-up share; nothing the stream did not report is shown as zero', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/reply-stats.ts');
  assert.deepEqual(m.replyExtrasFromUsage({ timeToFirstToken: 0.8, drafted: 100, accepted: 62 }), { firstTokenSeconds: 0.8, mtpRate: 0.62 });
  assert.deepEqual(m.replyExtrasFromUsage({ timeToFirstToken: 2 }), { firstTokenSeconds: 2, mtpRate: null });
  assert.deepEqual(m.replyExtrasFromUsage({ drafted: 10, accepted: 10 }), { firstTokenSeconds: null, mtpRate: 1 });
  assert.equal(m.replyExtrasFromUsage({}), null);
  assert.equal(m.replyExtrasFromUsage({ timeToFirstToken: -1, drafted: 0, accepted: 0 }), null, 'a negative time and no guesses are not facts');
  assert.equal(m.replyExtrasFromUsage({ timeToFirstToken: null, drafted: 5, accepted: 9 }), null, 'more accepted than drafted is not believed');
  assert.equal(m.replyExtrasFromUsage({ timeToFirstToken: 'fast' }), null);
  const stats = { tokensPerSecond: 41.23, completionTokens: 18, elapsedMs: 900 };
  assert.equal(m.statsLine({ stats }), '41.2 tok/s · 18 tokens · 0.9 s');
  assert.equal(m.statsLine({ stats, replyExtras: { firstTokenSeconds: 0.8, mtpRate: 0.62 } }), '41.2 tok/s · 18 tokens · 0.9 s · first word in 0.80 s · speed-up guesses 62% right');
  assert.equal(m.statsLine({ stats, replyExtras: { firstTokenSeconds: 12.34, mtpRate: null } }), '41.2 tok/s · 18 tokens · 0.9 s · first word in 12.3 s');
  assert.equal(m.statsLine({}), '');
  assert.equal(m.statsLine({ stats: { elapsedMs: 0 } }), '', 'no zero is invented');
});

const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
test('a reply\'s speed line shows what the stream reported, in words; what it shows is saved with it (#4713)', async () => {
  const saved = [];
  const h = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', title: 'T', updatedAt: 1, createdAt: 1 }] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: [{ role: 'user', content: 'Earlier' }, { role: 'assistant', content: 'Earlier answer' }], revision: 'r1' };
    if (rel === '/api/chats/c1/history' && method === 'POST') { saved.push(body); return { ok: true, revision: 'r2' }; }
    if (rel === '/api/chat') return sse({ type: 'delta', text: 'Done.' }, { type: 'usage', promptTokens: 20, completionTokens: 18, totalTokens: 38, tokensPerSecond: 41.2, timeToFirstToken: 0.8, drafted: 50, accepted: 30 }, { type: 'done', model: 'm' });
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  await withDom(server, { hash: '#/chat/c1', handler: h }, async (d) => {
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.settle(250);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Plan Friday');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(300);
    assert.match(d.text(), /41\.2 tok\/s · 18 tokens/);
    assert.match(d.text(), /first word in 0\.80 s · speed-up guesses 60% right/);
    const last = saved[saved.length - 1];
    assert.doesNotMatch(JSON.stringify(last), /firstWord|speed-up|replyExtras/, 'the saved chat holds figures, not words');
    const reply = last.history[last.history.length - 1];
    assert.equal(reply.stats.firstTokenSeconds, 0.8, 'noevia#4498: the first word\'s time is');
    assert.equal(reply.stats.completionTokens, 18);
    assert.equal(reply.stats.mtpRate, 0.6, '#4713: and so is the speed-up');
  });
});
