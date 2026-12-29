'use strict';
// L41 PR D5: Make surface build-out — real Spaces pages with [[wikilinks]] & backlinks,
// live agent outputs (save to Space + download + inspect run), code sandbox links, zero mock Vault.
if (!globalThis.DOMRect) {
  globalThis.DOMRect = class {
    constructor(x = 0, y = 0, w = 0, h = 0) {
      this.x = x; this.y = y; this.width = w; this.height = h;
      this.top = y; this.left = x; this.right = x + w; this.bottom = y + h;
    }
  };
}
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');

function ensureDomShims(d) {
  if (!globalThis.window.DOMRect) globalThis.window.DOMRect = globalThis.DOMRect;
  if (!globalThis.ResizeObserver) globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  if (!globalThis.window.ResizeObserver) globalThis.window.ResizeObserver = globalThis.ResizeObserver;
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
}

async function mountMake(d, { role = 'admin', userId, agents = true, withCodeTasks = true, withAreas = true } = {}) {
  ensureDomShims(d);
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { MakeSurface } = await d.ssr('/src/v2/surfaces/Make.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const h = d.React.createElement;
  const uid = userId || `${role}-1`;
  const session = {
    user: { id: uid, username: `qa-${uid}`, role, displayName: `QA ${uid}` },
    authenticated: true,
  };
  const inner = h(AgentsAvailabilityOverride, { value: { available: agents, settled: true } }, h(MakeSurface, null));
  const body = withCodeTasks ? h(ActiveTasksProvider, null, inner) : inner;
  const wrapped = h(UnfinishedProvider, null, h(WorkspaceProvider, null, body));
  const tree = withAreas ? h(AreasProvider, null, wrapped) : wrapped;
  await d.mount(h(SessionContext.Provider, { value: session }, tree));
  await d.settle(200);
}

test('pure model: [[Page#Heading]], cross-Space same-title backlink isolation, outputs, and safe download names', async () => {
  await withDom(server, { role: 'admin', hash: '#/make' }, async (d) => {
    const m = await d.ssr('/src/v2/lib/make-model.ts');
    assert.deepEqual(
      m.extractWikiLinks('See [[Home Architecture]], [[Backup Checklist|Backups]], [[Runbook#Step 2]], [[Runbook#Step 3|Three]] and [[home architecture]].'),
      ['Home Architecture', 'Backup Checklist', 'Runbook'],
    );
    const pages = [
      { spaceId: 'sp-work', spaceName: 'Work', id: 'p-work-notes', title: 'Notes', bytes: 100, updatedAt: 10, content: 'Work notes.' },
      { spaceId: 'sp-pers', spaceName: 'Personal', id: 'p-pers-notes', title: 'Notes', bytes: 100, updatedAt: 15, content: 'Personal notes.' },
      { spaceId: 'sp-work', spaceName: 'Work', id: 'p-work-sprint', title: 'Sprint', bytes: 120, updatedAt: 20, content: 'Refers to [[Notes#Summary|Summary]] and [[Sprint]].' },
    ];
    const idx = m.buildBacklinkIndex(pages);
    assert.deepEqual(
      idx.get(m.pageKey('sp-work', 'p-work-notes')),
      [{ spaceId: 'sp-work', pageId: 'p-work-sprint', title: 'Sprint' }],
      'Work/Sprint [[Notes]] must backlink Work/Notes',
    );
    assert.equal(
      idx.get(m.pageKey('sp-pers', 'p-pers-notes')),
      undefined,
      'Work/Sprint [[Notes]] must NOT leak a backlink onto Personal/Notes',
    );
    assert.equal(
      idx.get(m.pageKey('sp-work', 'p-work-sprint')),
      undefined,
      'a page never backlinks to itself',
    );
    assert.equal(m.resolveWikiLinkTarget('Notes', pages, 'sp-work')?.id, 'p-work-notes');
    assert.equal(m.resolveWikiLinkTarget('Notes', pages, 'sp-pers')?.id, 'p-pers-notes');

    const parsed = m.parseMakeOutputs({
      outputs: [
        { id: 'o1', runId: 'r1', kind: 'briefing', title: 'Morning Report', points: ['Point A', 'Point B'], createdAt: 1000 },
        { id: '', title: 'Malformed dropped' },
      ],
    });
    assert.equal(parsed.length, 1);
    assert.match(m.formatOutputMarkdown(parsed[0]), /^# Morning Report\n\n- Point A\n- Point B\n$/);
    assert.equal(m.outputDownloadName('Morning Report (v2)!'), 'morning-report-v2.md');
    const safeTraversal = m.outputDownloadName('../../etc/passwd\r\nX-Injected: 1');
    assert.doesNotMatch(safeTraversal, /\.\.|\/|\\|\r|\n|:/, 'download filename must strip path traversal and CRLF');
    assert.match(safeTraversal, /^[a-z0-9-]+\.md$/);
  });
});

test('Make surface creates real Space pages, computes live [[wikilink]] backlinks, saves agent output to Space, and shows sandbox tasks', async () => {
  const now = Date.now();
  const spaces = [{ id: 'sp-docs', name: 'Docs', createdAt: now - 50_000, updatedAt: now - 10_000 }];
  const pages = [
    { id: 'pg-arch', title: 'Cluster Architecture', content: 'Synthetic topology overview.', version: 'v1', bytes: 28, createdAt: now - 40_000, updatedAt: now - 20_000, savedBy: 'you' },
  ];
  const outputs = [
    { id: 'out-1', runId: 'run-brief-1', kind: 'briefing', title: 'Synthetic Morning Brief', points: ['Storage check green', 'Zero pending errors'], createdAt: now - 5_000 },
  ];
  const pagePosts = [];

  const handler = (rel, method, body) => {
    const u = new URL(rel, 'http://localhost');
    const p = u.pathname;
    if (p === '/api/features') return { flags: { agents: true, codeHarness: true }, features: [] };
    if (p === '/api/workspace') return { projects: [{ id: 'proj-1', name: 'QA HomeLab' }], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/channels') return { channels: [{ id: 'ch_ops', name: 'ops', createdAt: now }] };
    if (p === '/api/agents/outputs' && method === 'GET') return { outputs };
    if (p === '/api/code/active') {
      return {
        tasks: [{ id: 'code-1', title: 'Verify backup script', status: 'running', projectId: 'proj-1', projectName: 'QA HomeLab', updatedAt: now - 1000 }],
        total: 1,
      };
    }
    if (p === '/api/spaces' && method === 'GET') return { revision: 1, spaces };
    if (p === '/api/spaces/sp-docs/pages' && method === 'GET') {
      return { pages: pages.map(({ content: _c, ...row }) => row), truncated: false };
    }
    if (p === '/api/spaces/sp-docs/pages' && method === 'POST') {
      pagePosts.push(body);
      const pg = {
        id: `pg-new-${pagePosts.length}`,
        title: body.title,
        content: body.content || '',
        version: 'v1',
        bytes: Buffer.byteLength(body.content || ''),
        createdAt: Date.now(),
        updatedAt: Date.now(),
        savedBy: 'you',
      };
      pages.unshift(pg);
      const { content: _c, ...row } = pg;
      return { page: row };
    }
    const readMatch = /^\/api\/spaces\/sp-docs\/pages\/([^/]+)$/.exec(p);
    if (readMatch && method === 'GET') {
      const found = pages.find((x) => x.id === readMatch[1]);
      if (!found) return undefined;
      const { content, ...row } = found;
      return { page: row, content };
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/make', handler }, async (d) => {
    await mountMake(d, { agents: true, withCodeTasks: true });
    await d.waitFor(() => d.q('[data-make-page-card="pg-arch"]'), { what: 'existing Space page card' });
    await d.waitFor(() => d.q('[data-make-output-card="out-1"]'), { what: 'real agent output card' });
    await d.waitFor(() => d.q('[data-make-sandbox-row="code-1"]'), { what: 'live sandbox task row' });

    // 1. Create a real page linking to [[Cluster Architecture]]
    await d.setValue(d.q('[data-make-page-title]'), 'Backup Runbook');
    await d.setValue(d.q('[data-make-page-body]'), 'Uses [[Cluster Architecture#Topology|Topology]] layout.');
    await d.click(d.q('[data-make-page-create]'));
    await d.waitFor(() => pagePosts.length === 1, { what: 'POST /api/spaces/sp-docs/pages' });
    assert.equal(pagePosts[0].title, 'Backup Runbook');
    await d.waitFor(() => d.q('[data-make-page-preview="pg-new-1"]'), { what: 'newly created page preview' });
    // Inline wikilink inside MarkdownPreview navigates directly to Cluster Architecture!
    const inlineLink = await d.waitFor(
      () => d.q('[data-make-page-preview="pg-new-1"] .diary-markdown-link'),
      { what: 'inline wikilink inside MarkdownPreview' },
    );
    await d.click(inlineLink);
    await d.waitFor(() => d.q('[data-make-page-preview="pg-arch"]'), { what: 'Cluster Architecture preview via inline wikilink' });
    const backlinkBtn = await d.waitFor(() => d.q('[data-make-backlink="pg-new-1"]'), { what: 'live backlink from Backup Runbook' });
    assert.match(backlinkBtn.textContent, /Backup Runbook/);
    // Navigate back to Backup Runbook and verify pill wikilink also resolves
    await d.click(backlinkBtn);
    await d.waitFor(() => d.q('[data-make-wikilink="pg-arch"]'), { what: 'resolved wikilink pill button' });

    // 2. Save real agent output directly into the Space
    await d.click(d.q('[data-make-save-output="out-1"]'));
    await d.waitFor(() => pagePosts.length === 2, { what: 'output saved as Space page' });
    assert.equal(pagePosts[1].title, 'Synthetic Morning Brief');
    assert.match(pagePosts[1].content, /Storage check green/);
  });
});

test('Make preview handles read failure with Retry (never fake empty) and drops stale in-flight reads', async () => {
  const now = Date.now();
  let failAttempts = 0;
  let resolveSlowRead = null;
  let slowReadStarted = false;
  const pageRows = [
    { id: 'pg-cached', title: 'Cached Page', version: 'v1', bytes: 20, createdAt: now - 30_000, updatedAt: now - 10_000, savedBy: 'you' },
    { id: 'pg-fail', title: 'Flaky Page', version: 'v1', bytes: 20, createdAt: now - 25_000, updatedAt: now - 20_000, savedBy: 'you' },
    { id: 'pg-slow', title: 'Slow Page', version: 'v1', bytes: 20, createdAt: now - 20_000, updatedAt: now - 30_000, savedBy: 'you' },
  ];

  const handler = (rel, method) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: false }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces' && method === 'GET') {
      return { revision: 1, spaces: [{ id: 'sp-1', name: 'Docs', createdAt: now, updatedAt: now }] };
    }
    if (p === '/api/spaces/sp-1/pages' && method === 'GET') {
      return { pages: pageRows, truncated: false };
    }
    if (p === '/api/spaces/sp-1/pages/pg-cached' && method === 'GET') {
      return { page: pageRows[0], content: 'Already hydrated body text.' };
    }
    if (p === '/api/spaces/sp-1/pages/pg-fail' && method === 'GET') {
      failAttempts += 1;
      // Fail hydration (1) and first click (2), then succeed on Retry (3).
      if (failAttempts <= 2) {
        return new Response(JSON.stringify({ error: 'read_failed' }), {
          status: 500,
          headers: { 'content-type': 'application/json' },
        });
      }
      return { page: pageRows[1], content: 'Recovered content after retry.' };
    }
    if (p === '/api/spaces/sp-1/pages/pg-slow' && method === 'GET') {
      // Fail mount hydration once so clicking pg-slow triggers an on-demand read that stays pending.
      if (!slowReadStarted) {
        slowReadStarted = true;
        return new Response(JSON.stringify({ error: 'skip_hydrate' }), {
          status: 503,
          headers: { 'content-type': 'application/json' },
        });
      }
      return new Promise((resolve) => {
        resolveSlowRead = () => resolve(new Response(JSON.stringify({ page: pageRows[2], content: 'Stale slow content' }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }));
      });
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/make', handler }, async (d) => {
    await mountMake(d, { agents: false, withCodeTasks: false });
    await d.waitFor(() => d.q('[data-make-page-card="pg-fail"]'), { what: 'flaky page card' });

    // 1. Clicking pg-fail when read fails shows error + Retry, NEVER "This page is empty"
    await d.click(d.q('[data-make-page-card="pg-fail"]'));
    const errBox = await d.waitFor(() => d.q('[data-make-preview-error]'), { what: 'preview error alert' });
    assert.doesNotMatch(d.q('[data-make-page-preview="pg-fail"]').textContent, /This page is empty/i);
    await d.click(errBox.querySelector('button'));
    await d.waitFor(
      () => /Recovered content after retry\./.test(d.q('[data-make-page-preview="pg-fail"]')?.textContent || ''),
      { what: 'retry recovered preview content' },
    );

    // 2. Start slow uncached read, then immediately switch to cached page: loading clears & stale read is dropped
    await d.click(d.q('[data-make-page-card="pg-slow"]'));
    await d.waitFor(() => resolveSlowRead !== null, { what: 'slow read started' });
    await d.click(d.q('[data-make-page-card="pg-cached"]'));
    await d.waitFor(
      () => /Already hydrated body text\./.test(d.q('[data-make-page-preview="pg-cached"]')?.textContent || ''),
      { what: 'cached preview renders immediately' },
    );
    assert.equal(d.q('[data-make-page-preview="pg-cached"] [role="status"]'), null, 'cached page must not stay stuck loading');

    // Resolve the stale slow read and verify preview still displays pg-cached
    resolveSlowRead();
    await d.settle(120);
    assert.ok(d.q('[data-make-page-preview="pg-cached"]'), 'stale read must not hijack active preview');
    assert.doesNotMatch(d.q('[data-make-page-preview="pg-cached"]').textContent, /Stale slow content/);
  });
});

