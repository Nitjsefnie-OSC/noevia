'use strict';
// The line for the model: a chat turn that has to wait says its place and the wait in words (a `queue` stream event, and the older `waitingForModel` status), a model switch
// says so, the words go when the first token arrives, and a small "AI busy: N waiting" pill shows while turns wait (GET /api/inference/queue). Nothing is invented: no place,
// no line. jsdom through the shared harness with a fetch stub whose chat stream is held open (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Dinners', updatedAt: 1, createdAt: 1 }], createdAt: 1, updatedAt: 1 };

/** A chat stream the test feeds by hand: push(event) writes one server event; the stream stays open until end(). */
function held() {
  const enc = new TextEncoder();
  let ctl;
  const body = new ReadableStream({ start(c) { ctl = c; } });
  return { response: () => new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } }), push: (e) => ctl.enqueue(enc.encode(`data: ${JSON.stringify(e)}\n\n`)), end: () => { try { ctl.close(); } catch { /* already closed */ } } };
}
function world(stream, extra = () => undefined) {
  return (rel, method) => {
    const more = extra(rel, method);
    if (more !== undefined) return more;
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: [], revision: 'r1' };
    if (rel === '/api/chats/c1/history' && method === 'POST') return { ok: true, revision: 'r2' };
    if (rel === '/api/chat') return stream.response();
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
}
async function send(d, text) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
  await d.setValue(d.q('textarea[aria-label="Message"]'), text);
  await d.click(d.q('button[aria-label="Send"]'));
  await d.settle(200);
}
const line = (d) => d.q('[role="status"][data-queue]');
const feed = async (d, s, ev) => { s.push(ev); await d.settle(150); };

test('parseQueueEvent: a place that is a whole number from 1 is a place; anything else is none; the wait is read from etaS or eta_s and never guessed', async () => {
  const { parseQueueEvent } = await server.ssrLoadModule('/src/v2/data/inference-queue.ts');
  assert.deepEqual(parseQueueEvent({ type: 'queue', state: 'queued', position: 2, etaS: 40.4 }), { state: 'queued', position: 2, etaS: 40 });
  assert.deepEqual(parseQueueEvent({ type: 'queue', state: 'swapping', position: 1, eta_s: 38, label: 'ignored' }), { state: 'swapping', position: 1, etaS: 38 });
  assert.deepEqual(parseQueueEvent({ position: 3 }), { state: 'queued', position: 3, etaS: null }, 'no wait given: none shown');
  for (const bad of [null, 'x', {}, { position: 0 }, { position: -1 }, { position: 1.5 }, { position: '2' }, { position: 10001 }, { position: Infinity }]) assert.equal(parseQueueEvent(bad), null, JSON.stringify(bad));
  assert.equal(parseQueueEvent({ position: 1, etaS: -5 }).etaS, null);
  assert.equal(parseQueueEvent({ position: 1, etaS: 1e9 }).etaS, null);
  const { parseQueueSize } = await server.ssrLoadModule('/src/v2/data/inference-queue.ts');
  assert.deepEqual(parseQueueSize({ waiting: 3, running: 1, swapping: true, etaS: 20, updatedAt: 1 }), { waiting: 3, running: 1, swapping: true, etaS: 20 });
  for (const bad of [null, {}, { waiting: -1 }, { waiting: 'x' }, []]) assert.equal(parseQueueSize(bad), null);
});

