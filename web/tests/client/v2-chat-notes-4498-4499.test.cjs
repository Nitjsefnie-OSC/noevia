'use strict';
// noevia#4498: a reply's note ("Thinking reached its budget, …") and the time to its first word are saved with it, so a reload or a second
// tab shows them. noevia#4499: a chat whose oldest messages the server archived says how many, at the top.
// jsdom through Vite SSR (not a real browser); the pictures are qa/v2-chat-notes-4498.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const NOTE = 'Thinking reached its budget, so the answer was written without further reasoning.';
const plain = (v) => JSON.parse(JSON.stringify(v));

async function chat(answer, run, events = []) {
  const saved = [];
  const h = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', title: 'T', updatedAt: 1, createdAt: 1 }] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return answer;
    if (rel === '/api/chats/c1/history' && method === 'POST') { saved.push(body); return { ok: true, revision: 'r2' }; }
    if (rel === '/api/chat') return new Response([{ type: 'telemetry', timeToFirstToken: 6.61 }, { type: 'warning', text: NOTE }, { type: 'delta', text: 'Done.' }, ...events, { type: 'done', model: 'm' }].map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  await withDom(server, { hash: '#/chat/c1', handler: h }, async (d) => {
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.settle(250);
    await run(d, saved);
  });
}

test('a reply saved by the server shows its note and first-word time when the chat is opened', async () => {
  await chat({ history: [{ role: 'user', content: 'Q' }, { role: 'assistant', content: 'A', stats: { completionTokens: 18, tokensPerSecond: 41.2, firstTokenSeconds: 6.61 }, warning: NOTE }], revision: 'r1' }, async (d) => {
    assert.equal(d.q('[data-reply-notice]').textContent, NOTE);
    assert.match(d.text(), /41\.2 tok\/s · 18 tokens · first word in 6\.61 s/);
  });
});

test('this page saves both with the reply it watched, also when no token counts came', async () => {
  await chat({ history: [], revision: 'r1' }, async (d, saved) => {
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Plan Friday');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(300);
    const reply = saved[saved.length - 1].history.at(-1);
    assert.equal(reply.warning, NOTE);
    assert.deepEqual(plain(reply.stats), { firstTokenSeconds: 6.61 });
  });
});

test('#4713: after a reload the line reads as it did when the reply finished', async () => {
  const { entriesFor, messageFromEntry } = await server.ssrLoadModule('/src/shared/transcript-variants.ts');
  const { replyFooterLine, replyExtrasFromUsage } = await server.ssrLoadModule('/src/v2/lib/reply-stats.ts');
  const usage = { timeToFirstToken: 3.52, drafted: 200, accepted: 198, contextUsed: 900, contextSize: 32768 };
  const live = { id: 'a', role: 'assistant', content: 'One', senderLabel: 'Auto (fast) · qa-model', stats: { completionTokens: 171, tokensPerSecond: 123.6, elapsedMs: 8200 }, replyExtras: replyExtrasFromUsage(usage) };
  const line = (m) => replyFooterLine(m, { senderLabel: m.senderLabel });
  assert.match(line(live), /^Auto \(fast\) · qa-model · 123\.6 tok\/s · 171 tokens · 8\.2 s · first word in 3\.52 s · speed-up guesses 99% right · /);
  const [saved] = plain(entriesFor([live]));
  assert.equal(line(messageFromEntry(saved, '1')), line(live));
  // The server's own copy of the reply (rs/crates/chat-turn record.rs) has the same fields.
  assert.deepEqual(saved.stats, { completionTokens: 171, tokensPerSecond: 123.6, elapsedMs: 8200, mtpRate: 0.99, contextUsed: 900, contextSize: 32768, firstTokenSeconds: 3.52 });
  assert.equal('replyExtras' in messageFromEntry({ role: 'assistant', content: 'A', stats: { mtpRate: 'x' } }, '1'), false);
});

test('#4713: the page shows and saves the time the server says', async () => {
  await chat({ history: [], revision: 'r1' }, async (d, saved) => {
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Plan Friday');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(300);
    assert.match(d.text(), /18 tokens · 7\.4 s/);
    assert.equal(saved[saved.length - 1].history.at(-1).stats.elapsedMs, 7400);
  }, [{ type: 'usage', completionTokens: 18, elapsedMs: 7400 }]);
});

test('each of several answers keeps its own note and time', async () => {
  const { entriesFor, messageFromEntry, answersBeforeRegenerate, selectAnswer } = await server.ssrLoadModule('/src/shared/transcript-variants.ts');
  const { statsLine } = await server.ssrLoadModule('/src/v2/lib/reply-stats.ts');
  const user = { id: 'u', role: 'user', content: 'Q' };
  const first = { id: 'a', role: 'assistant', content: 'One', warning: NOTE, replyExtras: { firstTokenSeconds: 2, mtpRate: null } };
  const second = { id: 'b', role: 'assistant', content: 'Two', replyExtras: { firstTokenSeconds: 9, mtpRate: null } };
  const chatNow = [{ ...user, ...answersBeforeRegenerate(user, first) }, second];
  const back = selectAnswer(chatNow, 0, 0);
  assert.equal(back[1].warning, NOTE);
  assert.match(statsLine(back[1]), /first word in 2\.00 s/, 'not the time of the answer shown before');
  const again = selectAnswer(back, 0, 1);
  assert.equal(again[1].warning, undefined);
  assert.match(statsLine(again[1]), /first word in 9\.00 s/);
  const reloaded = plain(entriesFor(back)).map((h, i) => messageFromEntry(h, String(i)));
  assert.equal(reloaded[1].warning, NOTE);
  assert.equal(reloaded[1].stats.firstTokenSeconds, 2);
});

test('a note that is not text is no note', async () => {
  const { messageFromEntry } = await server.ssrLoadModule('/src/shared/transcript-variants.ts');
  for (const warning of [7, {}, ' ', null, ['x']]) assert.equal('warning' in messageFromEntry({ role: 'assistant', content: 'A', warning }, '1'), false);
  assert.equal(messageFromEntry({ role: 'assistant', content: 'A', warning: 'x'.repeat(5000) }, '1').warning.length, 1000);
  assert.equal('warning' in messageFromEntry({ role: 'user', content: 'Q', warning: 'x' }, '1'), false);
});

test('a chat with archived messages says how many above the first one it shows; others say nothing', async () => {
  const history = [{ role: 'user', content: 'Q' }, { role: 'assistant', content: 'A' }];
  await chat({ history, revision: 'r1', archived: 1240 }, async (d) => {
    const row = d.q('[data-chat-archived]');
    assert.equal(row.textContent, '1,240 older messages archived');
    assert.ok(row.compareDocumentPosition(d.q('[data-role="user"]')) & 4, 'before the first message');
  });
  await chat({ history, revision: 'r1', archived: 1 }, async (d) => assert.equal(d.q('[data-chat-archived]').textContent, '1 older message archived'));
  for (const archived of [undefined, 0, -2, '3', 1.5]) await chat({ history, revision: 'r1', archived }, async (d) => assert.equal(d.q('[data-chat-archived]'), null));
});
