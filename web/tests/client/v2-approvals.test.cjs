'use strict';
// C7: a question the assistant asked ("may I change this file?") shows again after a reload or when it is waiting in
// another tab or on another device. jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const CARD = { id: 'ap1', name: 'write_file', args: '{"path":"notes.md"}', target: 'notes.md', targetKind: 'drive' };
const CHAT = { id: 'c1', title: 'Weekly notes', updatedAt: 1, createdAt: 1 };

function world(over = {}) {
  const state = { pending: [{ id: 'ap1', kind: 'write', card: CARD }], history: [{ role: 'user', content: 'Update my notes' }], revision: 'r1', fail: false, ...over };
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [CHAT] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: state.history, revision: state.revision };
    if (rel.startsWith('/api/tool-approvals?chat=c1')) return state.fail ? json({ error: 'x' }, 500) : { pending: state.pending };
    if (rel === '/api/tool-approvals/ap1' && method === 'POST') {
      if (state.answerFails) return json({ error: 'Stub: HTTP 500 /api/tool-approvals/ap1' }, 500);
      state.pending = []; state.history = [...state.history, { role: 'assistant', content: 'Done, the notes are updated.' }]; state.revision = 'r2';
      return { ok: true };
    }
    if (rel.startsWith('/api/chats/c1/context')) return { project: null };
    return undefined;
  };
  return { state, handler };
}

async function chatScreen({ React, ssr, mount }) {
  const { ChatSurface } = await ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await ssr('/src/v2/data/workspace.tsx');
  await mount(React.createElement(WorkspaceProvider, null, React.createElement(ChatSurface)));
}

test('after a reload the waiting question shows again and can be approved; the finished reply then appears', async () => {
  const { state, handler } = world();
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    const section = d.q('section[aria-label="Waiting for your answer"]');
    assert.ok(section, 'the waiting section shows');
    assert.match(section.textContent, /waiting for your answer/i);
    assert.match(section.textContent, /Write file/, 'the tool is named in words (#326), its raw id only in a title');
    assert.match(section.textContent, /Approval needed/);
    const approve = d.byText('button', 'Approve');
    assert.ok(approve, 'Approve is offered');
    await d.click(approve);
    await d.settle(100);
    const post = d.requests.find((r) => r.method === 'POST' && r.url === '/api/tool-approvals/ap1');
    assert.deepEqual(post && post.body, { decision: 'approve' });
    assert.equal(state.pending.length, 0);
    // The header line goes at once after a successful decision, before the next poll clears the section.
    assert.doesNotMatch(d.text(), /waiting for your answer/i);
    // The next ask finds nothing open and reads the saved copy, so the written reply shows without a reload.
    await d.act(async () => { await new Promise((r) => setTimeout(r, 4300)); });
    assert.match(d.text(), /Done, the notes are updated\./);
    assert.equal(d.q('section[aria-label="Waiting for your answer"]'), null);
  });
});

test('other words under the same question (another try of the same call): the page shows the new ones, never the old ones with an Allow that works', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    const card = () => d.q('[data-approval="open"]').textContent;
    const [first] = w.state.pending; const args = '{"path":"other.md","content":"something else"}';
    assert.ok(!card().includes('something else'));
    w.state.pending = [{ ...first, card: { ...first.card, args } }];
    await d.act(async () => { await new Promise((r) => setTimeout(r, 4300)); });
    assert.match(card(), /something else/);
  });
});

test('a question whose content the server did not keep shows only the plain "waiting elsewhere" line', async () => {
  const { handler } = world({ pending: [{ id: 'ap9', kind: 'route' }] });
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    assert.match(d.text(), /Waiting for your approval in another tab or window/);
    assert.equal(d.byText('button', 'Approve'), undefined);
  });
});

test('nothing is shown, and nothing breaks, when no question is open', async () => {
  const { handler } = world({ pending: [] });
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    assert.equal(d.q('section[aria-label="Waiting for your answer"]'), null);
    assert.match(d.text(), /Update my notes/);
  });
});

test('a failed read keeps the chat usable and shows no error text', async () => {
  const { handler } = world({ fail: true });
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    assert.match(d.text(), /Update my notes/);
    assert.equal(d.q('section[aria-label="Waiting for your answer"]'), null);
    assert.doesNotMatch(d.text(), /\/api\/|HTTP 500/);
    assert.ok(d.q('textarea'), 'the composer is still there');
  });
});

