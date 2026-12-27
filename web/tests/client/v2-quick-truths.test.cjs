'use strict';
// Five small places where the screen showed something that was not so or not meant to be seen (critique of Dec 24, 2026): the signs of Markdown in the agents'
// results, a preview of a menu that is gone, a page about an agent nobody reports, and a picture from the web without a style. (Providers: v2-settings-providers-models.)
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const read = (p) => fs.readFileSync(path.join(__dirname, '../..', p), 'utf8');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const BODY = '## III. The Box\n\nIt said **LARUS**, and *focused* on `the_key_name`.\n\n[run](javascript:alert(1)) and [home](https://elsewhere.invalid/a)\n\n![away](https://elsewhere.invalid/p.png)\n\n<img src=x onerror=alert(1)>';

test('plain lines: the signs go, every word stays', async () => {
  const { plainLines } = await server.ssrLoadModule('/src/v2/lib/plain-lines.ts');
  assert.deepEqual(plainLines('# The Keeper\n\n---\n**Tools** in *this* run\n- [x] read `a*b*c`\n> quoted\n[a page](https://x.invalid/a_(b)) ![a gull](https://x.invalid/g.png)'),
    ['The Keeper', 'Tools in this run', 'read a*b*c', 'quoted', 'a page a gull']);
  const same = ['snake_case_name and __init__', '2 * 3 * 4 = 24', '#4711 is open', 'a*b*c', '[INFO] ready', '-5 degrees', '1. first'];
  assert.deepEqual(plainLines(same.join('\n')), same);
  assert.deepEqual(plainLines('```sh\n# not a heading\nls **/*.ts\n```'), ['# not a heading', 'ls **/*.ts'], 'code stays as it was written');
  assert.deepEqual(plainLines(''), []);
});

test('plain lines: inline triple backticks keep their words while multi-line and unclosed fences still work', async () => {
  const { plainLines } = await server.ssrLoadModule('/src/v2/lib/plain-lines.ts');
  assert.deepEqual(plainLines('```cmd``` text\n**next** line'), ['cmd text', 'next line']);
  assert.deepEqual(plainLines('```npm test``` passed\n# Heading'), ['npm test passed', 'Heading']);
  assert.deepEqual(
    plainLines('```sh\n# not a heading\nls **/*.ts\n~~~not a closer\n```\n**after**'),
    ['# not a heading', 'ls **/*.ts', '~~~not a closer', 'after'],
  );
  assert.deepEqual(
    plainLines('~~~\n# comment\n```\n~~~\n**done**'),
    ['# comment', '```', 'done'],
  );
  assert.deepEqual(
    plainLines('Before **bold**\n```sh\n# not a heading\nls **/*.ts'),
    ['Before bold', '# not a heading', 'ls **/*.ts'],
  );
  assert.deepEqual(
    plainLines('```sh\n```cmd``` text\n# still code'),
    ['```cmd``` text', '# still code'],
  );
  assert.deepEqual(
    plainLines('```ts title=a.ts\n# not a heading\n**not bold**\n```\n**after**'),
    ['# not a heading', '**not bold**', 'after'],
  );
  const t0 = performance.now();
  assert.deepEqual(plainLines('`'.repeat(20_000)), []);
  assert.equal(plainLines('a ' + '`'.repeat(20_000)).length, 1);
  assert.equal(plainLines('``` ' + '`'.repeat(20_000)).length, 1);
  assert.ok(performance.now() - t0 < 100, '20,000 backticks finishes in under 100 ms');
});

test('plain lines: indexing like a[i](x) stays intact while real links keep only their words', async () => {
  const { plainLines } = await server.ssrLoadModule('/src/v2/lib/plain-lines.ts');
  assert.deepEqual(plainLines('a[i](x)'), ['a[i](x)']);
  assert.deepEqual(plainLines('handlers[i](event)'), ['handlers[i](event)']);
  assert.deepEqual(plainLines('return [i](x)'), ['return [i](x)']);
  assert.deepEqual(
    plainLines('see [a page](https://x.invalid/a_(b)), [docs](/docs/guide), [mail](mailto:a@b.invalid), ![a gull](https://x.invalid/g.png) and a[i](x)'),
    ['see a page, docs, mail, a gull and a[i](x)'],
  );
});

