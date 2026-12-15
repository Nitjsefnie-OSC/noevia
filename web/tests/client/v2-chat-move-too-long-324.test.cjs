'use strict';
// #324: a chat the server will not move. noevia-rs refuses POST /api/chats/:id/move with 413 "this chat is too long, start a new chat"
// (server-projects chat_move.rs `MoveError::TooLong`) when the chat's transcript is over the size cap. Moving again sends the same chat
// and is refused the same way, so the rail says so in plain words, sends the move once, and leaves the chat where it was.
// jsdom through Vite SSR with a fetch stub (not a real browser: layout is checked by qa/v2-chat-move-too-long-324.cjs).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const TOO_LONG = 'This chat is too long to move, so it stays where it was. Start a new chat there instead.';
const CHANGE_FAILED = 'Change did not save.';
const FREE = { id: 'c1', title: 'Garden log', updatedAt: 3, createdAt: 1 };
const FILED = { id: 'c2', title: 'Soup ideas', updatedAt: 2, createdAt: 1 };
const project = () => ({ id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ ...FILED }], createdAt: 1, updatedAt: 1 });

/** `status` answers every move: 413 is the server's too-long refusal, anything else another failure. */
function world(status) {
  const w = { moves: [] };
  w.handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: {} };
    if (rel === '/api/workspace') return { projects: [project()], freeChats: [{ ...FREE }] };
    if (/^\/api\/chats\/[^/]+\/move$/.test(rel) && method === 'POST') {
      w.moves.push({ url: rel, body });
      return status === 413
        ? json({ error: 'this chat is too long, start a new chat' }, 413)
        : json({ error: 'the move would evict chat metadata', code: 'CHAT_DESTINATION_FULL' }, status);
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
  await d.waitFor(() => d.q('button[aria-label="Garden log actions"]') && d.q('button[aria-label="Soup ideas actions"]'), { what: 'the chat rows' });
}
// Radix opens a menu on Enter (jsdom has no pointer events).
const openMenu = async (d, title) => {
  await d.act(async () => { d.q(`button[aria-label="${title} actions"]`).dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
  await d.waitFor(() => d.qa('[role=menuitem]').length > 0, { what: `the ${title} menu` });
};
const items = (d) => d.qa('[role=menuitem]').map((n) => n.textContent.trim());
const closeMenu = async (d) => {
  await d.act(async () => { d.q('[role=menu]').dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); });
  await d.waitFor(() => d.qa('[role=menuitem]').length === 0, { what: 'the menu to close' });
};
const move = async (d, title, item) => {
  await openMenu(d, title);
  await d.click(d.byText('[role=menuitem]', item));
};
const alertText = (d) => d.qa('[role=alert]').map((n) => n.textContent.trim()).join(' | ');
const workspaceReads = (d) => d.requests.filter((r) => r.url === '/api/workspace').length;

test('a free chat refused with 413: the rail says it is too long to move, sends the move once, and the chat stays free', async () => {
  const w = world(413);
  await withDom(server, { handler: w.handler }, async (d) => {
    await rail(d);
    const reads = workspaceReads(d);
    await move(d, 'Garden log', 'Kitchen');
    await d.waitFor(() => w.moves.length > 0 && alertText(d) !== '', { what: 'the refused move' });
    await d.settle(400);
    assert.equal(alertText(d), TOO_LONG, 'the plain too-long line, not the generic error');
    assert.equal(w.moves.length, 1, `one move request, not retried (${w.moves.length})`);
    assert.deepEqual(w.moves[0], { url: '/api/chats/c1/move', body: { projectId: 'p1' } });
    assert.equal(workspaceReads(d), reads, 'the list is not re-read: nothing moved');
    // Still a free chat: Kitchen is still a place to move it to, and there is no Remove from project.
    await openMenu(d, 'Garden log');
    assert.ok(items(d).includes('Kitchen'), `Kitchen is still offered (${items(d).join(', ')})`);
    assert.equal(items(d).includes('Remove from project'), false, 'it is not in a project');
    await closeMenu(d);
    assert.equal(w.moves.length, 1, 'opening the menu again sent nothing');
  });
});

test('a project chat refused with 413 on Remove from project stays in its project', async () => {
  const w = world(413);
  await withDom(server, { handler: w.handler }, async (d) => {
    await rail(d);
    await move(d, 'Soup ideas', 'Remove from project');
    await d.waitFor(() => w.moves.length > 0 && alertText(d) !== '', { what: 'the refused move' });
    await d.settle(400);
    assert.equal(alertText(d), TOO_LONG);
    assert.equal(w.moves.length, 1, 'one move request');
    assert.deepEqual(w.moves[0].body, { projectId: null });
    await openMenu(d, 'Soup ideas');
    assert.ok(items(d).includes('Remove from project'), `still in Kitchen (${items(d).join(', ')})`);
    assert.equal(items(d).includes('Kitchen'), false, 'Kitchen is where it already is');
  });
});

test('no regression: another refused move (409, destination full) still shows the generic change-failed error', async () => {
  const w = world(409);
  await withDom(server, { handler: w.handler }, async (d) => {
    await rail(d);
    await move(d, 'Garden log', 'Kitchen');
    await d.waitFor(() => w.moves.length > 0 && alertText(d) !== '', { what: 'the refused move' });
    await d.settle(400);
    assert.ok(alertText(d).startsWith(CHANGE_FAILED), `the generic error (${alertText(d)})`);
    assert.doesNotMatch(alertText(d), /too long to move/);
    await openMenu(d, 'Garden log');
    assert.ok(items(d).includes('Kitchen'), 'the chat stays free');
  });
});
