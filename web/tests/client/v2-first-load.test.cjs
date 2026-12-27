'use strict';
// The first screen asks for what it needs together, and a long chat draws only the row that changed. jsdom through Vite SSR, not a real browser;
// the times on a slowed phone are measured by qa/first-load-time.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const WEB = path.join(__dirname, '..', '..');
const read = (...p) => fs.readFileSync(path.join(WEB, ...p), 'utf8');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PREFS = { notifications: {}, sendKey: 'enter', locale: 'system', tools: { personal: [], off: [] } };
const user = { id: 'u1', username: 'someone', displayName: 'Someone', role: 'member', onboarded: true };
const asked = (d, url) => d.requests.filter((r) => r.url === url).length;
async function fresh(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/user-preferences.ts')).clearPreferences();
}

test('settings and switches are asked for once the session is known, before the app is there, and only once each', async () => {
  const handler = (rel) => (rel === '/api/auth/session' ? { user } : rel === '/api/account/preferences' ? PREFS : rel === '/api/features' ? { flags: {} } : undefined);
  await withDom(server, { handler }, async (d) => {
    await fresh(d);
    const { SessionGate } = await d.ssr('/src/v2/data/session.tsx');
    const { fetchForAccount } = await d.ssr('/src/v2/data/first-load.ts');
    const prefs = await d.ssr('/src/shared/user-preferences.ts');
    const { fetchFeatureFlags } = await d.ssr('/src/shared/features/api.ts');
    const h = d.React.createElement;
    await d.mount(h(SessionGate, { onSignedIn: fetchForAccount, signIn: () => h('p', null, 'sign in') }, h('p', { id: 'app' }, 'app')));
    await d.waitFor(() => d.q('#app') && prefs.preferencesLoaded(), { what: 'the app and its settings' });
    assert.equal(asked(d, '/api/account/preferences'), 1);
    assert.equal(asked(d, '/api/features'), 1);
    await fetchFeatureFlags();
    assert.equal(asked(d, '/api/features'), 1, 'the app gets the answer that is there');
  });
});

test('somebody who is not signed in: nothing of an account is asked for', async () => {
  await withDom(server, { handler: () => undefined }, async (d) => {
    await fresh(d);
    const { SessionGate } = await d.ssr('/src/v2/data/session.tsx');
    const { fetchForAccount } = await d.ssr('/src/v2/data/first-load.ts');
    const h = d.React.createElement;
    await d.mount(h(SessionGate, { onSignedIn: fetchForAccount, signIn: () => h('p', { id: 'out' }, 'sign in') }, h('p', null, 'app')));
    await d.waitFor(() => d.q('#out'), { what: 'the sign-in page' });
    assert.equal(asked(d, '/api/account/preferences') + asked(d, '/api/features'), 0);
  });
});

test('the language gate opens at once when the settings are there, and does not ask again', async () => {
  await withDom(server, { handler: (rel) => (rel === '/api/account/preferences' ? PREFS : undefined) }, async (d) => {
    await fresh(d);
    const prefs = await d.ssr('/src/shared/user-preferences.ts');
    assert.equal(prefs.preferencesLoaded(), false);
    await prefs.loadPreferences();
    assert.equal(prefs.preferencesLoaded(), true);
    const { SignedInApp } = await d.ssr('/src/v2/shell/SignedIn.tsx');
    await d.mount(d.React.createElement(SignedInApp));
    assert.ok(d.requests.some((r) => r.url === '/api/workspace'), 'the app is open');
    assert.equal(asked(d, '/api/account/preferences'), 1);
    prefs.clearPreferences();
    assert.equal(prefs.preferencesLoaded(), false, 'another account starts by not knowing');
  });
});

