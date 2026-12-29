'use strict';
// C19 tags in the chat list, C17 suggested project and tags (Accept / Edit / Dismiss), C18 the "Linked from" panel.
// All three exist only while the server's chatFraming feature is on: with it off nothing is shown and nothing is requested.
// jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const frame = (tags, links = [], extra = {}) => ({ projectId: null, kind: 'idea', tags, links, confirmed: true, source: 'user', ...extra });
const CHATS = [
  { id: 'c1', title: 'Meal plan', updatedAt: 4, createdAt: 1, frame: frame(['food/recipes', 'plans']) },
  { id: 'c2', title: 'Budget', updatedAt: 3, createdAt: 1, frame: frame(['plans']) },
  { id: 'c3', title: 'Trip', updatedAt: 2, createdAt: 1, frame: frame([], ['c1']) },
  { id: 'c4', title: 'Loose thoughts', updatedAt: 1, createdAt: 1 },
];
const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });

function world({ flags = { chatFraming: true }, chats = CHATS, suggest = { frame: { projectId: 'p1', kind: 'idea', tags: ['food', 'weekly'], links: ['c1'], confirmed: false, source: 'suggested' } }, autoAccept = false, moveStatus = 200, suggestStatus = 200 } = {}) {
  const w = { flags };
  w.handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: w.flags };
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: chats };
    if (/^\/api\/chats\/c\d\/history$/.test(rel) && method === 'GET') return { history: [{ role: 'user', content: 'Plan dinners' }, { role: 'assistant', content: 'Here is a plan.' }], revision: 'r1' };
    if (/\/history$/.test(rel)) return { ok: true, revision: 'r2' };
    if (rel === '/api/chat') return sse({ type: 'delta', text: 'Here is a plan.' }, { type: 'done', model: 'm' });
    if (rel === '/api/chat-framing/suggest') return suggestStatus === 200 ? suggest : json({ error: 'Stub: HTTP 500 /api/chat-framing/suggest' }, suggestStatus);
    if (rel === '/api/chat-framing/preferences') return { autoAccept, keepReasoningTraces: false };
    if (/^\/api\/chats\/[^/]+\/move$/.test(rel) && method === 'POST') return moveStatus === 200 ? { ok: true, from: null } : json({ error: 'Stub: HTTP 500 /api/chats/x/move leaked words' }, moveStatus);
    if (rel === '/api/freechats' && method === 'POST') return { ok: true };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return w;
}

async function screen(d) {
  (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { RailList } = await d.ssr('/src/v2/shell/Rail.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const h = d.React.createElement;
  await d.mount(h(TooltipProvider, null, h(WorkspaceProvider, null, h(RailList, { mode: 'chat', surface: 'chat', collapsed: false, rail: [{ id: 'recents', visible: true }], agentNav: { health: { noevia: true, hermes: false, n8n: false } } }), h(ChatSurface))));
  await d.settle(250);
}
const rows = (d) => d.qa('section[aria-label="All chats"] > div.group').map((r) => r.textContent.trim());
const hashTo = async (d, hash) => { await d.act(async () => { d.w.location.hash = hash; d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange')); }); await d.settle(200); };
const framingCalls = (d) => d.requests.filter((r) => r.url.startsWith('/api/chat-framing') || /\/move$/.test(r.url));

test('with chatFraming off nothing is shown and no framing request is made', async () => {
  const w = world({ flags: {} });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.equal(d.q('[role="group"][aria-label="Tags"]'), null, 'no tag tree');
    assert.equal(d.q('button[aria-label^="Links in this chat"]'), null, 'no Links button');
    assert.equal(d.q('input[aria-label^="Search chats"]'), null);
    assert.equal(d.requests.filter((r) => r.url === '/api/features').length >= 1, true, 'only the switch itself is read');
    await hashTo(d, '#/chat');
    const box = d.q('textarea[aria-label="Message"]');
    await d.setValue(box, 'Plan dinners for the week');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(250);
    assert.ok(d.requests.some((r) => r.url === '/api/chat'), 'the message was sent');
    assert.deepEqual(framingCalls(d), [], 'no suggestion, preferences or move request');
    assert.equal(d.q('section[aria-label="Suggested project and tags"]'), null);
  });
});

test('tags in the chat list: a tree with counts, a parent tag matches the tags under it, choosing one filters the list', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    const group = d.q('[role="group"][aria-label="Tags"]');
    assert.ok(group, 'the tag tree shows');
    const plans = d.q('button[aria-label="Show chats tagged #plans"]');
    const food = d.q('button[aria-label="Show chats tagged #food"]');
    assert.match(plans.textContent, /plans\s*2/);
    assert.match(food.textContent, /food\s*1/);
    assert.equal(d.q('button[aria-label="Show chats tagged #food/recipes"]'), null, 'a nested tag stays folded until opened');
    await d.click(d.q('button[aria-label="Show tags under #food"]'));
    assert.ok(d.q('button[aria-label="Show chats tagged #food/recipes"]'));
    assert.equal(rows(d).length, 4);
    await d.click(plans);
    await d.settle(60);
    const input = d.q('input[aria-label^="Search chats"]');
    assert.equal(input.value, '#plans');
    assert.equal(rows(d).length, 2);
    assert.ok(rows(d).some((r) => r.includes('Meal plan')) && rows(d).some((r) => r.includes('Budget')));
    assert.equal(rows(d).some((r) => r.includes('Trip')), false);
    await d.setValue(input, '#food');
    await d.settle(60);
    assert.equal(rows(d).length, 1, 'the parent tag matches the nested one');
    assert.match(rows(d)[0], /Meal plan/);
    await d.setValue(input, '#plans bud');
    await d.settle(60);
    assert.equal(rows(d).length, 1, 'a tag plus words: both must match');
    assert.match(rows(d)[0], /Budget/);
    assert.equal(d.requests.some((r) => r.url.includes('/api/search')), false, 'a tag filter asks nothing of the server');
  });
});