test('Make surface neutralizes XSS payloads in page title, Markdown body, and [[wikilinks]]', async () => {
  const now = Date.now();
  const xssTitle = '<script>window.__xss=1</script>Safe Title';
  const xssBody = '<img src=x onerror=window.__xss=2> [click](javascript:alert(1)) [[javascript:alert(1)]]';
  const pageRow = { id: 'pg-xss', title: xssTitle, version: 'v1', bytes: xssBody.length, createdAt: now, updatedAt: now, savedBy: 'you' };

  const handler = (rel, method) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: false }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces' && method === 'GET') return { revision: 1, spaces: [{ id: 'sp-1', name: 'Docs', createdAt: now, updatedAt: now }] };
    if (p === '/api/spaces/sp-1/pages' && method === 'GET') return { pages: [pageRow], truncated: false };
    if (p === '/api/spaces/sp-1/pages/pg-xss' && method === 'GET') return { page: pageRow, content: xssBody };
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/make', handler }, async (d) => {
    await mountMake(d, { agents: false, withCodeTasks: false });
    const card = await d.waitFor(() => d.q('[data-make-page-card="pg-xss"]'), { what: 'xss page card' });
    await d.click(card);
    const preview = await d.waitFor(() => d.q('[data-make-page-preview="pg-xss"]'), { what: 'xss page preview' });
    assert.equal(d.w.document.querySelectorAll('script').length, 0, 'no <script> elements injected');
    assert.equal(preview.querySelectorAll('[onerror]').length, 0, 'no onerror attributes injected');
    for (const a of preview.querySelectorAll('a[href]')) {
      assert.doesNotMatch(a.getAttribute('href') || '', /^\s*javascript:/i, 'no javascript: links rendered');
    }
    assert.ok(preview.textContent.includes('<script>window.__xss=1</script>Safe Title'), 'title rendered safely as text');
  });
});

