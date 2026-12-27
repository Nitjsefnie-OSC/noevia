'use strict';
// web#307: a public read's tool card shows the addresses in its result as links a phone can open (a web search's JSON as the pages it found,
// any other public text with its addresses linked, the raw text pretty-printed and linked too); a private tool's result stays plain text;
// only http(s) ever becomes a link. The Sources row under the answer follows the same rule for a prefetched search, as it streams and after
// the transcript is saved and loaded again. jsdom through Vite SSR with a fetch stub that streams the server's events.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

// The live shape (PB43 r4): the server's shortening note, then the search JSON.
const SEARCH = '[compacted: long values shortened.] ' + JSON.stringify({ query: 'node lts', results: [
  { url: 'https://www.herodevs.com/blog-posts/node-eol', title: 'Node.js EOL dates', content: 'Node.js 26 is the Active LTS line.' },
  { url: 'https://nodejs.org/en/about/previous-releases', title: 'Previous releases', content: 'Release schedule' },
  { url: 'javascript:alert(1)', title: 'Not a page' },
] });
const CARDS = 'ul[aria-label="Tools used"]';
/** In the chat the calls are steps of the live line. */
const STEP = 'li[data-step-call="tavily_search"]';
const SOURCES = '[role="group"][aria-label="Sources"]';
const links = (d, sel) => d.qa(sel).map((a) => ({ href: a.getAttribute('href'), target: a.getAttribute('target'), rel: a.getAttribute('rel'), text: a.textContent }));

async function openCard(d, calls) {
  const { ToolCalls } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  await d.mount(d.React.createElement(ToolCalls, { calls }));
  for (const b of d.qa(`${CARDS} button[aria-expanded="false"]`)) await d.click(b);
  await d.waitFor(() => d.qa(`${CARDS} pre`).length >= calls.length, { what: 'the opened cards' });
}