test('the language gate opens too when the settings come between its first drawing and its effect', async () => {
  await withDom(server, { handler: (rel) => (rel === '/api/account/preferences' ? PREFS : undefined) }, async (d) => {
    await fresh(d);
    const prefs = await d.ssr('/src/shared/user-preferences.ts');
    const { SignedInApp } = await d.ssr('/src/v2/shell/SignedIn.tsx');
    const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
    const h = d.React.createElement;
    let arrive; const real = globalThis.fetch;
    globalThis.fetch = (url, init) => (String(url).endsWith('/api/account/preferences') ? new Promise((ok) => { arrive = () => ok(json(PREFS)); }) : real(url, init));
    void prefs.loadPreferences();
    globalThis.fetch = real;
    // A sibling whose layout effect runs in between: the answer lands there. Without act(), so that React runs its effects in a later task, as in a browser.
    let between = false;
    function Between() { d.React.useLayoutEffect(() => { arrive(); setTimeout(() => { between = prefs.preferencesLoaded(); }); }, []); return null; }
    globalThis.IS_REACT_ACT_ENVIRONMENT = false;
    const host = d.w.document.body.appendChild(d.w.document.createElement('div'));
    const root = require('react-dom/client').createRoot(host);
    try {
      root.render(h(SessionContext.Provider, { value: { user, signOut: async () => {}, setDiaryEnabled() {} } }, h(Between), h(SignedInApp)));
      for (let i = 0; i < 100 && !d.requests.some((r) => r.url === '/api/workspace'); i++) await new Promise((r) => setTimeout(r, 50));
      assert.ok(between, 'the settings came at that moment');
      assert.ok(d.requests.some((r) => r.url === '/api/workspace'), 'the app is open');
    } finally { root.unmount(); await new Promise((r) => setTimeout(r, 20)); globalThis.IS_REACT_ACT_ENVIRONMENT = true; }
  });
});

test('main.tsx: the code comes ahead only where somebody was signed in, and not on /device', () => {
  assert.match(read('src', 'v2', 'main.tsx'), /if \(!devicePage\) requestAnimationFrame\(\(\) => window\.setTimeout\(fetchAppAhead\)\);/);
  assert.match(read('src', 'v2', 'data', 'first-load.ts'), /if \(!last\) return;\n  quiet\(import\('\.\.\/shell\/SignedIn'\)\);/);
});

test('the page he opens: its own files are asked for with the app, nobody else\'s, and none where nobody was signed in', async () => {
  await withDom(server, { hash: '#/agents', handler: () => undefined }, async (d) => {
    await fresh(d);
    const { pageAhead, fetchPageAhead, fetchAppAhead, HOME_KEY } = await d.ssr('/src/v2/data/first-load.ts');
    const { writePref } = await d.ssr('/src/v2/lib/persist.ts');
    d.w.document.head.innerHTML = ['novie|/v2-assets/N.js', 'novie|/v2-assets/N.css', 'code|/v2-assets/C.js'].map((x) => x.split('|')).map(([p, f]) => `<link rel="code-of-page" data-page="${p}" href="${f}">`).join('');
    const rels = () => d.qa('head link').map((l) => `${l.getAttribute('href')} ${l.rel}${l.getAttribute('as') ? ` ${l.getAttribute('as')}` : ''}`);
    const none = rels();
    fetchAppAhead();
    assert.deepEqual(rels(), none, 'nobody was signed in');
    assert.equal(pageAhead('#/agents', 'u1'), null, 'her page is not this account\'s start');
    writePref(HOME_KEY + 'u1', 'novie');
    for (const [hash, page] of [['', 'novie'], ['#/agents', 'novie'], ['#/agents/tasks', null], ['#/code', 'code'], ['#/code/t1', 'code'], ['#/codex', null], ['#/chat', null], ['#/diary', null]]) assert.equal(pageAhead(hash, 'u1'), page, hash);
    assert.equal(pageAhead('#/agents', 'u2'), null, 'another account');
    fetchPageAhead('novie');
    assert.deepEqual(rels(), ['/v2-assets/N.js modulepreload', '/v2-assets/N.css preload style', '/v2-assets/C.js code-of-page']);
  });
});