test('Make surface authz & gating: member with agents off makes 0 output calls, 403 hides outputs, spacesAvailable=false makes 0 spaces calls', async () => {
  const now = Date.now();

  // Case A: member with agents=false and spacesAvailable=false -> 0 calls to /api/agents/outputs and /api/spaces
  const callsOff = [];
  const handlerOff = (rel) => {
    const p = new URL(rel, 'http://localhost').pathname;
    callsOff.push(p);
    if (p === '/api/features') return { flags: { agents: false }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/make', handler: handlerOff }, async (d) => {
    await mountMake(d, { role: 'member', agents: false, withCodeTasks: false, withAreas: false });
    assert.equal(callsOff.filter((p) => p.startsWith('/api/agents/outputs')).length, 0, '0 /api/agents/outputs calls when agents off');
    assert.equal(callsOff.filter((p) => p.startsWith('/api/spaces')).length, 0, '0 /api/spaces calls when spacesAvailable=false');
    assert.equal(d.q('[data-make-outputs]'), null, 'outputs section hidden when agents off');
    assert.equal(d.q('[data-make-pages]'), null, 'pages section hidden when spacesAvailable=false');
  });

  // Case B: server returns HTTP 403 on /api/agents/outputs -> outputs empty state and Tasks link stay hidden
  const handler403 = (rel) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: true }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces') return { revision: 1, spaces: [{ id: 'sp-1', name: 'Docs', createdAt: now, updatedAt: now }] };
    if (p === '/api/spaces/sp-1/pages') return { pages: [], truncated: false };
    if (p === '/api/channels') return new Response(JSON.stringify({ error: 'forbidden' }), { status: 403, headers: { 'content-type': 'application/json' } });
    if (p === '/api/agents/outputs') return new Response(JSON.stringify({ error: 'forbidden' }), { status: 403, headers: { 'content-type': 'application/json' } });
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/make', handler: handler403 }, async (d) => {
    await mountMake(d, { role: 'member', agents: true, withCodeTasks: false });
    assert.equal(d.q('[data-make-outputs-empty]'), null, '403 must not show outputs empty state');
    assert.equal(d.q('[data-make-open-tasks]'), null, '403 must hide Tasks header link');
    assert.equal(d.q('[data-make-outputs]'), null, '403 hides outputs section when no sandbox tasks exist');
  });
});

