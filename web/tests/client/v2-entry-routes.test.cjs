'use strict';
// Old addresses (docs/qa/v2-classic-removal-plan-2026-11-29.md "Old addresses and bookmarks"): every address classic used lands on the matching v2 screen.
// The mapping is one pure function (src/v2/lib/entry-routes.ts), tested row by row, against classic's own path grammar while it still exists, and through
// the shell for the two hash commands. jsdom through Vite SSR (not a real browser; the real address bar is checked in Chrome by scratch-v2-qa/sonnet-g10/).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const load = (p) => server.ssrLoadModule(p);
const act = async (loc, opts) => (await load('/src/v2/lib/entry-routes.ts')).entryAction(loc, opts);

// [old address, expected v2 address]. This is the table the removal plan lists.
const TABLE = [
  ['/c/abc123', '/#/chat/abc123'],
  ['/c/chat-1_x', '/#/chat/chat-1_x'],
  ['/p/proj-9', '/#/projects/proj-9'],
  ['/p/proj-9/chats', '/#/projects/proj-9'],
  ['/p/proj-9/new', '/#/projects/proj-9'],
  ['/p/proj-9/sources', '/#/projects/proj-9'],
  ['/p/proj-9/research', '/#/projects/proj-9/research'],
  ['/p/proj-9/browser', '/#/projects/proj-9/browser'],
  ['/p/proj-9/code', '/#/agents/tasks'],
  ['/projects', '/#/projects'],
  ['/diary', '/#/diary'],
  ['/archived', '/#/archived'],
  ['/code', '/#/agents/tasks'],
  ['/models', '/#/engine'],
  ['/models/Synth3-27B-Q8_0', '/#/engine'],
  ['/settings', '/#/settings/appearance'],
  ['/settings/appearance', '/#/settings/appearance'],
  ['/settings/keyboard', '/#/settings/keybindings'],
  ['/settings/personalization', '/#/settings/assistant'],
  ['/settings/memory', '/#/settings/memory'],
  ['/settings/notifications', '/#/settings/account'],
  ['/settings/data', '/#/settings/your-data'],
  ['/settings/profile', '/#/settings/account'],
  ['/settings/security', '/#/settings/account'],
  ['/settings/diary', '/#/settings/integrations'],
  ['/settings/connectors', '/#/settings/integrations'],
  ['/settings/providers', '/#/settings/integrations'],
  ['/settings/users', '/#/settings/members'],
  ['/settings/address', '/#/settings/web-address'],
  ['/settings/features', '/#/settings/features'],
  ['/settings/experimental', '/#/settings/features'],
  ['/settings/backups', '/#/settings/backups'],
  ['/settings/usage', '/#/engine/usage'],
  ['/settings/models', '/#/engine'],
  ['/settings/machines', '/#/engine/machines'],
  ['/settings/status', '/#/engine'],
  ['/settings/capabilities', '/#/engine'],
  // The ids Settings used to have resolve through classic's own aliases first.
  ['/settings/general', '/#/settings/appearance'],
  ['/settings/language', '/#/settings/appearance'],
  ['/settings/shortcuts', '/#/settings/keybindings'],
  ['/settings/instructions', '/#/settings/assistant'],
  ['/settings/account', '/#/settings/account'],
  ['/settings/archived', '/#/settings/your-data'],
  ['/customise', '/#/settings/integrations'],
  ['/customise/skills', '/#/settings/integrations'],
  ['/customise/connectors', '/#/settings/integrations'],
  ['/customize/mcp', '/#/settings/integrations'],
  ['/plugins', '/#/settings/integrations'],
  ['/index.html', '/'],
  ['/chat', '/#/chat'],
];

test('the removal plan\'s table: every old address maps to its v2 address, as a replace of the address bar', async () => {
  for (const [old, expected] of TABLE) {
    const r = await act({ pathname: old });
    assert.deepEqual([r.kind, r.url], ['replace', expected], old);
    assert.equal(r.notice, undefined, `${old}: no notice`);
  }
});