test('a waiting turn says its place and wait, the place moves, a model switch is said, and the words are gone with the first token', async () => {
  const s = held();
  await withDom(server, { hash: '#/chat/c1', handler: world(s) }, async (d) => {
    await send(d, 'hi');
    assert.equal(line(d), null, 'no queue words before the router says anything');
    await feed(d, s, { type: 'queue', state: 'queued', position: 2, etaS: 40 });
    assert.equal(line(d).textContent, 'One chat is in line before yours. About 40 s.');
    assert.equal(line(d).getAttribute('data-queue'), 'queued');
    await feed(d, s, { type: 'queue', state: 'queued', position: 1, etaS: 18 });
    assert.equal(line(d).textContent, 'You\'re next. About 18 s.');
    await feed(d, s, { type: 'queue', state: 'swapping', position: 1, etaS: 38 });
    assert.equal(line(d).textContent, 'Switching model, about 38 s — #1 in line');
    await feed(d, s, { type: 'queue', state: 'queued', position: 4 });
    assert.equal(line(d).textContent, '3 chats are in line before yours.', 'no wait given: no wait invented');
    await feed(d, s, { type: 'queue', position: 0 });
    assert.equal(line(d).textContent, '3 chats are in line before yours.', 'an event with no place changes nothing');
    await feed(d, s, { type: 'delta', text: 'Hello.' });
    assert.equal(line(d), null, 'the first token ends the waiting words');
    assert.match(d.text(), /Hello\./);
    s.end();
  });
});

test('the older waitingForModel status is worded in the language with its place and the time already waited', async () => {
  const s = held();
  await withDom(server, { hash: '#/chat/c1', handler: world(s) }, async (d) => {
    await send(d, 'hi');
    await feed(d, s, { type: 'status', text: 'Waiting for another chat to finish with the local model…', id: 'waitingForModel', detail: { model: 'Some model', position: 2, waitedSeconds: 12 } });
    const p = d.q('[role="status"]:not([data-ai-busy])');
    assert.match(d.text(), /One chat is in line before yours\. Waited 12 s so far\./);
    await feed(d, s, { type: 'status', text: 'Preparing the answer…', id: 'preparing' });
    assert.match(d.text(), /Preparing the answer…/, 'any other status keeps the server\'s own line');
    assert.doesNotMatch(d.text(), /in line before yours/);
    s.end();
    void p;
  });
});

test('the pill says "AI busy: N waiting" only while someone waits, asks nothing more after a 404, and is not there without the route', async () => {
  const { resetQueueSize } = await server.ssrLoadModule('/src/v2/data/inference-queue.ts');
  const calls = { n: 0, body: { waiting: 2, running: 1, swapping: false, etaS: null, updatedAt: 1 }, status: 200 };
  const handler = (rel) => {
    if (rel.split('?')[0] !== '/api/inference/queue') return undefined;
    calls.n++;
    return calls.status === 200 ? json(calls.body) : json({ error: 'not found' }, calls.status);
  };
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    resetQueueSize();
    const { AiBusyPill } = await d.ssr('/src/v2/components/AiBusyPill.tsx');
    await d.mount(d.React.createElement(AiBusyPill));
    await d.waitFor(() => d.q('[data-ai-busy]'), { what: 'the pill' });
    assert.equal(d.q('[data-ai-busy]').textContent, 'AI busy: 2 waiting');
    assert.match(d.q('[data-ai-busy]').getAttribute('aria-label'), /AI is busy: 2 waiting/);
    assert.equal(d.q('[data-ai-busy]').getAttribute('role'), 'status');
    assert.ok(!/\d+\s?%/.test(d.q('[data-ai-busy]').textContent), 'words and numbers, not colour');
    resetQueueSize();
  });
  await withDom(server, { hash: '#/chat', handler: (rel) => { calls.n = 0; calls.status = 404; return handler(rel); } }, async (d) => {
    resetQueueSize();
    const { AiBusyPill } = await d.ssr('/src/v2/components/AiBusyPill.tsx');
    await d.mount(d.React.createElement(AiBusyPill));
    await d.settle(300);
    assert.equal(d.q('[data-ai-busy]'), null, 'no route: no pill');
    assert.equal(d.q('[role="alert"]'), null, 'and no error');
    const first = calls.n;
    d.w.dispatchEvent(new d.w.Event('focus'));
    await d.settle(150);
    assert.equal(calls.n, first, 'a 404 ends the asking for the life of the page');
    resetQueueSize();
  });
  calls.status = 200; calls.body = { waiting: 0, running: 1, swapping: false, etaS: null, updatedAt: 1 };
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    resetQueueSize();
    const { AiBusyPill } = await d.ssr('/src/v2/components/AiBusyPill.tsx');
    await d.mount(d.React.createElement(AiBusyPill));
    await d.settle(300);
    assert.equal(d.q('[data-ai-busy]'), null, 'nobody waiting: nothing drawn');
    resetQueueSize();
  });
});