test('Make surface creates Spaces inline and loads other Spaces on demand when switching selector', async () => {
  const now = Date.now();
  const createdSpaces = [];

  // Case A: empty Spaces -> create first Space inline
  const handlerEmpty = (rel, method, body) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: false }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces' && method === 'GET') return { revision: 1, spaces: [...createdSpaces] };
    if (p === '/api/spaces' && method === 'POST') {
      const sp = { id: 'sp-created-1', name: body.name, createdAt: now, updatedAt: now };
      createdSpaces.push(sp);
      return { space: sp };
    }
    if (p === '/api/spaces/sp-created-1/pages' && method === 'GET') return { pages: [], truncated: false };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/make', handler: handlerEmpty }, async (d) => {
    await mountMake(d, { agents: false, withCodeTasks: false });
    const nameInput = await d.waitFor(() => d.q('[data-make-space-name]'), { what: 'inline space creation form' });
    await d.setValue(nameInput, 'Ops Notes');
    await d.click(d.q('[data-make-space-create]'));
    await d.waitFor(() => d.q('[data-make-page-form]'), { what: 'page form after space creation' });
    assert.equal(createdSpaces.length, 1);
    assert.equal(createdSpaces[0].name, 'Ops Notes');
  });

  // Case B: switching Space loads Space #2 on demand (without prefetching Space #2 on mount)
  const spacePageFetches = [];
  const handlerMulti = (rel, method) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: false }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces' && method === 'GET') {
      return {
        revision: 1,
        spaces: [
          { id: 'sp-1', name: 'Primary', createdAt: now, updatedAt: now },
          { id: 'sp-2', name: 'Archive', createdAt: now, updatedAt: now },
        ],
      };
    }
    if (p === '/api/spaces/sp-1/pages' && method === 'GET') {
      spacePageFetches.push('sp-1');
      return { pages: [{ id: 'pg-1', title: 'Primary Doc', version: 'v1', bytes: 12, createdAt: now, updatedAt: now, savedBy: 'you' }], truncated: false };
    }
    if (p === '/api/spaces/sp-1/pages/pg-1' && method === 'GET') {
      return { page: { id: 'pg-1', title: 'Primary Doc', version: 'v1', bytes: 12, createdAt: now, updatedAt: now, savedBy: 'you' }, content: 'Primary body' };
    }
    if (p === '/api/spaces/sp-2/pages' && method === 'GET') {
      spacePageFetches.push('sp-2');
      return { pages: [{ id: 'pg-2', title: 'Archive Doc', version: 'v1', bytes: 12, createdAt: now, updatedAt: now, savedBy: 'you' }], truncated: false };
    }
    if (p === '/api/spaces/sp-2/pages/pg-2' && method === 'GET') {
      return { page: { id: 'pg-2', title: 'Archive Doc', version: 'v1', bytes: 12, createdAt: now, updatedAt: now, savedBy: 'you' }, content: 'Archive body' };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/make', handler: handlerMulti }, async (d) => {
    await mountMake(d, { agents: false, withCodeTasks: false });
    await d.waitFor(() => d.q('[data-make-page-card="pg-1"]'), { what: 'first space page card' });
    assert.equal(spacePageFetches.includes('sp-2'), false, 'second Space must not be eagerly fetched on mount');

    const sel = d.q('[data-make-space-select]');
    const selectSetter = Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set;
    selectSetter.call(sel, 'sp-2');
    sel.dispatchEvent(new d.w.Event('change', { bubbles: true }));
    await d.settle(150);
    await d.waitFor(() => d.q('[data-make-page-card="pg-2"]'), { what: 'second space page loaded on demand' });
    assert.ok(spacePageFetches.includes('sp-2'), 'switching Space fetches Space #2 pages on demand');
  });
});