function agents(feed, runs = []) {
  return async (rel, method) => {
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: now, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: now } };
    if (rel.startsWith('/api/agents/feed') && method === 'GET') return { items: feed, next: null };
    if (rel.startsWith('/api/agents/runs') && method === 'GET') return { runs };
    if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 1, usedToday: 0, runTokenCap: 1, maxRunSecs: 1 };
    if (rel === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
    if (rel.startsWith('/api/code/active')) return { tasks: [], total: 0 };
    return undefined;
  };
}
async function mountAgents(d) {
  globalThis.ResizeObserver ??= class { observe() {} unobserve() {} disconnect() {} };
  globalThis.DOMRect ??= class { constructor(x = 0, y = 0, w = 0, h = 0) { Object.assign(this, { x, y, width: w, height: h, top: y, left: x, right: x + w, bottom: y + h }); } };
  globalThis.window.ResizeObserver ??= globalThis.ResizeObserver; globalThis.window.DOMRect ??= globalThis.DOMRect;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const E = d.React.createElement;
  const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const shell = { isMobile: false, isTablet: false, inspectorOpen: true, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: DEFAULT_LAYOUT, setLayout() {} };
  await d.mount(E(ShellContext.Provider, { value: shell }, E(TooltipProvider, null, E(UnfinishedProvider, null, E(AreasProvider, null, E(ActiveTasksProvider, null, E(AgentsSurface)))))));
}

test('Agents: a result reads like an answer in Chat, its preview is plain words, and foreign text runs and fetches nothing', async () => {
  const feed = [
    { id: 'f1', kind: 'update', runId: 'r1', channel: 'general', createdAt: now - 60_000, title: 'A story', body: BODY, links: [], readAt: null, dismissedAt: null },
    { id: 'f2', kind: 'briefing', runId: 'r2', channel: 'brief', createdAt: now - 50_000, title: 'Good morning', points: ['**Two** things are ready'], links: [], readAt: null, dismissedAt: null },
  ];
  const run = (id, title) => ({ id, title, channel: 'general', state: 'done', bucket: 'finished', elapsedMs: 1000, createdAt: now - 60_000, archived: false });
  await withDom(server, { role: 'admin', hash: '#/agents', handler: agents(feed, [run('r1', 'A story'), run('r2', 'Good morning')]) }, async (d) => {
    await mountAgents(d);
    const card = await d.waitFor(() => d.q('[data-feed-card="update"]'), { what: 'the result' });
    assert.ok([...card.querySelectorAll('h2,h3,h4,h5')].some((h) => h.textContent === 'III. The Box'), 'a heading is a heading');
    assert.equal(card.querySelector('strong')?.textContent, 'LARUS');
    assert.equal(card.querySelector('em')?.textContent, 'focused');
    assert.doesNotMatch(card.textContent, /##|\*\*/);
    assert.deepEqual([...card.querySelectorAll('.markdown-preview a')].map((a) => [a.getAttribute('href'), a.rel.includes('noopener')]), [['https://elsewhere.invalid/a', true], ['https://elsewhere.invalid/p.png', true]], 'only web links, and the script one is words');
    assert.equal(card.querySelectorAll('img, script').length, 0, 'nothing is fetched and no HTML of the text is drawn');
    const brief = d.q('[data-feed-card="briefing"]');
    assert.equal(brief.querySelector('li strong')?.textContent, 'Two');
    const excerpt = await d.waitFor(() => d.q('[data-tasks-excerpt="r1"]'), { what: 'the preview in the list' });
    assert.match(excerpt.textContent, /III\. The Box/);
    assert.doesNotMatch(d.q('[data-tasks-panel]').textContent, /##|\*\*|\*focused\*/);
  });
});

test('Settings > Layout draws no preview of a menu the app no longer has', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/layout', handler: () => json({}, 404) }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Host)));
    const history = await d.waitFor(() => d.q('[data-layout-history]'), { what: 'the Layout page' });
    assert.ok(history.querySelector('[data-layout-reset]'));
    assert.equal(d.qa('[data-layout-preview], [data-layout-preview-wrap]').length, 0);
  });
});

test('Settings > Agent: where the server reports no agent, no sentence stands about it; where it does, the page explains itself', async () => {
  const pane = async (d) => { const { AgentPane } = await d.ssr('/src/v2/shell/AgentPane.tsx'); await d.mount(d.React.createElement(AgentPane)); };
  await withDom(server, { role: 'admin', handler: () => json({}, 404) }, async (d) => {
    await pane(d);
    await d.waitFor(() => d.requests.length > 0 && !d.q('[data-agent-pane]'), { what: 'the empty place' });
    assert.equal(d.q('#root').textContent, '');
  });
  await withDom(server, { role: 'admin', handler: () => json({ schemaVersion: 1, available: true, state: 'idle', recent: [] }) }, async (d) => {
    await pane(d);
    assert.ok(await d.waitFor(() => d.q('[data-agent-state="idle"]'), { what: 'the state' }));
    assert.ok(d.q('[data-agent-hint]'));
  });
});

test('every class the Markdown renderer writes has a style in this app', () => {
  const css = read('src/v2/markdown.css');
  // md-h only names a heading; its look comes from h2 to h6.
  const used = [...new Set([...read('src/shared/markdown-preview.tsx').matchAll(/className="(md-[a-z-]+)/g)].map((m) => m[1]))].filter((c) => c !== 'md-h');
  assert.ok(used.includes('md-image-chip'), 'the picture from the web is among them');
  assert.deepEqual(used.filter((c) => !new RegExp(`\\.${c}(?![\\w-])`).test(css)), []);
});