test('the line writes no model names, respects reduced motion, and the German words exist', async () => {
  const read = (...p) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', ...p), 'utf8');
  for (const f of [['data', 'inference-queue.ts'], ['lib', 'queue-words.ts'], ['components', 'AiBusyPill.tsx']]) {
    assert.doesNotMatch(read(...f), /\b(?:qwen|llama|gemma|mistral|deepseek|nemotron)\b/i, `${f.join('/')} names no model`);
  }
  assert.match(read('surfaces', 'Chat.tsx'), /data-queue=\{m\.queue \? m\.queue\.state : undefined\}[^>]*motion-safe:animate-pulse/s);
  const { queueLine } = await server.ssrLoadModule('/src/v2/lib/queue-words.ts');
  const { translate, whenReady } = await server.ssrLoadModule('/src/v2/i18n/registry.ts');
  await whenReady('de-DE', 30000);
  const de = (key, params) => translate('de-DE', key, params);
  assert.match(queueLine(de, { state: 'queued', position: 2, etaS: 40 }), /^Ein Chat ist noch vor deinem dran\. Etwa 40 s\.$/);
  assert.match(queueLine(de, { state: 'swapping', position: 1, etaS: null }), /Modell wird gewechselt/);
});

const wait = (d, id) => d.q(`[role="status"][data-wait="${id}"]`);
const LOADING = (more = {}) => ({ type: 'status', id: 'loadingModel', text: 'Loading the selected model synth-chat-27B-Q4_K_M and checking its context allocation…', detail: { model: 'synth-chat-27B-Q4_K_M', ...more } });

test('a model that has to be loaded says so: the old place in line goes, then the load, then that it is reading, then the reply', async () => {
  const s = held();
  await withDom(server, { hash: '#/chat/c1', handler: world(s) }, async (d) => {
    await send(d, 'hi');
    await feed(d, s, { type: 'queue', state: 'swapping', position: 1, etaS: 8 });
    assert.equal(line(d).textContent, 'Switching model, about 8 s — #1 in line');
    await feed(d, s, LOADING({ expectedSeconds: 38 }));
    assert.equal(line(d), null, 'the turn has left the line');
    assert.equal(wait(d, 'loadingModel').textContent, 'Just waking up. About 38 s, then I\'m all yours.');
    await feed(d, s, LOADING());
    assert.equal(wait(d, 'loadingModel').textContent, 'Just waking up. The first answer takes a little longer.', 'no wait measured: none invented');
    await feed(d, s, { type: 'status', id: 'waitingEngine', text: 'Waiting for the engine…', detail: { model: 'synth-chat-27B-Q4_K_M' } });
    assert.equal(wait(d, 'waitingEngine').textContent, 'The engine is busy with another request. Yours goes through as soon as it is free.');
    await feed(d, s, { type: 'status', id: 'modelReady', text: 'The model is ready and is reading your message…' });
    assert.equal(wait(d, 'modelReady').textContent, 'The model is ready and is reading your message…');
    await feed(d, s, { type: 'delta', text: 'Hello.' });
    assert.ok(!d.q('[data-wait]'));
    assert.match(d.text(), /Hello\./);
    s.end();
  });
});

test('once the model has the message, the place in line is gone also without a load', async () => {
  const s = held();
  await withDom(server, { hash: '#/chat/c1', handler: world(s) }, async (d) => {
    await send(d, 'hi');
    await feed(d, s, { type: 'queue', state: 'queued', position: 1, etaS: 18 });
    assert.ok(line(d));
    await feed(d, s, { type: 'queue', state: 'prefill', position: 0, etaS: null });
    assert.equal(line(d), null);
    assert.match(d.text(), /One moment…/);
    s.end();
  });
});