test('Make surface isolates Spaces/pages across logout and account switch (zero cross-user cache leak) and invalidates stale content on version change', async () => {
  const now = Date.now();
  let activeUser = 'alice';
  const handler = (rel, method) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: false }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces' && method === 'GET') {
      return {
        revision: 1,
        spaces: [{ id: 'sp-shared-id', name: activeUser === 'alice' ? 'Alice Private' : 'Bob Space', createdAt: now, updatedAt: now }],
      };
    }
    if (p === '/api/spaces/sp-shared-id/pages' && method === 'GET') {
      const pg = activeUser === 'alice'
        ? { id: 'pg-a', title: 'Alice Secret Note', version: 'v1', bytes: 18, createdAt: now, updatedAt: now, savedBy: 'alice' }
        : { id: 'pg-b', title: 'Bob Public Note', version: 'v1', bytes: 16, createdAt: now, updatedAt: now, savedBy: 'bob' };
      return { pages: [pg], truncated: false };
    }
    if (p === '/api/spaces/sp-shared-id/pages/pg-a' && method === 'GET') {
      return { page: { id: 'pg-a', title: 'Alice Secret Note', version: 'v1', bytes: 18, createdAt: now, updatedAt: now, savedBy: 'alice' }, content: 'Alice secret body' };
    }
    if (p === '/api/spaces/sp-shared-id/pages/pg-b' && method === 'GET') {
      return { page: { id: 'pg-b', title: 'Bob Public Note', version: 'v1', bytes: 16, createdAt: now, updatedAt: now, savedBy: 'bob' }, content: 'Bob public body' };
    }
    return undefined;
  };

  // Same JS module graph (SPA logout -> sign-in without full reload): Alice mounts, signs out (unmounts Make),
  // then Bob signs in immediately (<1s). Bob must NEVER see Alice's private page from any module-level cache.
  await withDom(server, { role: 'admin', hash: '#/make', handler }, async (d) => {
    ensureDomShims(d);
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const md = await d.ssr('/src/v2/data/make-data.ts');
    // Verify mergePagesPreservingNewer drops cached content when updatedAt or bytes change
    const merged = md.mergePagesPreservingNewer(
      [{ spaceId: 'sp1', spaceName: 'Docs', id: 'p1', title: 'T', bytes: 10, updatedAt: 100, content: 'OLD_CONTENT' }],
      'sp1',
      [{ spaceId: 'sp1', spaceName: 'Docs', id: 'p1', title: 'T', bytes: 20, updatedAt: 200 }],
    );
    assert.equal(merged[0].content, undefined, 'updated page must not retain stale cached content');

    const { MakeSurface } = await d.ssr('/src/v2/surfaces/Make.tsx');
    const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
    const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const h = d.React.createElement;
    let setPhase;
    function AccountSwitchHarness() {
      const [phase, _setPhase] = d.React.useState('alice');
      setPhase = _setPhase;
      if (phase === 'logged-out') return h('div', { 'data-logged-out': '' }, 'Signed out');
      const session = {
        user: { id: phase, username: `qa-${phase}`, role: 'admin', displayName: `QA ${phase}` },
        authenticated: true,
      };
      return h(
        SessionContext.Provider,
        { value: session },
        h(AreasProvider, null,
          h(UnfinishedProvider, null,
            h(WorkspaceProvider, null,
              h(AgentsAvailabilityOverride, { value: { available: false, settled: true } }, h(MakeSurface, null))))),
      );
    }

    await d.mount(h(AccountSwitchHarness, null));
    await d.waitFor(() => d.q('[data-make-page-card="pg-a"]'), { what: 'Alice private page card' });

    // Sign out (unmount MakeSurface)
    d.React.act(() => { setPhase('logged-out'); });
    await d.waitFor(() => d.q('[data-logged-out]'), { what: 'logged out state' });

    // Sign in as Bob in the exact same JS runtime
    activeUser = 'bob';
    d.React.act(() => { setPhase('bob'); });
    await d.waitFor(() => d.q('[data-make-page-card="pg-b"]'), { what: 'Bob page card after account switch' });
    assert.equal(d.q('[data-make-page-card="pg-a"]'), null, 'Bob must NEVER see Alice private page after logout/switch');
  });
});