test('Links panel: "Linked from" lists the chats that link here, a tag chip filters the list, and a chat in the panel opens', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    const btn = d.q('button[aria-label^="Links in this chat"]');
    assert.ok(btn, 'the Links button shows');
    assert.match(btn.getAttribute('aria-label'), /1 chat links here/);
    await d.click(btn);
    await d.settle(60);
    const from = d.q('section[aria-label="Linked from"]');
    assert.match(from.textContent, /Trip/);
    assert.doesNotMatch(from.textContent, /Budget/);
    await d.click(d.byText('section[aria-label="Tags"] button', '#plans'));
    await d.settle(100);
    assert.equal(d.q('input[aria-label^="Search chats"]').value, '#plans');
  });
  // a chat that nothing links to says so plainly
  await withDom(server, { hash: '#/chat/c2', handler: w.handler }, async (d) => {
    await screen(d);
    await d.click(d.q('button[aria-label^="Links in this chat"]'));
    await d.settle(60);
    assert.match(d.q('section[aria-label="Linked from"]').textContent, /No other chat links to this one yet/);
  });
});

async function firstMessage(d) {
  await hashTo(d, '#/chat');
  await d.setValue(d.q('textarea[aria-label="Message"]'), 'Plan dinners for the week');
  await d.click(d.q('button[aria-label="Send"]'));
  await d.settle(300);
}

test('a new chat\'s first message gets a suggested project and tags; nothing is saved until Accept, which saves the frame and moves the chat', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    await firstMessage(d);
    const sug = d.requests.find((r) => r.url === '/api/chat-framing/suggest');
    assert.ok(sug, 'the suggestion was asked for');
    assert.equal(sug.body.message, 'Plan dinners for the week');
    const row = d.q('section[aria-label="Suggested project and tags"]');
    assert.ok(row, 'the suggestion shows');
    assert.match(row.textContent, /Kitchen/);
    assert.match(row.textContent, /#food/);
    assert.match(row.textContent, /#weekly/);
    assert.match(row.textContent, /Nothing changes until you accept/);
    assert.equal(d.requests.some((r) => /\/move$/.test(r.url)), false, 'nothing saved yet');
    await d.click(d.byText('button', 'Accept'));
    await d.settle(250);
    const move = d.requests.find((r) => /\/move$/.test(r.url));
    assert.ok(move, 'the chat was filed');
    assert.equal(move.body.projectId, 'p1');
    assert.deepEqual(move.body.frame.tags, ['food', 'weekly']);
    assert.equal(move.body.frame.confirmed, true);
    assert.equal(move.body.frame.source, 'user');
    assert.equal(d.q('section[aria-label="Suggested project and tags"]'), null, 'the suggestion goes once saved');
  });
});

test('the suggestion waits for the end of the first answer and is one line after it, with everything Accept would save', async () => {
  const w = world(); const plain = w.handler; let out;
  w.handler = (rel, method, body) => (rel === '/api/chat' ? new Response(new ReadableStream({ start(c) { out = c; c.enqueue(new TextEncoder().encode('data: {"type":"delta","text":"Here is"}\n\n')); } }), { status: 200, headers: { 'content-type': 'text/event-stream' } }) : plain(rel, method, body));
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    await firstMessage(d);
    await d.waitFor(() => /Here is/.test(d.text()), { what: 'the beginning of the answer' });
    assert.ok(d.requests.some((r) => r.url === '/api/chat-framing/suggest'));
    assert.equal(d.q('section[aria-label="Suggested project and tags"]'), null, 'not while the answer comes');
    await d.act(async () => { out.enqueue(new TextEncoder().encode('data: {"type":"done","model":"m"}\n\n')); out.close(); });
    const row = await d.waitFor(() => d.q('section[aria-label="Suggested project and tags"]'), { what: 'the line' });
    assert.ok(d.q('[data-role="assistant"]').compareDocumentPosition(row) & 4, 'after the answer');
    assert.equal(row.querySelector('p span[dir]').textContent, 'Kitchen · Idea · #food #weekly · 1 related');
    assert.deepEqual([...row.querySelectorAll('button')].map((b) => b.textContent), ['Accept', 'Edit', 'Dismiss']);
  });
});

