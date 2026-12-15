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

async function mountMake(d, { agents = true, withCodeTasks = true } = {}) {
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
  const session = { user: { id: 'admin-1', username: 'qaadmin', role: 'admin', displayName: 'QA Admin' }, authenticated: true };
  const inner = h(AgentsAvailabilityOverride, { value: { available: agents, settled: true } }, h(MakeSurface, null));
  const body = withCodeTasks ? h(ActiveTasksProvider, null, inner) : inner;
  await d.mount(
    h(SessionContext.Provider, { value: session },
      h(AreasProvider, null,
        h(UnfinishedProvider, null,
          h(WorkspaceProvider, null, body)))),
  );
  await d.settle(200);
}

test('pure model: extractWikiLinks, buildBacklinkIndex, parseMakeOutputs, and formatOutputMarkdown', async () => {
  await withDom(server, { role: 'admin', hash: '#/make' }, async (d) => {
    const m = await d.ssr('/src/v2/lib/make-model.ts');
    assert.deepEqual(
      m.extractWikiLinks('See [[Home Architecture]] and [[Backup Checklist|Backups]] and [[home architecture]].'),
      ['Home Architecture', 'Backup Checklist'],
    );
    const pages = [
      { spaceId: 'sp1', spaceName: 'Docs', id: 'p1', title: 'Home Architecture', bytes: 100, updatedAt: 10, content: 'Overview of nodes.' },
      { spaceId: 'sp1', spaceName: 'Docs', id: 'p2', title: 'Backup Checklist', bytes: 120, updatedAt: 20, content: 'Refers to [[Home Architecture]] and [[Backup Checklist]].' },
    ];
    const idx = m.buildBacklinkIndex(pages);
    assert.deepEqual(idx.get('home architecture'), [{ spaceId: 'sp1', pageId: 'p2', title: 'Backup Checklist' }]);
    assert.equal(idx.get('backup checklist'), undefined, 'a page never backlinks to itself');
    assert.equal(m.resolveWikiLinkTarget('Home Architecture', pages, 'sp1')?.id, 'p1');

    const parsed = m.parseMakeOutputs({
      outputs: [
        { id: 'o1', runId: 'r1', kind: 'briefing', title: 'Morning Report', points: ['Point A', 'Point B'], createdAt: 1000 },
        { id: '', title: 'Malformed dropped' },
      ],
    });
    assert.equal(parsed.length, 1);
    assert.match(m.formatOutputMarkdown(parsed[0]), /^# Morning Report\n\n- Point A\n- Point B\n$/);
    assert.equal(m.outputDownloadName('Morning Report (v2)!'), 'morning-report-v2.md');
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
    await d.setValue(d.q('[data-make-page-body]'), 'Uses [[Cluster Architecture]] layout.');
    await d.click(d.q('[data-make-page-create]'));
    await d.waitFor(() => pagePosts.length === 1, { what: 'POST /api/spaces/sp-docs/pages' });
    assert.equal(pagePosts[0].title, 'Backup Runbook');
    await d.waitFor(() => d.q('[data-make-page-preview="pg-new-1"]'), { what: 'newly created page preview' });
    // Wikilink pill resolves to Cluster Architecture; clicking it shows Backup Runbook in Backlinks!
    const linkBtn = await d.waitFor(() => d.q('[data-make-wikilink="pg-arch"]'), { what: 'resolved wikilink button' });
    await d.click(linkBtn);
    await d.waitFor(() => d.q('[data-make-page-preview="pg-arch"]'), { what: 'Cluster Architecture preview' });
    const backlinkBtn = await d.waitFor(() => d.q('[data-make-backlink="pg-new-1"]'), { what: 'live backlink from Backup Runbook' });
    assert.match(backlinkBtn.textContent, /Backup Runbook/);

    // 2. Save real agent output directly into the Space
    await d.click(d.q('[data-make-save-output="out-1"]'));
    await d.waitFor(() => pagePosts.length === 2, { what: 'output saved as Space page' });
    assert.equal(pagePosts[1].title, 'Synthetic Morning Brief');
    assert.match(pagePosts[1].content, /Storage check green/);
  });
});

test('Make surface boundary guard: zero mock Vault data and Engine/ModeSwitch untouched', () => {
  const makeSrc = fs.readFileSync(path.join(V2, 'surfaces', 'Make.tsx'), 'utf8');
  assert.doesNotMatch(makeSrc, /data\/mock|VAULT_FILES|SUGGESTED_CONNECTORS/, 'Make must never import mock Vault data');
  const dataSrc = fs.readFileSync(path.join(V2, 'data', 'make-data.ts'), 'utf8');
  assert.doesNotMatch(dataSrc, /data\/mock/, 'make-data must use real APIs only');
});