test('a failed answer says so in plain words, never the route', async () => {
  const { handler } = world({ answerFails: true });
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    await d.click(d.byText('button', 'Deny'));
    await d.settle(100);
    const alert = d.q('[role="alert"]');
    assert.ok(alert);
    assert.match(alert.textContent, /did not go through/i);
    assert.doesNotMatch(d.text(), /\/api\/|HTTP 500|Stub/);
    assert.ok(d.byText('button', 'Approve'), 'the buttons stay so the person can try again');
  });
});

test('the "waiting for your answer" line goes once a question is denied', async () => {
  const { handler } = world();
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    assert.match(d.text(), /waiting for your answer/i);
    await d.click(d.byText('button', 'Deny'));
    await d.settle(100);
    assert.doesNotMatch(d.text(), /waiting for your answer/i);
    assert.match(d.text(), /Declined/);
  });
});

test('a failed answer keeps the waiting line, because the question is still open', async () => {
  const { handler } = world({ answerFails: true });
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    await d.click(d.byText('button', 'Approve'));
    await d.settle(100);
    assert.match(d.text(), /waiting for your answer/i);
  });
});

test('C6: a question whose arguments hold text from elsewhere says where it came from, and a call whose source could not be checked says that', async () => {
  const withNote = { id: 'ap1', kind: 'write', card: { ...CARD, provenance: [{ source: 'a web page', field: 'body' }] } };
  const { handler } = world({ pending: [withNote] });
  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    const note = d.q('[data-testid="tool-approval-provenance"]');
    assert.ok(note, 'the safety line shows');
    assert.match(note.textContent, /Contains text from a web page in “body”\. Check it before allowing/);
  });
  const unchecked = { id: 'ap1', kind: 'write', card: { ...CARD, provenance: [{ unchecked: true }] } };
  await withDom(server, { hash: '#/chat/c1', handler: world({ pending: [unchecked] }).handler }, async (d) => {
    await chatScreen(d);
    await d.settle(150);
    assert.match(d.q('[data-testid="tool-approval-provenance"]').textContent, /could not be checked, so it is asked about on its own/);
  });
});

test('#2968: a step approved after the page had gone: the change is told, with no Retry that would run it again', async () => {
  for (const [applied, note] of [[1, '1 change was saved. The reply ended there, because the page was closed or reloaded.'], [0, "The reply ended after the step you approved, because the page was closed or reloaded. The step's result is above."]]) {
    const { handler } = world({ pending: [], history: [{ role: 'user', content: 'Update my notes' }, { role: 'assistant', content: '', model: 'm', toolCalls: [{ name: 'project_append_file', args: '{}', status: 'done', applied: applied > 0, result: 'Added.' }], paused: { reason: 'approved', applied } }] });
    await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
      await chatScreen(d);
      await d.waitFor(() => d.q('[data-paused]'), { what: 'the note' });
      assert.equal(d.q('[data-paused]').textContent, note);
      assert.doesNotMatch(d.text(), /interrupted/i);
      assert.equal(d.byText('button', 'Retry'), undefined);
    });
  }
});

test('#2968: a reply that ended on its card says why in words; a card nobody answered never reads "Declined"', async () => {
  const call = { name: 'project_append_file', args: '{}', status: 'denied', result: 'ERROR: not run' };
  for (const [reason, note, word, never] of [['declined', 'No change was made: you declined Add to a project file.', 'Declined', 'Not answered'], ['unanswered', 'No change was made: time ran out before you answered. Not run: Add to a project file.', 'Not answered', 'Declined'], ['withdrawn', 'No change was made: the page was closed or reloaded before you answered. Not run: Add to a project file.', 'Not answered', 'Declined']]) {
    const { handler } = world({ pending: [], history: [{ role: 'user', content: 'Update my notes' }, { role: 'assistant', content: '', model: 'm', toolCalls: [call], paused: { reason, applied: 0, declined: [call.name] } }] });
    await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
      await chatScreen(d);
      await d.waitFor(() => d.q('[data-paused]'), { what: 'the note' });
      assert.equal(d.q('[data-paused]').textContent, note);
      const row = d.q('[data-role="assistant"] li[data-step-call]').textContent;
      assert.ok(row.includes(word) && !row.includes(never), row);
      assert.doesNotMatch(d.text(), /interrupted/i);
    });
  }
});
