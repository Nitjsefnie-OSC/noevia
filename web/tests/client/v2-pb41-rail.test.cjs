'use strict';
// PB41 polish (web#297) in the chat rail and the write helpers behind it.
// R4-1: deleting the open chat leaves it only after its DELETE has settled; every status-only write reads its body, so the browser does not keep the
// request open until the page goes (where it shows as ERR_ABORTED although the server finished).
// R4-2: a chat unarchived from the archived list comes back to the main list, scrolled to and marked.
// jsdom through Vite SSR with a fetch stub (not a real browser).
const { mergeSaved } = require('./chat-list-stub.cjs');
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const CHATS = [
  { id: 'c1', title: 'Harbour notes', updatedAt: now - 1000, createdAt: 1 },
  { id: 'c2', title: 'Garden plan', updatedAt: now - 2000, createdAt: 1 },
  { id: 'c3', title: 'Old trip', updatedAt: now - 9 * 86400000, createdAt: 1, archived: true },
];

function world({ deleteGate } = {}) {
  const w = { freeChats: CHATS.map((c) => ({ ...c })), deletes: [] };
  w.handler = async (rel, method, body) => {
    if (rel === '/api/features') return { flags: {} };
    if (rel === '/api/workspace') return { projects: [], freeChats: w.freeChats };
    if (rel === '/api/freechats' && method === 'POST') { w.freeChats = mergeSaved(w.freeChats, body.chats); return { ok: true }; }
    const del = rel.match(/^\/api\/freechats\/([^/]+)$/);
    if (del && method === 'DELETE') {
      w.deletes.push(del[1]);
      if (deleteGate) await deleteGate;
      w.freeChats = w.freeChats.filter((c) => c.id !== del[1]);
      return { ok: true };
    }
    return undefined;
  };
  return w;
}

async function rail(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { RailList } = await d.ssr('/src/v2/shell/Rail.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const h = d.React.createElement;
  await d.mount(h(TooltipProvider, null, h(WorkspaceProvider, null, h(RailList, { mode: 'chat', surface: 'chat', collapsed: false, rail: [{ id: 'recents', visible: true }], agentNav: { health: { noevia: true, hermes: false, n8n: false } } }))));
  await d.waitFor(() => d.q('button[aria-label="Harbour notes actions"]'), { what: 'the chat rows' });
}
// Radix opens a menu on Enter (jsdom has no pointer events).
const menu = async (d, title, item) => {
  await d.act(async () => { d.q(`button[aria-label="${title} actions"]`).dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
  await d.waitFor(() => d.byText('[role=menuitem]', item), { what: `the ${item} menu item` });
  await d.click(d.byText('[role=menuitem]', item));
};

test('R4-1: deleting the open chat keeps it open until the DELETE settles, then goes to a new chat', async () => {
  let release;
  const gate = new Promise((r) => { release = r; });
  const w = world({ deleteGate: gate });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await rail(d);
    await menu(d, 'Harbour notes', 'Delete');
    const confirm = await d.waitFor(() => d.qa('[role=alertdialog] button').find((b) => b.textContent.trim() === 'Delete'), { what: 'the confirm button' });
    await d.click(confirm);
    await d.waitFor(() => w.deletes.length === 1, { what: 'the DELETE to start' });
    await d.settle(80);
    assert.equal(d.w.location.hash, '#/chat/c1', 'no navigation while the DELETE is in flight');
    release();
    await d.waitFor(() => d.w.location.hash === '#/chat', { what: 'the move to a new chat after the DELETE' });
    await d.waitFor(() => !d.q('button[aria-label="Harbour notes actions"]'), { what: 'the row to go' });
  });
});

test('#4710: changing one chat sends that chat only, and the others stay listed', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await rail(d);
    await menu(d, 'Harbour notes', 'Pin');
    const saves = () => d.requests.filter((r) => r.url === '/api/freechats' && r.method === 'POST');
    await d.waitFor(() => saves().length === 1, { what: 'the save' });
    assert.deepEqual(saves()[0].body.chats.map((c) => [c.id, c.pinned]), [['c1', true]]);
    await d.settle(80);
    assert.ok(d.q('button[aria-label="Garden plan actions"]'), 'the other chat is still there');
    assert.equal(w.freeChats.length, 3);
  });
});

test('R4-1: status-only writes read their response body (an unread body keeps the request open until the page goes)', async () => {
  const sent = [];
  const handler = (rel, method) => { if (method === 'DELETE') { const r = json({ ok: true }); sent.push(r); return r; } return undefined; };
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const api = await d.ssr('/src/shared/api.ts');
    await api.deleteFreeChat('c1');
    await api.deleteChat('p1', 'c1');
    await api.deleteProject('p1');
    await api.revokeSession('s1');
    await api.deleteProjectImage('p1', 'a1');
    assert.equal(sent.length, 5);
    assert.deepEqual(sent.map((r) => r.bodyUsed), [true, true, true, true, true], 'every body was read');
  });
});

test('R4-1: a refused status-only write still throws, after its body is read', async () => {
  const refused = [];
  const handler = (rel, method) => { if (method === 'DELETE') { const r = json({ error: 'no' }, 500); refused.push(r); return r; } return undefined; };
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const api = await d.ssr('/src/shared/api.ts');
    await assert.rejects(api.deleteFreeChat('c1'), /delete failed: 500/);
    assert.equal(refused[0].bodyUsed, true);
  });
});

test('R4-2: Unarchive in the archived list returns to the main list with the chat scrolled to and marked', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    const scrolled = [];
    d.w.HTMLElement.prototype.scrollIntoView = function scrollIntoView() { scrolled.push(this.getAttribute('data-chat-row')); };
    await rail(d);
    await d.click(d.byText('button', 'Archived chats'));
    await d.waitFor(() => d.q('button[aria-label="Old trip actions"]'), { what: 'the archived chat' });
    assert.ok(d.byText('button', 'Back to chats'), 'in the archived list');
    await menu(d, 'Old trip', 'Unarchive');
    await d.waitFor(() => w.freeChats.find((c) => c.id === 'c3').archived === false, { what: 'the unarchive to be saved' });
    await d.settle(120);
    assert.equal(!!d.byText('button', 'Back to chats'), false, 'back in the main list without pressing Back to chats');
    assert.ok(d.q('button[aria-label="Harbour notes actions"]'), 'the other chats are listed too');
    const row = d.q('[data-chat-row="c3"]');
    assert.ok(row && row.hasAttribute('data-restored'), 'the restored chat is in the main list, marked');
    assert.match(row.className, /bg-selected/);
    assert.ok(scrolled.includes('c3'), 'scrolled into view');
    assert.equal(w.freeChats.find((c) => c.id === 'c3').archived, false, 'saved as unarchived');
  });
});