test('this page\'s own addresses are kept, and /device is the approval page itself', async () => {
  assert.deepEqual(await act({ pathname: '/' }), { kind: 'keep' });
  assert.deepEqual(await act({ pathname: '/', hash: '#/engine/usage' }), { kind: 'keep' });
  assert.deepEqual(await act({ pathname: '/', search: '?invite=tok' }), { kind: 'keep' }, 'an invitation link is at /: nothing to rewrite');
  assert.deepEqual(await act({ pathname: '/ui-v2.html', hash: '#/chat' }), { kind: 'keep' }, 'the preview address keeps working');
  assert.deepEqual(await act({ pathname: '/device', search: '?code=bcdf-ghjk' }), { kind: 'device', code: 'bcdf-ghjk' });
  assert.deepEqual(await act({ pathname: '/device/' }), { kind: 'device', code: '' });
  assert.notEqual((await act({ pathname: '/devices' })).kind, 'device');
  // Once the server serves this page at /, the preview address folds into it with the same hash.
  assert.deepEqual(await act({ pathname: '/ui-v2.html', hash: '#/agents/tasks' }, { servedAtRoot: true }), { kind: 'replace', url: '/#/agents/tasks' });
  assert.deepEqual(await act({ pathname: '/ui-v2.html', search: '?invite=t' }, { servedAtRoot: true }), { kind: 'replace', url: '/?invite=t' });
  assert.deepEqual(await act({ pathname: '/index.html', hash: '#/diary' }), { kind: 'replace', url: '/#/diary' }, 'a hash already on the address is kept');
});

test('only the one-time ?invite= and ?recovery= links survive the rewrite; everything else on the query is dropped', async () => {
  assert.equal((await act({ pathname: '/c/abc', search: '?invite=tok123' })).url, '/?invite=tok123#/chat/abc');
  assert.equal((await act({ pathname: '/settings/security', search: '?recovery=rec9' })).url, '/?recovery=rec9#/settings/account');
  assert.equal((await act({ pathname: '/c/abc', search: '?utm=x&code=BCDF&_shell=1&invite=t' })).url, '/?invite=t#/chat/abc');
  assert.equal((await act({ pathname: '/c/abc', search: '?utm=x' })).url, '/#/chat/abc');
  assert.equal((await act({ pathname: '/c/abc', search: '?invite=' })).url, '/#/chat/abc', 'an empty token is not kept');
  assert.equal((await act({ pathname: '/c/abc', search: '%%%bad' })).url, '/#/chat/abc', 'an unreadable query never throws');
});

test('Spaces and Assistants links land on their own v2 routes (no notice); a junk id falls back to chat home', async () => {
  const m = await load('/src/v2/lib/entry-routes.ts');
  const want = { '/spaces': '/#/spaces', '/spaces/s1': '/#/spaces/s1', '/spaces/s1/page-2': '/#/spaces/s1/page-2', '/assistants': '/#/assistants', '/assistants/cw1': '/#/assistants/cw1' };
  for (const [old, url] of Object.entries(want)) {
    const r = m.entryAction({ pathname: old });
    assert.deepEqual([r.kind, r.url, r.notice], ['replace', url, undefined], old);
  }
  assert.equal(m.entryAction({ pathname: '/spaces/', search: '?utm=x' }).url, '/#/spaces', 'a trailing slash and tracking words are dropped');
  assert.equal(m.entryAction({ pathname: '/spaces/s1', hash: '#/chat/abc' }).url, '/#/chat/abc', 'a typed hash wins over the old path');
  for (const bad of ['/spaces/a b', '/spaces/s1/p/x', '/spaces/s1/a b', '/assistants/a/b', '/assistants/a%20b', '/spaces/' + 'x'.repeat(121)]) {
    const r = m.entryAction({ pathname: bad });
    assert.deepEqual([r.kind, r.url], ['replace', '/'], bad);
  }
  assert.equal(m.SPACES_NOTICE, undefined, 'the old "not part of this version" notice is gone');
});