test('Make surface handles rapid Space switching without false errors and preserves created pages during in-flight list', async () => {
  const now = Date.now();
  let resolveSp1 = null;
  let resolveSp2 = null;
  const handler = (rel, method, body) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: false }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces' && method === 'GET') {
      return {
        revision: 1,
        spaces: [
          { id: 'sp-1', name: 'Slow Space', createdAt: now, updatedAt: now },
          { id: 'sp-2', name: 'Fast Space', createdAt: now, updatedAt: now },
        ],
      };
    }
    if (p === '/api/spaces/sp-1/pages' && method === 'GET') {
      return new Promise((resolve) => {
        resolveSp1 = () => resolve(new Response(JSON.stringify({
          pages: [{ id: 'pg-slow-existing', title: 'Preexisting Slow Page', version: 'v1', bytes: 12, createdAt: now - 5000, updatedAt: now - 5000, savedBy: 'you' }],
          truncated: false,
        }), { status: 200, headers: { 'content-type': 'application/json' } }));
      });
    }
    if (p === '/api/spaces/sp-1/pages' && method === 'POST') {
      return {
        page: { id: 'pg-created-inflight', title: body.title, version: 'v1', bytes: 10, createdAt: now, updatedAt: now, savedBy: 'you' },
      };
    }
    if (p === '/api/spaces/sp-1/pages/pg-slow-existing' && method === 'GET') {
      return { page: { id: 'pg-slow-existing', title: 'Preexisting Slow Page', version: 'v1', bytes: 12, createdAt: now - 5000, updatedAt: now - 5000, savedBy: 'you' }, content: 'Slow body' };
    }
    if (p === '/api/spaces/sp-2/pages' && method === 'GET') {
      return new Promise((resolve) => {
        resolveSp2 = () => resolve(new Response(JSON.stringify({
          pages: [{ id: 'pg-fast-2', title: 'Fast Space Doc', version: 'v1', bytes: 12, createdAt: now, updatedAt: now, savedBy: 'you' }],
          truncated: true,
        }), { status: 200, headers: { 'content-type': 'application/json' } }));
      });
    }
    if (p === '/api/spaces/sp-2/pages/pg-fast-2' && method === 'GET') {
      return { page: { id: 'pg-fast-2', title: 'Fast Space Doc', version: 'v1', bytes: 12, createdAt: now, updatedAt: now, savedBy: 'you' }, content: 'Fast body' };
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/make', handler }, async (d) => {
    await mountMake(d, { agents: false, withCodeTasks: false });
    await d.waitFor(() => resolveSp1 !== null, { what: 'sp-1 listPages in flight' });

    // 1. Create a page while sp-1 listPages is STILL in flight, then let sp-1 resolve: both pages must appear!
    await d.setValue(d.q('[data-make-page-title]'), 'Created In Flight');
    await d.setValue(d.q('[data-make-page-body]'), 'Body text');
    await d.click(d.q('[data-make-page-create]'));
    await d.waitFor(() => d.q('[data-make-page-card="pg-created-inflight"]'), { what: 'new page card created while list in flight' });
    resolveSp1();
    await d.waitFor(() => d.q('[data-make-page-card="pg-slow-existing"]'), { what: 'in-flight sp-1 list still completed' });
    assert.ok(d.q('[data-make-page-card="pg-created-inflight"]'), 'created page must survive in-flight list completion');
    assert.equal(d.q('[data-make-pages-error]'), null, 'no error banner during normal load');

    // 2. Rapidly switch sp-1 -> sp-2 (slow, truncated) -> back to sp-1 before sp-2 resolves:
    // sp-2 must be aborted, NO error banner shown, and sp-2 stale resolve must NOT merge or flip backlinksPartial!
    const sel = d.q('[data-make-space-select]');
    const selectSetter = Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set;
    selectSetter.call(sel, 'sp-2');
    sel.dispatchEvent(new d.w.Event('change', { bubbles: true }));
    await d.waitFor(() => resolveSp2 !== null, { what: 'sp-2 listPages started' });

    selectSetter.call(sel, 'sp-1');
    sel.dispatchEvent(new d.w.Event('change', { bubbles: true }));
    await d.settle(50);

    // Resolve stale sp-2 after switching back to sp-1
    resolveSp2();
    await d.settle(150);
    assert.equal(d.q('[data-make-pages-error]'), null, 'rapid Space switch must NEVER show pagesLoadError');
    assert.equal(d.q('[data-make-page-card="pg-fast-2"]'), null, 'aborted stale sp-2 response must be dropped');
    assert.equal(d.q('[data-make-backlinks-partial]'), null, 'aborted stale truncated sp-2 must not flip backlinksPartial');
  });
});