test('web#307: a public search card lists its pages as links (new tab, no opener); the raw text is pretty-printed with its addresses linked', async () => {
  await withDom(server, { role: 'member' }, async (d) => {
    await openCard(d, [{ name: 'tavily_search', args: '{"query":"node lts"}', result: SEARCH, status: 'done', public: true }]);
    const pages = links(d, 'a[data-tool-page]');
    assert.deepEqual(pages.map((a) => a.href), ['https://www.herodevs.com/blog-posts/node-eol', 'https://nodejs.org/en/about/previous-releases']);
    assert.equal(pages.every((a) => a.target === '_blank' && a.rel === 'noopener noreferrer'), true);
    await d.click(d.byText('button', 'Show the raw result'));
    const raw = await d.waitFor(() => d.qa(`${CARDS} pre`).find((p) => p.textContent.includes('"results"')), { what: 'the raw result' });
    assert.match(raw.textContent, /^\[compacted: long values shortened\.\]\n\{\n {2}"query": "node lts",/, 'the note, then the JSON one field a line');
    const inRaw = links(d, 'pre a[data-tool-link]');
    assert.deepEqual(inRaw.map((a) => a.href), ['https://www.herodevs.com/blog-posts/node-eol', 'https://nodejs.org/en/about/previous-releases']);
    assert.equal(inRaw.every((a) => a.target === '_blank' && a.rel === 'noopener noreferrer'), true);
    assert.ok(raw.textContent.includes('"url": "javascript:alert(1)"'), 'the javascript: address stays in the text');
    assert.equal(d.qa('a[href^="javascript:"]').length, 0, 'and is never a link');
  });
});

test('web#307: any other public read shows its addresses as links where they stand; sentence punctuation stays text', async () => {
  await withDom(server, { role: 'member' }, async (d) => {
    await openCard(d, [{ name: 'wikipedia_search', args: '{"q":"Node.js"}', result: 'Node.js (see https://en.wikipedia.org/wiki/Node.js). Also https://nodejs.org/en.', status: 'done', public: true }]);
    assert.equal(d.qa('a[data-tool-page]').length, 0, 'not a search list');
    const inText = links(d, 'pre a[data-tool-link]');
    assert.deepEqual(inText.map((a) => [a.href, a.text]), [['https://en.wikipedia.org/wiki/Node.js', 'https://en.wikipedia.org/wiki/Node.js'], ['https://nodejs.org/en', 'https://nodejs.org/en']]);
    assert.equal(inText.every((a) => a.target === '_blank' && a.rel === 'noopener noreferrer'), true);
    const pre = d.qa(`${CARDS} pre`).find((p) => p.textContent.startsWith('Node.js'));
    assert.equal(pre.textContent, 'Node.js (see https://en.wikipedia.org/wiki/Node.js). Also https://nodejs.org/en.', 'the text reads exactly as sent');
  });
});

test('web#307: a private tool result keeps its addresses as plain text, even when it is shaped like a search', async () => {
  await withDom(server, { role: 'member' }, async (d) => {
    await openCard(d, [
      { name: 'files_search', args: '{"q":"router"}', result: JSON.stringify({ results: [{ url: 'http://10.0.0.5/admin', title: 'Router admin' }] }), status: 'done' },
      { name: 'diary_read_month', args: '{"month":"2026-11"}', result: 'Entries: http://nas.local/diary/2026-11 and https://example.test/note', status: 'done' },
    ]);
    assert.equal(d.qa(`${CARDS} a`).length, 0, 'no link in a private card');
    assert.ok(d.qa(`${CARDS} pre`).some((p) => p.textContent.includes('http://10.0.0.5/admin')), 'the address is still readable');
    assert.ok(d.qa(`${CARDS} pre`).some((p) => p.textContent.includes('http://nas.local/diary/2026-11')));
  });
});

test('web#307: only http(s) becomes a link; javascript: and data: stay text, and a failed or declined public read links nothing', async () => {
  await withDom(server, { role: 'member' }, async (d) => {
    await openCard(d, [
      { name: 'web_fetch', args: '{}', result: 'javascript:alert(1) data:text/html,<b>x</b> JAVASCRIPT:alert(2) https://ok.example/page', status: 'done', public: true },
      { name: 'web_fetch', args: '{}', result: 'Error at https://bad.example/x', status: 'error', public: true },
      { name: 'web_fetch', args: '{}', result: 'Not approved https://denied.example/x', status: 'denied', public: true },
    ]);
    assert.deepEqual(links(d, `${CARDS} a`).map((a) => a.href), ['https://ok.example/page']);
    assert.equal(d.qa('a[href^="javascript:" i], a[href^="data:" i]').length, 0);
    assert.ok(d.text().includes('data:text/html,<b>x</b>'), 'the text is shown, not run');
  });
});

// --- The Sources row for a prefetched search, as noevia-rs main (2b991aa) streams it: crates/chat-turn/src/native/mod.rs:1171-1195 sends a
// "Searching…" status, the `tool` at index 0 and its `tool_result`, before any model text. The gate's own path (gate.rs:607-609) adds
// `public: true`; the prefetch path does not yet (noevia-rs#936).
const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Node', updatedAt: 1, createdAt: 1 }], createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
const prefetchEvents = (extra) => [
  { type: 'meta', model: 'm' },
  { type: 'status', text: 'Searching…', phase: 'searching' },
  { type: 'tool', index: 0, name: 'tavily_search', args: '{"query":"latest Node.js LTS release"}' },
  { type: 'tool_result', index: 0, name: 'tavily_search', text: SEARCH, ...extra },
  { type: 'delta', text: 'Node.js 26 is the current LTS line.' },
  { type: 'done', model: 'm' },
];

function world(events, saved, store) {
  return (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: saved, revision: 'r1' };
    if (rel === '/api/chats/c1/history' && method === 'POST') { if (store) store.history = body.history; return { ok: true, revision: 'r2' }; }
    if (rel === '/api/chat') return sse(...events);
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
}
async function mountChat(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
}
async function ask(d) {
  await mountChat(d);
  await d.setValue(d.qa('textarea[aria-label="Message"]')[0], 'QA what is the latest Node.js LTS release?');
  await d.click(d.qa('button[aria-label="Send"]')[0]);
  await d.waitFor(() => d.text().includes('Node.js 26 is the current LTS line.') && d.q('button[aria-label="Send"]'), { what: 'the finished reply' });
  await d.settle(200);
}
const sourceSites = (d) => d.qa(`${SOURCES} a[data-web-source]`).map((a) => a.textContent);

test('web#307: a prefetched search marked public shows the Sources row and linked pages, and both survive a save and reload', async () => {
  const store = {};
  await withDom(server, { hash: '#/chat/c1', role: 'member', handler: world(prefetchEvents({ public: true }), [], store) }, async (d) => {
    await ask(d);
    await d.waitFor(() => sourceSites(d).length, { what: 'the Sources row' });
    assert.deepEqual(sourceSites(d), ['Node.js EOL dates', 'Previous releases']);
    assert.equal(d.qa(`${SOURCES} a`).every((a) => a.getAttribute('rel') === 'noopener noreferrer' && a.getAttribute('target') === '_blank'), true);
    await d.waitFor(() => Array.isArray(store.history) && store.history.some((m) => m.role === 'assistant' && m.toolCalls?.length), { what: 'the saved transcript' });
  });
  const reply = store.history.find((m) => m.role === 'assistant');
  assert.equal(reply.toolCalls[0].public, true, 'the saved call keeps public');
  assert.equal(reply.toolCalls[0].result, SEARCH, 'and its result');
  await withDom(server, { hash: '#/chat/c1', role: 'member', handler: world([], store.history) }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => sourceSites(d).length, { what: 'the Sources row after a reload' });
    assert.deepEqual(sourceSites(d), ['Node.js EOL dates', 'Previous releases']);
    await d.click(d.q(`${STEP} button`));
    await d.waitFor(() => d.qa('a[data-tool-page]').length, { what: 'the page links in the reloaded card' });
    assert.deepEqual(d.qa('a[data-tool-page]').map((a) => a.getAttribute('href')), ['https://www.herodevs.com/blog-posts/node-eol', 'https://nodejs.org/en/about/previous-releases']);
  });
});