test('sameRow: a finished row is held back until something it reads changes; the newest one never is', async () => {
  const { sameRow, ROW_READS } = await server.ssrLoadModule('/src/v2/surfaces/Chat.tsx');
  const chat = Object.fromEntries(ROW_READS.map((k) => [k, () => k]));
  const m = { id: 'a', role: 'assistant', content: 'A' };
  const row = { m, prev: undefined, last: false, arrive: false, chat, project: null, resetModel: undefined, contextLimit: 10 };
  assert.equal(sameRow(row, { ...row, chat: { ...chat, messages: [], approvalsElsewhere: {} } }), true);
  assert.equal(sameRow({ ...row, last: true }, { ...row, last: true }), false);
  assert.equal(sameRow({ ...row, last: true }, row), false);
  for (const [k, v] of [['m', { ...m }], ['prev', m], ['arrive', true], ['project', {}], ['resetModel', () => undefined], ['contextLimit', 11]]) assert.equal(sameRow(row, { ...row, [k]: v }), false, k);
  for (const k of ROW_READS) assert.equal(sameRow(row, { ...row, chat: { ...chat, [k]: 'other' } }), false, `chat.${k}`);
});

test('ROW_READS names everything the rows read of the chat', async () => {
  const { ROW_READS } = await server.ssrLoadModule('/src/v2/surfaces/Chat.tsx');
  const src = read('src', 'v2', 'surfaces', 'Chat.tsx');
  const body = (name) => { const at = src.search(new RegExp(`^(export )?function ${name}\\(`, 'm')); assert.ok(at >= 0, name); return src.slice(at, src.indexOf('\n}\n', at)); };
  const rows = ['ReplyCard', 'AssistantMessage', 'UserMessage'].map(body).join('\n').replace(/'(?:[^'\\\n]|\\.)*'/g, "''");
  const reads = new Set([...rows.matchAll(/\bchat\.([A-Za-z]+)/g)].map((x) => x[1]));
  reads.delete('approvalsElsewhere'); // only for a reply that is still being written, the newest one
  assert.match(rows, /const live = last && chat\.streaming;/);
  assert.match(rows, /const atCard = !!m\.keptRunning && chat\.approvalsElsewhere/);
  assert.deepEqual([...reads].filter((k) => !ROW_READS.includes(k)), []);
});

test('while an answer comes in, the finished rows are not drawn again', async () => {
  const history = Array.from({ length: 12 }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: `Line ${i}` }));
  let push; let end;
  const h = (rel, method) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', title: 'T', updatedAt: 1, createdAt: 1 }] };
    if (rel === '/api/chats/c1/history') return method === 'GET' ? { history, revision: 'r1' } : { ok: true, revision: 'r2' };
    if (rel === '/api/chat') return new Response(new ReadableStream({ start(c) { const e = new TextEncoder(); push = (x) => c.enqueue(e.encode(`data: ${JSON.stringify(x)}\n\n`)); end = () => c.close(); } }), { status: 200, headers: { 'content-type': 'text/event-stream' } });
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context')) return json({ error: 'none' }, 404);
    return undefined;
  };
  await withDom(server, { hash: '#/chat/c1', handler: h }, async (d) => {
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    await fresh(d);
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.waitFor(() => d.qa('.msg-a').length === 6, { what: 'the chat' });
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'More');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.waitFor(() => push, { what: 'the request' });
    push({ type: 'delta', text: 'One' });
    await d.waitFor(() => d.q('[data-streaming=true]')?.textContent.includes('One'), { what: 'the first word' });
    // A row that is drawn again makes new props objects for its elements; React keeps the last ones on the node.
    const props = (el) => el[Object.keys(el).find((k) => k.startsWith('__reactProps$'))];
    const old = d.qa('.msg-a, .msg-u').slice(0, 12); const before = old.map(props);
    const live = d.q('[data-streaming=true]'); const liveBefore = props(live);
    for (const text of [' two', ' three', ' four']) { push({ type: 'delta', text }); await d.settle(60); }
    await d.waitFor(() => d.q('[data-streaming=true]')?.textContent.includes('four'), { what: 'the last word' });
    assert.notEqual(props(live), liveBefore, 'the answer itself is drawn');
    assert.deepEqual(old.map((el, i) => props(el) === before[i]), old.map(() => true));
    push({ type: 'done', model: 'm' }); end();
    await d.waitFor(() => !d.q('[data-streaming=true]'), { what: 'the end' });
    assert.ok(d.qa('button').some((b) => b.getAttribute('aria-label')?.startsWith('Edit') && !b.disabled), 'and the rows know that it has ended');
  });
});