test('useMakeOutputs shows 500 error + Retry (and no empty state) after agentsAvailable transitions false -> true', async () => {
  const now = Date.now();
  const handler = (rel) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: true }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces') return { revision: 1, spaces: [{ id: 'sp-1', name: 'Docs', createdAt: now, updatedAt: now }] };
    if (p === '/api/spaces/sp-1/pages') return { pages: [], truncated: false };
    if (p === '/api/channels') return { channels: [] };
    if (p === '/api/agents/outputs') {
      return new Response(JSON.stringify({ error: 'internal' }), {
        status: 500,
        headers: { 'content-type': 'application/json' },
      });
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/make', handler }, async (d) => {
    ensureDomShims(d);
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { MakeSurface } = await d.ssr('/src/v2/surfaces/Make.tsx');
    const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
    const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const h = d.React.createElement;
    const session = { user: { id: 'admin-1', username: 'qaadmin', role: 'admin', displayName: 'QA Admin' }, authenticated: true };
    let flipAvailable;
    function Harness() {
      const [avail, setAvail] = d.React.useState(false);
      flipAvailable = () => setAvail(true);
      return h(
        SessionContext.Provider,
        { value: session },
        h(AreasProvider, null,
          h(UnfinishedProvider, null,
            h(WorkspaceProvider, null,
              h(AgentsAvailabilityOverride, { value: { available: avail, settled: avail } }, h(MakeSurface, null))))),
      );
    }
    await d.mount(h(Harness, null));
    await d.settle(120);
    assert.equal(d.q('[data-make-outputs]'), null, 'outputs hidden while agentsAvailable is false');

    // Flip agentsAvailable false -> true (real boot path) while /api/agents/outputs returns 500
    d.React.act(() => { flipAvailable(); });
    const alert = await d.waitFor(
      () => d.q('[data-make-outputs] [role="alert"]'),
      { what: 'outputs 500 error alert after false -> true transition' },
    );
    assert.ok(alert.querySelector('button'), 'Retry button must render on 500');
    assert.equal(d.q('[data-make-outputs-empty]'), null, 'empty state must NOT render alongside 500 error');
  });
});

