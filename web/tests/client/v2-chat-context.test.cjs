'use strict';
// C15: the context meter (how full the chat's memory is), its warning wording at the thresholds, and Compact with a confirm.
// Pure rules in src/v2/lib/context-model.ts; the surface is rendered in jsdom through Vite SSR against a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const meter = (used, over = {}) => ({ historyCount: 2, model: 'Synth', limit: 10000, limitSource: 'Configured backend context', used, reserve: 1000, safety: 500, threshold: 8000,
  parts: [{ name: 'Messages & summary', tokens: used - 300 }, { name: 'Instructions, memory & sources', tokens: 300 }], compactedAt: null, covered: 0, updatedAt: 5, ...over });
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
const lines = (n) => Array.from({ length: n }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: `Line ${i}` }));

function world({ used = 6200, history = lines(2), meterStatus = 200, compact = () => sse({ type: 'status', text: 'Working' }, { type: 'done' }) } = {}) {
  const w = { used, compactCalls: 0 };
  w.handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', title: 'Long chat', updatedAt: 1, createdAt: 1 }] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history, revision: 'r1' };
    if (rel === '/api/chats/c1/context-window') return meterStatus === 200 ? { meter: meter(w.used) } : json({ error: 'Stub: HTTP 500 /api/chats/c1/context-window' }, meterStatus);
    if (rel === '/api/chat' && body && body.compactOnly) { w.compactCalls++; w.lastCompact = body; const out = compact(); if (out instanceof Response) return out; return out; }
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context') && !rel.includes('window')) return { project: null };
    if (/\/history$/.test(rel)) return { ok: true, revision: 'r2' };
    return undefined;
  };
  return w;
}

async function screen(d) {
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(200);
}

test('thresholds: under 80 is fine, 80 to 94 is getting full, 95 and over is almost full', async () => {
  const { levelFor, meterSentence, meterView } = await server.ssrLoadModule('/src/v2/lib/context-model.ts');
  assert.equal(levelFor(0), 'ok');
  assert.equal(levelFor(79), 'ok');
  assert.equal(levelFor(80), 'warn');
  assert.equal(levelFor(94), 'warn');
  assert.equal(levelFor(95), 'full');
  assert.equal(levelFor(100), 'full');
  assert.equal(meterSentence('ok'), '');
  assert.match(meterSentence('warn'), /getting full/);
  assert.match(meterSentence('full'), /almost full/);
  assert.doesNotMatch(meterSentence('warn', false), /compact/i, 'a chat with nothing to summarise is not told to compact');
  assert.match(meterSentence('full', false), /Start a new chat/);
  const v = meterView([{ id: 'a', role: 'user', content: 'x' }], meter(8500), false);
  assert.equal(v.level, 'warn');
  assert.ok(v.percent >= 85 && v.percent <= 86, `percent ${v.percent}`);
  assert.equal(meterView([], null, false), null, 'no measurement, no gauge');
});

test('a chat with room shows the gauge and no warning; a short chat has no Compact button', async () => {
  const w = world({ used: 6200 });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    const gauge = d.q('[role="meter"]');
    assert.ok(gauge, 'the gauge shows');
    assert.equal(gauge.getAttribute('aria-valuenow'), '62');
    assert.match(d.q('section[aria-label="Chat memory"]').textContent, /62%.*full/);
    assert.doesNotMatch(d.text(), /getting full|almost full/);
    assert.equal(d.byText('button', 'Compact'), undefined, 'two messages are not worth compacting');
  });
  // near full but too short to summarise: the warning does not promise a Compact that is not there
  const short = world({ used: 8600 });
  await withDom(server, { hash: '#/chat/c1', handler: short.handler }, async (d) => {
    await screen(d);
    assert.match(d.text(), /chat memory is getting full\.$|chat memory is getting full\./);
    assert.doesNotMatch(d.text(), /you can compact now/);
    assert.equal(d.byText('button', 'Compact'), undefined);
  });
});