test('an older reply is drawn again when the answer to its own question arrives late, and the closed question stays closed: a write approval and a routing choice', async () => {
  const streams = []; const held = {};
  const stream = () => new Response(new ReadableStream({ start(c) { const e = new TextEncoder(); streams.push({ push: (x) => c.enqueue(e.encode(`data: ${JSON.stringify(x)}\n\n`)), end: () => c.close() }); } }), { status: 200, headers: { 'content-type': 'text/event-stream' } });
  const h = (rel, method) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', title: 'T', updatedAt: 1, createdAt: 1 }] };
    if (rel === '/api/chats/c1/history') return method === 'GET' ? { history: [{ role: 'user', content: 'Q' }, { role: 'assistant', content: 'A' }], revision: 'r1' } : { ok: true, revision: 'r2' };
    if (rel === '/api/chat') return stream();
    const asks = /^\/api\/tool-approvals\/(a1|r1)$/.exec(rel);
    if (asks && method === 'POST') return new Promise((ok) => { held[asks[1]] = () => ok({ ok: true }); });
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context')) return json({ error: 'none' }, 404);
    return undefined;
  };
  await withDom(server, { hash: '#/chat/c1', handler: h }, async (d) => {
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    await fresh(d);
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.waitFor(() => d.qa('.msg-a').length === 1, { what: 'the chat' });
    const say = async (text) => { await d.setValue(d.q('textarea[aria-label="Message"]'), text); await d.click(d.q('button[aria-label="Send"]')); };
    const props = (el) => el[Object.keys(el).find((k) => k.startsWith('__reactProps$'))];
    await say('Save it');
    await d.waitFor(() => streams[0], { what: 'the first request' });
    streams[0].push({ type: 'route_pending', id: 'r1', flag: 'unavailable' });
    streams[0].push({ type: 'tool_pending', index: 0, name: 'qa_save', args: '{}', id: 'a1' });
    streams[0].push({ type: 'delta', text: 'First' });
    await d.waitFor(() => d.byText('button', 'Approve') && d.byText('button', 'Keep local'), { what: 'both questions' });
    await d.click(d.byText('button', 'Approve'));
    await d.click(d.byText('button', 'Keep local'));
    await d.waitFor(() => held.a1 && held.r1, { what: 'both answers on their way' });
    streams[0].push({ type: 'done', model: 'm' }); streams[0].end();
    await d.waitFor(() => !d.q('[data-streaming=true]'), { what: 'the end of the first reply' });
    await say('And now?');
    await d.waitFor(() => streams[1], { what: 'the second request' });
    streams[1].push({ type: 'delta', text: 'Second' });
    await d.waitFor(() => d.q('[data-streaming=true]')?.textContent.includes('Second'), { what: 'the second reply' });
    const older = d.qa('.msg-a')[1];
    assert.match(older.textContent, /First/); assert.notEqual(older, d.q('[data-streaming=true]'), 'it is not the newest any more');
    for (const id of ['a1', 'r1']) {
      await d.settle(60);
      const drawn = props(older);
      held[id]();
      await d.waitFor(() => props(older) !== drawn, { timeout: 3000, what: `the older reply to be drawn again (${id})` });
      // The reply has ended, so its questions died with it (settleReply): a late answer brings neither card back.
      assert.match(older.textContent, /Stopped/);
      assert.equal([...older.querySelectorAll('button')].some((b) => /^(Approve|Keep local)$/.test(b.textContent.trim())), false);
    }
    streams[1].push({ type: 'done', model: 'm' }); streams[1].end();
    await d.waitFor(() => !d.q('[data-streaming=true]'), { what: 'the end' });
  });
});