test('web#307: the prefetched search as noevia-rs main sends it today (no public) lists no sources and links nothing, live or reloaded', async () => {
  const store = {};
  await withDom(server, { hash: '#/chat/c1', role: 'member', handler: world(prefetchEvents({}), [], store) }, async (d) => {
    await ask(d);
    assert.equal(d.qa(SOURCES).length, 0, 'no Sources row: the result is not marked public (noevia-rs#936)');
    await d.click(d.q(`${STEP} button`));
    await d.waitFor(() => d.q(`${STEP} button[aria-expanded="true"]`), { what: 'the opened card' });
    await d.settle(100);
    assert.equal(d.qa(`${STEP} a`).length, 0, 'the card links nothing either');
    assert.ok(d.qa(`${STEP} pre`).some((p) => p.textContent.includes('https://www.herodevs.com/blog-posts/node-eol')), 'its addresses stay readable as text');
    await d.waitFor(() => Array.isArray(store.history) && store.history.some((m) => m.role === 'assistant' && m.toolCalls?.length), { what: 'the saved transcript' });
  });
  assert.equal(store.history.find((m) => m.role === 'assistant').toolCalls[0].public, undefined);
  await withDom(server, { hash: '#/chat/c1', role: 'member', handler: world([], store.history) }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => d.text().includes('Node.js 26 is the current LTS line.'), { what: 'the reloaded reply' });
    assert.equal(d.qa(SOURCES).length, 0);
  });
});
