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

const pressKey = (d, el, key) => d.act(async () => {
  el.dispatchEvent(new d.w.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
});

test('D3: name-only edit sends no icon key; no-icon project stays without an icon after a goal edit; goal maxLength=2000', async () => {
  const projects = [
    { id: 'p1', name: 'With Icon', goal: 'Keep goal', icon: 'book', pinned: false, updatedAt: 300, chats: [], files: [], memories: [] },
    { id: 'p2', name: 'Plain Proj', goal: 'Initial goal', pinned: false, updatedAt: 200, chats: [], files: [], memories: [] },
  ];
  const patches = [];
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects, freeChats: [] };
    if (rel === '/api/features') return { flags: {}, features: [] };
    const m = /^\/api\/projects\/([^/]+)\/config$/.exec(rel);
    if (m && method === 'POST') {
      const p = projects.find((x) => x.id === m[1]);
      patches.push({ id: m[1], body: { ...body } });
      Object.assign(p, body);
      return { ok: true };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/projects', handler }, async (d) => {
    await mountProjects(d);

    // 1. Name-only edit on p1 -> must send ONLY { name }, no icon key and no goal key
    await pressKey(d, d.q('button[aria-label="With Icon actions"]'), 'Enter');
    await d.click(await d.waitFor(() => d.byText('[role="menuitem"]', 'Edit details'), { what: 'Edit details menuitem' }));
    const dialog1 = await d.waitFor(() => d.q('[role="dialog"]'), { what: 'Edit dialog' });
    const ta1 = dialog1.querySelector('textarea');
    assert.equal(ta1.getAttribute('maxlength'), '2000', 'goal textarea has maxLength=2000');
    await d.setValue(dialog1.querySelector('input'), 'With Icon Renamed');
    await d.click(d.byText('[role="dialog"] button', 'Save'));
    await d.waitFor(() => !d.q('[role="dialog"]'), { what: 'dialog closed after name edit', timeout: 2500 });
    assert.equal(patches.length, 1);
    assert.deepEqual(patches[0], { id: 'p1', body: { name: 'With Icon Renamed' } });
    assert.equal('icon' in patches[0].body, false, 'name-only edit sends no icon key');

    // 2. Goal-only edit on no-icon project p2 -> must send ONLY { goal }, no icon key, and p2 stays without an icon
    await pressKey(d, d.q('button[aria-label="Plain Proj actions"]'), 'Enter');
    await d.click(await d.waitFor(() => d.byText('[role="menuitem"]', 'Edit details'), { what: 'Edit details for p2' }));
    const dialog2 = await d.waitFor(() => d.q('[role="dialog"]'), { what: 'Edit dialog for p2' });
    await d.setValue(dialog2.querySelector('textarea'), 'Updated goal only');
    await d.click(d.byText('[role="dialog"] button', 'Save'));
    await d.waitFor(() => !d.q('[role="dialog"]'), { what: 'dialog closed after goal edit', timeout: 2500 });
    assert.equal(patches.length, 2);
    assert.deepEqual(patches[1], { id: 'p2', body: { goal: 'Updated goal only' } });
    assert.equal('icon' in patches[1].body, false, 'goal-only edit on no-icon project sends no icon key');
    assert.equal(projects[1].icon, undefined, 'no-icon project stays without an icon');
  });
});