test('junk, truncated and hostile paths fall back to the chat home, never throw, never leave the site', async () => {
  const m = await load('/src/v2/lib/entry-routes.ts');
  for (const bad of ['/c', '/c/', '/c/a b', '/c/a/b', '/c/' + 'x'.repeat(121), '/p', '/p/a/b/c', '/p/x/nope', '/projects/x', '/diary/x', '/models/a/b', '/settings/a/b', '/settings/Bad!', '/wat', '/random/path', '//evil.example/x', '/\\evil', '/c/%E0%A4%A', '/' + 'a'.repeat(600)]) {
    const r = m.entryAction({ pathname: bad });
    assert.equal(r.kind, 'replace', bad);
    assert.equal(r.url, '/', `${bad} reads as a new chat, as in classic`);
    assert.ok(r.url.startsWith('/') && !r.url.startsWith('//'));
  }
  assert.doesNotThrow(() => m.entryAction({ pathname: undefined }));
  assert.doesNotThrow(() => m.entryAction({ pathname: '/c/abc', hash: undefined, search: undefined }));
});

test('a hash typed after an old path wins over the path, except for the settings command', async () => {
  const m = await load('/src/v2/lib/entry-routes.ts');
  assert.equal(m.entryAction({ pathname: '/c/abc', hash: '#/projects/p1' }).url, '/#/projects/p1');
  assert.equal(m.entryAction({ pathname: '/settings/security', hash: '#/settings/backups' }).url, '/#/settings/account', 'a settings address names the page by its path');
});

test('hash commands: #/settings/<page> opens a page, an unknown page opens the first, #/archived opens the archived list; they are not unknown surfaces', async () => {
  const m = await load('/src/v2/lib/entry-routes.ts');
  assert.deepEqual(m.hashCommand('#/settings/backups'), { kind: 'settings', category: 'Backups' });
  assert.deepEqual(m.hashCommand('#/settings/your-data'), { kind: 'settings', category: 'Your data' });
  assert.deepEqual(m.hashCommand('#/settings/web-address'), { kind: 'settings', category: 'Web address' });
  assert.deepEqual(m.hashCommand('#/settings/nope'), { kind: 'settings', category: 'Appearance' });
  assert.deepEqual(m.hashCommand('#/settings'), { kind: 'settings', category: 'Appearance' });
  assert.deepEqual(m.hashCommand('#/archived'), { kind: 'archived' });
  assert.equal(m.hashCommand('#/chat'), null);
  assert.equal(m.hashCommand('#/settingsx'), null);
  assert.equal(m.hashCommand(''), null);
  for (const slug of Object.keys(m.SETTINGS_PAGES)) assert.ok(m.SETTINGS_PAGES[slug]);
  await withDom(server, { hash: '#/settings/security' }, async (d) => {
    const r = await d.ssr('/src/v2/shell/routes.ts');
    assert.equal(r.hashIsUnknownSurface(), false, 'a command is not rewritten to chat before the shell handles it');
    d.w.location.hash = '#/vault';
    assert.equal(r.hashIsUnknownSurface(), true, 'a genuinely unknown address still is');
  });
});

// ── Through the shell ───────────────────────────────────────────────────────────────────────

const WS = { projects: [], freeChats: [{ id: 'c1', title: 'Live chat', updatedAt: 2, createdAt: 1 }, { id: 'c2', title: 'Old archived chat', updatedAt: 1, createdAt: 1, archived: true }] };
async function shell(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.settle(300);
}
const handler = (rel) => (rel === '/api/workspace' ? WS : undefined);

test('through the shell: #/settings/<page> opens that Settings page once and puts the address back to chat home', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/backups', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => d.q('nav[aria-label="Settings pages"] [aria-current="page"]'), { what: 'the open Settings page' }); // the Settings dialog is a lazy chunk (#160)
    assert.ok(d.q('[role="dialog"]'), 'Settings is open');
    assert.equal(d.q('nav[aria-label="Settings pages"] [aria-current="page"]').textContent.trim().startsWith('Backups'), true);
    assert.equal(d.w.location.hash, '#/chat', 'Back and reload do not repeat the command');
  });
  await withDom(server, { role: 'member', hash: '#/settings/backups', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => d.q('nav[aria-label="Settings pages"] [aria-current="page"]'), { what: 'the open Settings page' }); // the Settings dialog is a lazy chunk (#160)
    assert.equal(d.q('nav[aria-label="Settings pages"] [aria-current="page"]').textContent.trim().startsWith('Appearance'), true, 'an administrator page falls back to the first page for a member');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/admin/')).length, 0, 'and a member sends no administrator request');
  });
});