test('near full: the warning and Compact appear; Compact asks first, Not now sends nothing, confirming sends the compact request and re-reads the meter', async () => {
  const w = world({ used: 8600, history: lines(8) });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.match(d.text(), /getting full/);
    const btn = d.byText('button', 'Compact');
    assert.ok(btn, 'Compact is offered');
    await d.click(btn);
    await d.settle(50);
    const dialog = d.q('[role="alertdialog"]');
    assert.ok(dialog, 'a confirm opens');
    assert.match(dialog.textContent, /replaces the older messages/);
    assert.match(dialog.textContent, /nothing is deleted/i);
    await d.click(d.byText('[role="alertdialog"] button', 'Not now'));
    await d.settle(50);
    assert.equal(w.compactCalls, 0, 'nothing was sent');
    await d.click(d.byText('button', 'Compact'));
    await d.settle(50);
    w.used = 3000;
    await d.click(d.byText('[role="alertdialog"] button', 'Compact'));
    await d.settle(200);
    assert.equal(w.compactCalls, 1);
    assert.equal(w.lastCompact.message, '');
    assert.equal(w.lastCompact.chatId, 'c1');
    assert.equal(w.lastCompact.history.length, 8);
    assert.match(d.text(), /Older messages are summarised/);
    assert.match(d.q('[role="meter"]').getAttribute('aria-valuenow'), /^3[01]$/, 'the meter is read again after compacting (about 3000 of 10000, plus the few messages the server had not counted)');
    assert.doesNotMatch(d.text(), /getting full/);
  });
});

test('nearly full wording is stronger at 95 percent', async () => {
  const w = world({ used: 9700, history: lines(8) });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    assert.match(d.text(), /almost full/);
  });
});

test('a failed compact says so in a fixed sentence, never the server\'s words, and the chat stays usable', async () => {
  const w = world({ used: 8600, history: lines(8), compact: () => sse({ type: 'error', text: 'Error: HTTP 500 /api/chat vllm exploded at core.rs:42' }) });
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await screen(d);
    await d.click(d.byText('button', 'Compact'));
    await d.settle(50);
    await d.click(d.byText('[role="alertdialog"] button', 'Compact'));
    await d.settle(200);
    assert.match(d.text(), /Compacting did not work\. Your chat is unchanged/);
    assert.doesNotMatch(d.text(), /vllm|core\.rs|\/api\/chat|HTTP 500/);
    assert.ok(d.q('textarea[aria-label="Message"]'), 'the composer is still there');
    assert.ok(d.byText('button', 'Compact') && !d.byText('button', 'Compact').disabled, 'Compact can be tried again');
  });
});

test('a failed read leaves the chat usable: a long chat says "not measured yet", a short one shows nothing', async () => {
  const long = world({ history: lines(8), meterStatus: 500 });
  await withDom(server, { hash: '#/chat/c1', handler: long.handler }, async (d) => {
    await screen(d);
    assert.match(d.q('section[aria-label="Chat memory"]').textContent, /not measured yet/);
    assert.doesNotMatch(d.text(), /HTTP 500|\/api\//);
    assert.match(d.text(), /Line 0/);
  });
  const short = world({ meterStatus: 500 });
  await withDom(server, { hash: '#/chat/c1', handler: short.handler }, async (d) => {
    await screen(d);
    assert.equal(d.q('section[aria-label="Chat memory"]'), null);
    assert.match(d.text(), /Line 0/);
  });
});

test('compactionPolicyFor computes T = min(300_000, hardCtx - R) for 32K, 128K, 262K, 1M presets and fallback', async () => {
  const { compactionPolicyFor, meterView } = await server.ssrLoadModule('/src/v2/lib/context-model.ts');
  assert.deepEqual(compactionPolicyFor(32768), { hardCtx: 32768, reserve: 13108, threshold: 19660, target: 9830 });
  assert.deepEqual(compactionPolicyFor(131072), { hardCtx: 131072, reserve: 32768, threshold: 98304, target: 49152 });
  assert.deepEqual(compactionPolicyFor(262144), { hardCtx: 262144, reserve: 32768, threshold: 229376, target: 114688 });
  assert.deepEqual(compactionPolicyFor(1048576), { hardCtx: 1048576, reserve: 125830, threshold: 300000, target: 150000 });
  assert.deepEqual(compactionPolicyFor(0), { hardCtx: 8192, reserve: 3277, threshold: 4915, target: 2457 });
  const view1m = meterView(
    [{ id: 'a', role: 'user', content: 'x' }],
    meter(200000, { limit: 1048576, reserve: 8192, safety: 117638, threshold: 300000 }),
    false,
  );
  assert.equal(view1m.meter.threshold, 300000);
  assert.equal(view1m.meter.limit, 1048576);
});