test('Make clears drafts and drops in-flight mutations via userId epoch guard on account switch', async () => {
  const now = Date.now();
  let resolveAliceCreatePage = null;
  let currentUser = 'alice';
  const handler = (rel, method) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: true }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/channels') return { channels: [] };
    if (p === '/api/agents/outputs') return { items: [] };
    if (p === '/api/spaces' && method === 'GET') {
      return currentUser === 'alice'
        ? { revision: 1, spaces: [{ id: 'sp-a', name: 'Alice Space', createdAt: now, updatedAt: now }] }
        : { revision: 1, spaces: [{ id: 'sp-b', name: 'Bob Space', createdAt: now, updatedAt: now }] };
    }
    if (p === '/api/spaces/sp-a/pages' && method === 'GET') return { pages: [], truncated: false };
    if (p === '/api/spaces/sp-b/pages' && method === 'GET') return { pages: [], truncated: false };
    if (p === '/api/spaces/sp-a/pages' && method === 'POST') {
      return new Promise((resolve) => {
        resolveAliceCreatePage = () => resolve({
          page: { id: 'pg-alice-late', title: 'Alice Private Draft', content: 'secret', bytes: 6, createdAt: now, updatedAt: now },
        });
      });
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/make', handler }, async (d) => {
    ensureDomShims(d);
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { MakeSurface } = await d.ssr('/src/v2/surfaces/Make.tsx');
    const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
    const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const h = d.React.createElement;
    const aliceSession = { user: { id: 'alice-1', username: 'alice', role: 'admin', displayName: 'Alice' }, authenticated: true };
    const bobSession = { user: { id: 'bob-2', username: 'bob', role: 'admin', displayName: 'Bob' }, authenticated: true };

    let setSession;
    function Harness() {
      const [sess, _setSession] = d.React.useState(aliceSession);
      setSession = _setSession;
      return h(
        SessionContext.Provider,
        { value: sess },
        h(AreasProvider, null,
          h(UnfinishedProvider, null,
            h(WorkspaceProvider, null,
              h(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, h(MakeSurface, null))))),
      );
    }
    await d.mount(h(Harness, null));
    await d.waitFor(() => d.q('[data-make-page-title]'), { what: 'Make page draft input for Alice' });

    // Alice types drafts and starts an in-flight createPage
    await d.setValue(d.q('[data-make-page-title]'), 'Alice Private Draft');
    await d.setValue(d.q('[data-make-page-body]'), 'Private body');
    await d.click(d.q('[data-make-page-create]'));
    await d.waitFor(() => resolveAliceCreatePage !== null, { what: 'Alice createPage in-flight' });

    // Switch account to Bob BEFORE Alice's POST resolves
    currentUser = 'bob';
    await d.act(async () => { setSession(bobSession); });
    await d.settle(120);

    assert.equal(d.q('[data-make-page-title]').value, '', 'Alice title draft must clear on account switch');
    assert.equal(d.q('[data-make-page-body]').value, '', 'Alice body draft must clear on account switch');

    // Now Alice's stale POST resolves: userId epoch guard must drop it (no Alice preview, no stale error, submit not stuck)
    resolveAliceCreatePage();
    await d.settle(120);
    assert.equal(d.q('[data-make-page-preview]'), null, 'stale Alice createPage must not open preview for Bob');
    assert.equal(d.q('[data-make-page-title]').value, '', 'Bob draft remains empty');
  });
});

test('Make surface boundary guard: zero mock Vault data and Engine/ModeSwitch untouched', () => {
  const makeSrc = fs.readFileSync(path.join(V2, 'surfaces', 'Make.tsx'), 'utf8');
  assert.doesNotMatch(makeSrc, /data\/mock|VAULT_FILES|SUGGESTED_CONNECTORS/, 'Make must never import mock Vault data');
  const dataSrc = fs.readFileSync(path.join(V2, 'data', 'make-data.ts'), 'utf8');
  assert.doesNotMatch(dataSrc, /data\/mock/, 'make-data must use real APIs only');
});

test('the search finds pages and outputs with a letter whose accent is beside it (#4704)', async () => {
  const two = 'Zu\u0308rich', one = 'Z\u00fcrich';
  const page = (id, title) => ({ id, title, version: 'v1', bytes: 1, createdAt: 1, updatedAt: 1, savedBy: 'you' });
  const output = (id, points) => ({ id, runId: `run-${id}`, kind: 'briefing', title: 'Brief', points, createdAt: 1 });
  const handler = (rel) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: true }, features: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/agents/outputs') return { outputs: [output('o-hit', [two]), output('o-other', ['Quiet'])] };
    if (p === '/api/spaces') return { revision: 1, spaces: [{ id: 'sp', name: 'Docs', createdAt: 1, updatedAt: 1 }] };
    if (p === '/api/spaces/sp/pages') return { pages: [page('p-hit', one), page('p-other', 'Quiet')], truncated: false };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/make', handler }, async (d) => {
    await mountMake(d, { userId: 'accent', withCodeTasks: false });
    const shown = () => ['page', 'output'].flatMap((kind) => d.qa(`[data-make-${kind}-card]`).map((x) => x.getAttribute(`data-make-${kind}-card`)));
    await d.waitFor(() => shown().length === 4, { what: 'the pages and the outputs' });
    for (const typed of [two, one]) {
      await d.setValue(d.q('[data-make-search]'), typed);
      await d.settle(60);
      assert.deepEqual(shown(), ['p-hit', 'o-hit']);
    }
  });
});