test('through the shell: #/archived shows the archived chats, and a notice on chat home can be dismissed', async () => {
  await withDom(server, { role: 'member', hash: '#/archived', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => /Old archived chat/.test(d.text()), { what: 'the archived list' });
    assert.match(d.text(), /Old archived chat/, 'the archived list is open');
    assert.doesNotMatch(d.text(), /Live chat/);
    assert.equal(d.w.location.hash, '#/chat');
  });
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    const m = await d.ssr('/src/v2/lib/entry-routes.ts');
    m.setEntryNotice('Some one-line notice for this test.');
    await shell(d);
    await d.waitFor(() => d.q('[role="status"]')?.textContent.includes('one-line notice'), { what: 'the notice' });
    assert.equal(d.q('[role="status"]').textContent.includes('one-line notice'), true);
    await d.click(d.byText('button', 'Dismiss'));
    assert.equal(d.text().includes('one-line notice'), false);
    m.setEntryNotice('');
  });
});

test('main.tsx runs the mapping before anything renders and keeps the invite link readable for the stale-page reload', () => {
  const main = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'main.tsx'), 'utf8');
  const at = (s) => main.indexOf(s);
  assert.ok(at('entryAction(') > 0 && at('entryAction(') < at('createRoot('), 'before render');
  assert.ok(at("window.history.replaceState(null, '', entry.url)") > at('entryAction('));
  assert.ok(at('const openedWith') > at('replaceState'), 'the stale-page guard comes back to the rewritten address');
  assert.match(main, /entry\.kind === 'device'/);
});

test('review B6: /models?section= lands on the Engine page; measuring and fitting sections on its Auto-tune tab; anything else on Engine; the section word never leaks', async () => {
  const m = await load('/src/v2/lib/entry-routes.ts');
  const want = { '?section=performance': '/#/engine/autotune', '?section=hardware': '/#/engine/autotune', '?section=benchmarks': '/#/engine/autotune', '?section=overview': '/#/engine/autotune',
    '?section=models': '/#/engine', '?section=routing': '/#/engine', '?section=advanced': '/#/engine', '?section=nonsense': '/#/engine', '?section=': '/#/engine', '': '/#/engine' };
  for (const [search, url] of Object.entries(want)) assert.deepEqual([m.entryAction({ pathname: '/models', search }).kind, m.entryAction({ pathname: '/models', search }).url], ['replace', url], search || '(none)');
  assert.equal(m.entryAction({ pathname: '/models/Synth', search: '?section=performance' }).url, '/#/engine', 'the per-model address keeps no section');
  assert.equal(m.entryAction({ pathname: '/models', search: '?section=performance', hash: '#/chat/abc' }).url, '/#/chat/abc', 'a typed hash still wins');
  assert.equal(m.entryAction({ pathname: '/models', search: '?section=%%%' }).url, '/#/engine', 'an unreadable query never throws');
});

// Only the bare entry can use a preferred workspace. Commands and old bookmarks always win.
test('the first permitted visit opens Agent, and choosing Classic changes the next bare visit', async () => {
  await withDom(server, { hash: '', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => d.q('[data-mode="agent"][aria-pressed="true"]'), { what: 'Agent selected on entry' });
    assert.equal(d.w.location.hash, '#/agents');
    await d.click(d.q('[data-mode="classic"]'));
    await d.waitFor(() => d.q('[data-mode="classic"][aria-pressed="true"]'), { what: 'Classic selected' });
    assert.equal(d.w.location.hash, '#/chat');
    assert.equal(d.w.localStorage.getItem('noevia.v2.startMode.u1'), '"classic"');
    await d.mount(null);
    d.w.history.replaceState(null, '', '/');
    await shell(d);
    assert.ok(d.q('[data-mode="classic"][aria-pressed="true"]'));
    assert.equal(d.w.location.hash, '');
  });
});