test('the page names a start page\'s own files only, also when the bundler gave a chunk no entry name', async () => {
  const { pageCodeTags } = await server.ssrLoadModule('/scripts/page-code.ts');
  const chunk = (fileName, moduleIds, imports = [], css = []) => [fileName, { type: 'chunk', fileName, imports, moduleIds: moduleIds.map((id) => `/w/src/v2/${id}`), facadeModuleId: null, viteMetadata: { importedCss: new Set(css) } }];
  const bundle = Object.fromEntries([chunk('a/app.js', ['shell/SignedIn.tsx', 'surfaces/Chat.tsx'], ['a/shared.js'], ['a/app.css']), chunk('a/shared.js', ['lib/utils.ts']),
    chunk('a/novie.js', ['surfaces/NovieChat.tsx'], ['a/app.js', 'a/shared.js', 'a/more.js'], ['a/novie.css']), chunk('a/more.js', ['lib/more.ts']), chunk('a/code.js', ['surfaces/Code.tsx'], ['a/app.js']),
    ['a/novie.css', { type: 'asset', fileName: 'a/novie.css' }]]);
  assert.deepEqual(pageCodeTags(bundle).map((x) => `${x.attrs['data-page']} ${x.attrs.href}`).sort(), ['code /a/code.js', 'novie /a/more.js', 'novie /a/novie.css', 'novie /a/novie.js']);
  assert.throws(() => pageCodeTags({}), /is in no file of the build/);
});

test('the build: the scripts that run before the first paint have a name of their content, in both pages, and stay at their plain address', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'first-load-'));
  try {
    const run = spawnSync(process.execPath, [path.join(WEB, 'scripts', 'build.cjs'), '--outDir', out], { encoding: 'utf8', env: { ...process.env, STAMP_VERSION: 'first-load-test' } });
    assert.equal(run.status, 0, run.stderr);
    for (const page of ['index.html', 'ui-v2.html']) {
      const html = fs.readFileSync(path.join(out, page), 'utf8');
      for (const name of ['v2-boot', 'layout-mode', 'viewport']) {
        const at = new RegExp(`<script[^>]* src="/(v2-assets/${name}-[0-9a-f]{10}\\.js)"></script>`).exec(html);
        assert.ok(at, `${page}: ${name}`);
        assert.equal(fs.readFileSync(path.join(out, at[1]), 'utf8'), read('public', `${name}.js`));
        assert.ok(fs.existsSync(path.join(out, `${name}.js`)));
        assert.doesNotMatch(html, new RegExp(`src="/${name}\\.js`));
      }
      const listed = [...html.matchAll(/<link rel="code-of-page" data-page="(\w+)" href="\/([^"]+)">/g)].map((x) => [x[1], x[2]]);
      for (const [p, name] of [['novie', 'NovieChat'], ['code', 'Code']]) for (const kind of ['js', 'css']) assert.ok(listed.some(([at, f]) => at === p && f.startsWith(`v2-assets/${name}-`) && f.endsWith(`.${kind}`)), `${page}: ${name}.${kind}`);
      for (const [, f] of listed) { assert.ok(fs.existsSync(path.join(out, f)), f); assert.doesNotMatch(f, /\/(SignedIn|v2)-/, 'not what the app brings itself'); }
      assert.ok(html.indexOf('v2-boot-') < html.indexOf('type="module"'), 'still before the app');
      assert.match(html, /<script defer src="\/v2-assets\/viewport-/, 'viewport.js still waits for the page');
    }
  } finally { fs.rmSync(out, { recursive: true, force: true }); }
});