test('Edit then Accept sends the edited tags; removing the project keeps the chat where it is; Dismiss saves nothing', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    await firstMessage(d);
    assert.equal(d.q('button[aria-label="Remove tag food"]'), null, 'the line has no parts to take off');
    await d.click(d.qa('section[aria-label="Suggested project and tags"] button').find((b) => b.textContent.trim() === 'Edit'));
    await d.click(d.q('button[aria-label="Remove project Kitchen"]'));
    await d.click(d.q('button[aria-label="Remove tag food"]'));
    const tags = d.q('input[placeholder^="#tag"]');
    assert.equal(tags.value, '#weekly', 'one taken off is not brought back by the box');
    await d.setValue(tags, '#weekly #dinner');
    await d.click(d.byText('button', 'Accept'));
    await d.settle(250);
    const move = d.requests.find((r) => /\/move$/.test(r.url));
    assert.equal(move.body.projectId, null, 'no project: the chat stays in its list');
    assert.deepEqual(move.body.frame.tags, ['weekly', 'dinner']);
  });
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await screen(d);
    await firstMessage(d);
    await d.click(d.byText('button', 'Dismiss'));
    await d.settle(100);
    assert.equal(d.q('section[aria-label="Suggested project and tags"]'), null);
    assert.equal(d.requests.some((r) => /\/move$/.test(r.url)), false);
  });
});

test('"Accept suggested projects and tags" (Privacy) accepts by itself', async () => {
  const w = world({ autoAccept: true });
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    await firstMessage(d);
    await d.settle(200);
    assert.ok(d.requests.some((r) => /\/move$/.test(r.url)), 'saved without a click');
    assert.equal(d.q('section[aria-label="Suggested project and tags"]'), null);
  });
});

test('a failed save keeps the suggestion with a fixed sentence (no server words); a missing or failed suggestion shows nothing and the chat works', async () => {
  const w = world({ moveStatus: 500 });
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await screen(d);
    await firstMessage(d);
    await d.click(d.byText('button', 'Accept'));
    await d.settle(250);
    const row = d.q('section[aria-label="Suggested project and tags"]');
    assert.ok(row, 'the suggestion stays so Accept can be tried again');
    assert.match(row.textContent, /The suggestion did not save\. Try Accept again\./);
    assert.doesNotMatch(d.text(), /leaked words|\/api\/|HTTP 500/);
  });
  for (const over of [{ suggest: { frame: null } }, { suggestStatus: 500 }]) {
    await withDom(server, { hash: '#/chat', handler: world(over).handler }, async (d) => {
      await screen(d);
      await firstMessage(d);
      assert.equal(d.q('section[aria-label="Suggested project and tags"]'), null);
      assert.match(d.text(), /Here is a plan\./, 'the reply still arrived');
    });
  }
});

test('only a new chat\'s first message asks for a suggestion', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'And one more thing');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(250);
    assert.equal(d.requests.some((r) => r.url === '/api/chat-framing/suggest'), false);
  });
});

test('the chat list finds a letter with its accent beside it, in a title, a project and a tag, and asks the server for one sign (#4704)', async () => {
  const two = 'Zu\u0308rich', one = 'Z\u00fcrich';
  for (const [typed, stored] of [[two, one], [one, two]]) {
    const w = world({ chats: [...CHATS, { id: 'c5', title: `${stored} trip`, updatedAt: 9, createdAt: 1, frame: frame([stored]) }] });
    await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
      await screen(d);
      await d.click(d.q(`button[aria-label="Show chats tagged #${stored}"]`));
      await d.settle(60);
      const input = d.q('input[aria-label^="Search chats"]');
      for (const text of [typed, `#${typed}`, `#${typed} ${typed}`]) {
        await d.setValue(input, text);
        await d.settle(400);
        assert.equal(rows(d).length, 1, text);
        assert.match(rows(d)[0], /trip/);
      }
      assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/chats/search')).map((r) => new URL(r.url, 'http://x').searchParams.get('q')), ['z\u00fcrich']);
    });
  }
});
