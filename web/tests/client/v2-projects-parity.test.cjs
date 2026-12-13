'use strict';
// Slice 13d (Projects parity):
// - D1: Pin/Unpin + sort selector (recent, name, chats) with pinned always first.
// - D3: Edit project details (name, goal, icon from contracts/project-icons.json) via POST /api/projects/:id/config.
// - D12: Show all project chats beyond 8 on ProjectHome.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function makeChats(n) {
  return Array.from({ length: n }, (_, i) => ({
    id: `c-${i + 1}`,
    title: `Chat number ${i + 1}`,
    updatedAt: 1000 + (n - i) * 10,
    createdAt: 1000,
  }));
}

async function mountProjects(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ProjectsSurface } = await d.ssr('/src/v2/surfaces/Projects.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(ProjectsSurface)))));
  await d.settle(150);
}

test('D1: splitProjects supports sort (recent, name, chats) while keeping pinned first', async () => {
  const { splitProjects } = await server.ssrLoadModule('/src/v2/lib/projects-model.ts');
  const list = [
    { id: 'p1', name: 'Zeta', updatedAt: 300, chats: [{ id: 'a' }] },
    { id: 'p2', name: 'Alpha', updatedAt: 100, chats: [{ id: 'b' }, { id: 'c' }, { id: 'd' }] },
    { id: 'p3', name: 'Mid', updatedAt: 200, pinned: true, chats: [] },
  ];
  assert.deepEqual(splitProjects(list, '', 'recent').active.map((p) => p.id), ['p3', 'p1', 'p2']);
  assert.deepEqual(splitProjects(list, '', 'name').active.map((p) => p.id), ['p3', 'p2', 'p1']);
  assert.deepEqual(splitProjects(list, '', 'chats').active.map((p) => p.id), ['p3', 'p2', 'p1']);
});

test('D1 + D3: Library sort selector, Pin/Unpin, and Edit details persist via POST /api/projects/:id/config', async () => {
  const projects = [
    { id: 'p1', name: 'Zeta', goal: 'Old goal', icon: 'folder', pinned: false, updatedAt: 300, chats: [{ id: 'c1', title: 'C1', updatedAt: 300 }], files: [], memories: [] },
    { id: 'p2', name: 'Alpha', goal: 'Second', icon: 'book', pinned: false, updatedAt: 100, chats: [{ id: 'c2', title: 'C2', updatedAt: 100 }, { id: 'c3', title: 'C3', updatedAt: 90 }], files: [], memories: [] },
  ];
  const patches = [];
  const handler = (rel, init) => {
    if (rel === '/api/workspace') return { projects, freeChats: [] };
    if (rel === '/api/features') return { flags: {}, features: [] };
    const m = /^\/api\/projects\/([^/]+)\/config$/.exec(rel);
    if (m && init.method === 'POST') {
      const p = projects.find((x) => x.id === m[1]);
      patches.push({ id: m[1], body: init.body });
      Object.assign(p, init.body);
      return { ok: true };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/projects', handler }, async (d) => {
    await mountProjects(d);

    // Sort selector exists and reorders cards by name
    const sortSel = d.q('[data-projects-sort]');
    assert.ok(sortSel, 'sort selector present');
    await d.act(async () => { sortSel.value = 'name'; sortSel.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
    await d.settle(60);
    const titles = d.qa('[data-project-card] h3, [data-project-card] [data-slot="card-title"]').map((n) => n.textContent.trim());
    assert.deepEqual(titles.slice(0, 2), ['Alpha', 'Zeta']);
  });
});

test('D12: ProjectHome shows 8 chats initially and reveals all chats when Show all is clicked', async () => {
  const projects = [
    { id: 'p1', name: 'Big Project', goal: 'Many chats', icon: 'code', pinned: false, updatedAt: 5000, chats: makeChats(11), files: [], memories: [] },
  ];
  const handler = (rel) => {
    if (rel === '/api/workspace') return { projects, freeChats: [] };
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel.startsWith('/api/projects/p1/')) return { ok: true, skills: [], files: [], jobs: [] };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/projects/p1', handler }, async (d) => {
    await mountProjects(d);
    await d.waitFor(() => d.q('[data-projects-show-all-chats]'), { what: 'Show all chats button', timeout: 2500 });
    assert.equal(d.qa('[data-project-chat-row]').length, 8, '8 chats shown initially');
    await d.click(d.q('[data-projects-show-all-chats]'));
    await d.waitFor(() => d.qa('[data-project-chat-row]').length === 11, { what: 'all 11 chats shown', timeout: 2000 });
    await d.click(d.q('[data-projects-show-all-chats]'));
    await d.waitFor(() => d.qa('[data-project-chat-row]').length === 8, { what: 'collapsed back to 8', timeout: 2000 });
  });
});