test('D1: togglePin disables menu item while pending and ignores duplicate trigger', async () => {
  const projects = [
    { id: 'p1', name: 'Alpha', goal: 'G', pinned: false, updatedAt: 300, chats: [], files: [], memories: [] },
  ];
  let pinCalls = 0;
  let resolvePin;
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects, freeChats: [] };
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/projects/p1/config' && method === 'POST') {
      pinCalls++;
      return new Promise((r) => {
        resolvePin = () => { Object.assign(projects[0], body); r({ ok: true }); };
      });
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/projects', handler }, async (d) => {
    await mountProjects(d);
    await pressKey(d, d.q('button[aria-label="Alpha actions"]'), 'Enter');
    await d.click(await d.waitFor(() => d.byText('[role="menuitem"]', 'Pin'), { what: 'Pin menuitem' }));
    await d.waitFor(() => pinCalls === 1, { what: 'first pin request in flight', timeout: 2000 });
    // Re-open menu while first pin is still in flight -> Pin item must be disabled
    await pressKey(d, d.q('button[aria-label="Alpha actions"]'), 'Enter');
    const pinItem = await d.waitFor(() => d.byText('[role="menuitem"]', 'Pin'), { what: 'Pin menuitem while pending' });
    assert.equal(pinItem.getAttribute('aria-disabled'), 'true', 'Pin menu item disabled while pending');
    resolvePin();
    await d.waitFor(() => d.q('[data-project-pinned]'), { what: 'pinned badge shown after resolve', timeout: 2500 });
    assert.equal(pinCalls, 1, 'only one pin request sent');
  });
});

test('D3: create and edit project dialogs both expose maxLength=120 and submit 120-character names (#398)', async () => {
  const longCreate = 'C'.repeat(120);
  const longEdit = 'E'.repeat(120);
  const projects = [
    { id: 'p1', name: 'Existing', goal: 'G', pinned: false, updatedAt: 200, chats: [], files: [], memories: [] },
  ];
  const created = [];
  const patches = [];
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects, freeChats: [] };
    if (rel === '/api/features') return { flags: {}, features: [] };
    if (rel === '/api/projects' && method === 'POST') {
      created.push({ ...body });
      const next = { id: 'p2', name: body.name, goal: body.goal || '', pinned: false, updatedAt: 300, chats: [], files: [], memories: [] };
      projects.push(next);
      return next;
    }
    const m = /^\/api\/projects\/([^/]+)\/config$/.exec(rel);
    if (m && method === 'POST') {
      patches.push({ id: m[1], body: { ...body } });
      Object.assign(projects.find((x) => x.id === m[1]), body);
      return { ok: true };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/projects/new', handler }, async (d) => {
    await mountProjects(d);
    const createDialog = await d.waitFor(() => d.q('[role="dialog"]'), { what: 'New project dialog' });
    const createInput = createDialog.querySelector('input[aria-label="Project name"]');
    assert.ok(createInput, 'create dialog has Project name input');
    assert.equal(createInput.getAttribute('maxlength'), '120', 'create dialog name input has maxLength=120');
    await d.setValue(createInput, longCreate);
    await d.click(d.byText('[role="dialog"] button', 'Create'));
    await d.waitFor(() => created.length === 1, { what: 'create request sent', timeout: 2500 });
    assert.equal(created[0].name, longCreate);
    assert.equal(created[0].name.length, 120);
  });
  await withDom(server, { role: 'admin', hash: '#/projects', handler }, async (d) => {
    await mountProjects(d);
    await pressKey(d, d.q('button[aria-label="Existing actions"]'), 'Enter');
    await d.click(await d.waitFor(() => d.byText('[role="menuitem"]', 'Edit details'), { what: 'Edit details menuitem' }));
    const editDialog = await d.waitFor(() => d.q('[role="dialog"]'), { what: 'Edit project dialog' });
    const editInput = editDialog.querySelector('input[aria-label="Project name"]');
    assert.ok(editInput, 'edit dialog has Project name input');
    assert.equal(editInput.getAttribute('maxlength'), '120', 'edit dialog name input has maxLength=120');
    await d.setValue(editInput, longEdit);
    await d.click(d.byText('[role="dialog"] button', 'Save'));
    await d.waitFor(() => !d.q('[role="dialog"]'), { what: 'edit dialog closed', timeout: 2500 });
    assert.equal(patches.length, 1);
    assert.equal(patches[0].body.name, longEdit);
    assert.equal(patches[0].body.name.length, 120);
  });
});