test('the mode switch restores both subroutes without persisting either address', async () => {
  await withDom(server, { hash: '#/projects', handler }, async (d) => {
    await shell(d);
    assert.ok(d.q('[data-mode="classic"][aria-pressed="true"]'));
    await d.click(d.q('[data-mode="agent"]'));
    await d.waitFor(() => d.w.location.hash === '#/agents');
    await d.act(async () => { d.w.location.hash = '#/agents/tasks'; });
    await d.settle(50);
    await d.click(d.q('[data-mode="classic"]'));
    await d.waitFor(() => d.w.location.hash === '#/projects');
    await d.settle(50);
    await d.click(d.q('[data-mode="agent"]'));
    await d.waitFor(() => d.w.location.hash === '#/agents/tasks');
    assert.equal(d.w.localStorage.getItem('noevia.v2.startMode.u1'), '"agent"');
  });
});

test('a saved choice cannot grant a member access to Agents', async () => {
  await withDom(server, { role: 'member', hash: '', handler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.startMode.u1', '"agent"');
    await shell(d);
    assert.equal(d.w.location.hash, '');
    assert.equal(d.q('[data-mode="agent"]'), null);
    assert.equal(d.q('[data-workspace-frame]'), null);
  });
});

test('Machines from the Agent rail opens Engine in Agent mode; Models from the classic list opens it in Classic; the switch follows', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler }, async (d) => {
    await shell(d);
    await d.waitFor(() => d.q('[data-agent-rail]'), { what: 'agent rail' });
    await d.click(d.byText('[data-agent-rail] button', 'Machines'));
    await d.waitFor(() => d.w.location.hash === '#/engine', { what: 'Engine opened' });
    await d.settle(100);
    assert.ok(d.q('[data-mode="agent"][aria-pressed="true"]'), 'Engine reached as Machines stays in Agent mode');
    assert.ok(d.q('[data-agent-rail]'), 'the agent rail stays');
    assert.equal(d.byText('[data-agent-rail] button', 'Machines').getAttribute('aria-current'), 'page');
    assert.equal((await d.ssr('/src/v2/shell/mode-intent.ts')).getModeIntent(), 'agent', 'the way in is remembered for this tab');
    await d.click(d.q('[data-mode="classic"]'));
    await d.settle(100);
    assert.equal(d.q('[data-agent-rail]'), null);
    await d.click(d.byText('nav button', 'Models'));
    await d.waitFor(() => d.w.location.hash === '#/engine', { what: 'Engine opened from the classic list' });
    await d.settle(100);
    assert.ok(d.q('[data-mode="classic"][aria-pressed="true"]'), 'Engine reached as Models is Classic');
    assert.equal(d.q('[data-agent-rail]'), null);
    await d.click(d.q('[data-mode="agent"]'));
    await d.settle(100);
    assert.ok(d.q('[data-mode="agent"][aria-pressed="true"]') && d.q('[data-agent-rail]'), 'choosing Agent brings back Machines');
    assert.equal(d.w.location.hash, '#/engine');
  });
});

test('a bare #/engine link with no way in recorded opens as Models in Classic, as before', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    d.w.sessionStorage.removeItem('noevia.v2.modeIntent');
    (await d.ssr('/src/v2/shell/mode-intent.ts')).setModeIntent('classic');
    await shell(d);
    await d.settle(100);
    assert.ok(d.q('[data-mode="classic"][aria-pressed="true"]'));
    assert.equal(d.q('[data-agent-rail]'), null);
  });
});

test('a member whose Agents access is confirmed after the first paint still lands on Agent, not on Chat first', async () => {
  let answer;
  const late = new Promise((r) => { answer = r; });
  const memberHandler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return late.then(() => ({ needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } }));
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '', handler: memberHandler }, async (d) => {
    const seen = [];
    d.w.addEventListener('hashchange', () => seen.push(d.w.location.hash));
    await shell(d);
    assert.equal(d.w.location.hash, '', 'nothing is decided while the probe is out');
    assert.equal(d.q('[data-surface="chat"] textarea, main textarea'), null, 'Chat is not shown in the meantime');
    answer();
    await d.waitFor(() => d.w.location.hash === '#/agents', { what: 'the member lands on Agent' });
    assert.ok(!seen.includes('#/chat'), 'the address never went through Chat');
    await d.waitFor(() => d.q('[data-mode="agent"][aria-pressed="true"]'), { what: 'Agent selected' });
  });
});
