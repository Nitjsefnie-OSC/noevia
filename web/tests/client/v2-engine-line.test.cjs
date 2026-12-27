'use strict';
// A53, second part: what the engine does for a running answer, from `engine` events (made up here, in the agreed shape). The rule behind every
// test: no number, state or reason without its field; what did not come is left out.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server; let m; let en;
test.before(async () => { server = await startServer(); m = await server.ssrLoadModule('/src/v2/lib/engine-line.ts'); en = (await server.ssrLoadModule('/src/v2/i18n/chat/en-GB.ts')).EN_GB_CHAT; });
test.after(async () => { await server.close(); });

const T0 = 1_800_000_000_000;
const st = (state, more = {}, s = 0) => ({ type: 'engine', v: 1, call: 1, at: T0 + s * 1000, since: T0, state, final: false, wait: null, read: null, write: null, slowedBy: null, end: null, ...more });
const wait = (behind, leftS = null) => st('waiting', { wait: { position: 1, behind, leftS } });
const read = (more = {}, s = 0) => st('reading', { read: { total: 180960, kept: 0, done: 2000, pct: 1, tokPerS: 512, leftS: 350, anew: 'all', why: 'unknown', ...more } }, s);
const view = (...evs) => evs.reduce((v, e) => m.nextEngine(v, e, false), undefined);
const fill = (s) => en[`chat.engine.${s.text}`].replace(/\{(\w+)\}/g, (_, k) => (k === 'pct' ? `${s.n[k]}%` : s.n[k]));
const text = (v, ctx = {}) => { const s = m.engineSays(v, { firstMessage: false, ...ctx }); return s && [s.first, ...s.rest].map(fill).join(' '); };

test('waiting: behind what, and a time only when one came', () => {
  assert.equal(text(view(wait('chat', 62))), 'Another chat is first. About a minute.');
  assert.equal(text(view(wait('chat'))), 'Another chat is first.');
  assert.equal(text(view(wait('background', 30))), 'Something in the background is first. About half a minute.');
  assert.equal(text(view(wait('hold', 500))), 'Someone is working on the engine. Your message waits here.');
  assert.equal(text(view(wait('room'))), 'Another chat needs the room. I’ll start yours as soon as I can.');
  for (const v of [wait('new_kind'), st('waiting'), wait(null)]) assert.equal(text(view(v)), 'Waiting for my turn.');
  // The gate's word for a request that has just arrived: place 0, nothing before it. It is in no line, so nothing is said about one.
  const arrived = view(st('waiting', { wait: { position: 0, behind: null, leftS: null } }));
  assert.equal(text(arrived), null); assert.equal(m.engineFirst(arrived), false);
  assert.equal(text(view(wait('model', 31))), 'Just waking up. About half a minute.');
  assert.equal(text(view(st('loading'))), 'Just waking up.');
});

test('reading: the reason is said only when the engine gave it, and never guessed', () => {
  assert.equal(text(view(read({ why: 'slept' }))), 'I was asleep, so I’m reading our whole chat again. About 6 minutes. Please keep this page open.');
  assert.equal(text(view(read({ why: 'pushed_out' }))), 'Our chat had to make room, so I’m reading all of it again. About 6 minutes. Please keep this page open.');
  for (const why of ['unknown', 'no_match', 'something_new', null]) assert.equal(text(view(read({ why }))), 'I’m reading our whole chat again. About 6 minutes. Please keep this page open.', String(why));
  assert.equal(text(view(read({ why: 'no_match' })), { firstMessage: true }), 'Reading what you sent. About 6 minutes. Please keep this page open.');
  assert.equal(text(view(read({ anew: 'partly', leftS: 60 }))), 'Catching up on our chat. About a minute.');
  assert.equal(text(view(read({ leftS: 20 }))), 'Catching up on our chat. About half a minute.', 'a short one needs no story');
  assert.equal(text(view(read({ leftS: null, pct: null }))), 'I’m reading our whole chat again.');
  assert.equal(text(view(st('reading'))), 'Reading what you sent.', 'no numbers, no claim about the chat');
  assert.equal(m.engineFirst(view(st('reading'))), false, 'and the steps say more than that');
  assert.equal(m.engineFirst(view(read())), true);
  assert.equal(text(m.nextEngine(undefined, read(), true)), 'I’m reading our whole chat again. About 6 minutes.', 'the server goes on without the page');
  assert.ok(!Object.values(en).some((s) => /coffee/i.test(s)), 'not promised before it was tried on a locked phone');
});

test('percent in fives, minutes whole; within one reading neither goes the wrong way', () => {
  let v = view(read({ pct: 1 }), read({ pct: 47, leftS: 185 }, 160));
  assert.equal(text(v), 'I’m reading our whole chat again. 45%, about 3 minutes to go.');
  v = m.nextEngine(v, read({ pct: 44, leftS: 260 }, 170), false);
  assert.equal(text(v), 'I’m reading our whole chat again. 45%, about 3 minutes to go.');
  v = m.nextEngine(v, read({ pct: 93, leftS: 20 }, 330), false);
  assert.equal(text(v), 'I’m reading our whole chat again. 90%, almost there.');
  assert.equal(text(m.nextEngine(v, { ...read({ pct: 2, leftS: 300 }), call: 2, since: T0 + 9 }, true)), 'I’m reading our whole chat again. About 5 minutes.', 'another reading starts over');
});

test('writing, tools, shortening, slower, starting over, and states nobody knows', () => {
  assert.equal(text(view(st('writing', { write: { tokens: 5, tokPerS: 40, thinking: true } }))), 'Thinking it over.');
  assert.equal(text(view(st('writing', { write: { tokens: 5, tokPerS: 40, thinking: false } }))), null);
  // As the server passes the gate's words on: a part with nothing in it, or without the field, says nothing new.
  assert.equal(text(view(st('writing', { write: { thinking: true } }), st('writing', { write: { tokens: 9 } }))), 'Thinking it over.');
  assert.equal(text(view(st('writing', { write: { thinking: false } }), st('writing', { write: {} }))), null);
  assert.equal(text(view(st('writing', { write: {} }))), null);
  assert.equal(text(view(st('reading', { read: {} }))), 'Reading what you sent.');
  assert.equal(m.engineFirst(view(st('reading', { read: { total: null, pct: null } }))), false);
  assert.equal(text(view(st('writing', { slowedBy: { kind: 'reading' }, write: { thinking: true } }))), 'Thinking it over. A bit slower right now, something else is running too.');
  assert.equal(text(view(st('tool'))), 'Getting something for the answer.');
  assert.equal(text(view(st('shortening'))), 'Making our long chat shorter. Everything you wrote stays.');
  for (const s of ['polishing', 'working']) assert.equal(text(view(st(s))), 'Working on it.');
  for (const s of ['asking', 'done', 'stopped', 'failed']) assert.equal(text(view(st(s))), null);
  const again = view(st('between', { end: { why: 'made_room', retry: true } }), read({ anew: 'no', leftS: 20 }));
  assert.equal(text(again), 'That broke off. I’m starting the answer again. About half a minute.');
  assert.equal(text(m.nextEngine(again, st('writing', { write: { thinking: true } }), false)), 'Thinking it over.');
  assert.equal(text(view(st('between', { end: { why: 'finished' } }), read({ anew: 'no', leftS: 20 }))), 'Catching up on our chat. About half a minute.');
});

test('junk and other versions change nothing; both ways of packing the event are read', () => {
  const v = view(wait('chat'));
  for (const bad of [null, 'x', {}, { v: 2, state: 'reading' }, { state: 7 }, { state: '<b>' }, []]) assert.equal(m.nextEngine(v, bad, false), v);
  assert.equal(m.parseEngine({ type: 'engine', status: { v: 1, state: 'loading' } }).state, 'loading');
  const s = m.parseEngine(st('reading', { read: { total: -1, kept: 'x', pct: 140, leftS: Infinity, why: '<b>x', anew: 3 } }));
  assert.deepEqual(s.read, { total: null, kept: null, done: null, pct: null, tokPerS: null, leftS: null, anew: null, why: null });
});

test('the opened numbers: a row only where its number came', () => {
  const rows = (v) => Object.fromEntries(m.engineNumbers(v).map((r) => [r.row, r.value.n ?? r.value.why ?? r.value.kind]));
  assert.deepEqual(rows(view(read({ pct: 47, why: 'slept' }, 185))), { kept: 'nothing', toRead: 180960, readSoFar: 45, speed: 512, why: 'slept', time: 185 });
  assert.deepEqual(rows(view(read({ kept: 20000, tokPerS: null, pct: null, why: 'unknown' }))), { kept: 20000, toRead: 160960 });
  assert.deepEqual(rows(view(st('reading', {}, 9))), {}, 'a time alone is no reason to open');
  assert.deepEqual(rows(view(read({ anew: 'no', why: 'slept', kept: null, total: 5 }))).why, undefined);
  assert.deepEqual(rows(view(st('loading', {}, 9))), {});
  assert.deepEqual(rows(view(st('waiting', { wait: { position: 3, behind: 'chat', leftS: 62 } }, 9))), {}, 'the place is in the line itself, so not here once more');
});

const inLine = (position, etaS = null, state = 'queued') => ({ state, position, etaS });
const own = (position, leftS = null) => st('waiting', { wait: { position, behind: null, leftS } });

test('the place in line from either event: with both, with one, and when the engine’s feed ends in the middle', () => {
  // Further back than next: the place is said. Next in line needs no number.
  assert.equal(text(view(st('waiting', { wait: { position: 3, behind: 'chat', leftS: 62 } }))), 'Another chat is first. I’m number 3 in line. About a minute.');
  assert.equal(text(view(own(2))), 'Waiting for my turn. I’m number 2 in line.');
  assert.equal(text(view(own(1))), 'Waiting for my turn.');
  // Both for the same wait, in either order: the same words, once.
  const both = 'Waiting for my turn. I’m number 3 in line. About a minute.';
  assert.equal(text(m.withQueue(view(own(3, 62)), inLine(3, 62), T0)), both);
  assert.equal(text(m.nextEngine(m.withQueue(view(own(3, 62)), inLine(3, 62), T0), own(3, 62), false)), both);
  // The feed ends after "number 3"; from then on only `queue` comes: the place goes on, and what was known about this wait stays.
  let v = view(st('waiting', { wait: { position: 3, behind: 'chat', leftS: 200 } }));
  const said = m.engineSays(v, { firstMessage: false }).code;
  v = m.withQueue(v, inLine(2, 100), T0 + 5000);
  assert.equal(text(v), 'Another chat is first. I’m number 2 in line. About 2 minutes.');
  assert.equal(m.engineSays(v, { firstMessage: false }).code, said, 'the same wait is not announced again');
  v = m.withQueue(v, inLine(1, 30, 'swapping'), T0 + 6000);
  assert.equal(text(v), 'Just waking up. About half a minute.');
  v = m.withQueue(v, null, T0 + 7000);
  assert.equal(text(v), 'Working on it.', 'out of the line: no place, and nothing claimed about what it does');
  // A later call has to wait again, with only `queue`: nothing of the state before it is carried over.
  v = m.withQueue(view(read({ why: 'slept' })), inLine(4, null), T0 + 9000);
  assert.equal(text(v), 'Waiting for my turn. I’m number 4 in line.');
  assert.equal(v.status.since, T0 + 9000, 'and its time starts with it');
  assert.equal(text(m.withQueue(view(st('loading', { wait: { position: null, behind: 'model', leftS: 31 } })), inLine(2), T0 + 1)), 'Waiting for my turn. I’m number 2 in line.', 'waking up is no reason for a new wait');
  assert.equal(m.withQueue(view(read()), null).status.state, 'reading', 'leaving a line it was not in changes nothing');
  assert.equal(m.withQueue(undefined, inLine(2)), undefined, 'without engine events the plain line for the place stays');
  // The feed comes back, or was there first: the engine’s own word takes over again.
  assert.equal(text(m.nextEngine(m.withQueue(view(own(3)), inLine(2), T0), read({ why: 'slept' }), false)), text(view(read({ why: 'slept' }))));
});

test('how it ended: what happened, one button where it can help, and "still here" only when it is saved', () => {
  const end = (why, ctx = {}, retry = true) => { const s = m.engineEnd(m.endedEngine(view(st('failed', { end: { why, retry } }))), { failed: true, saved: true, canShorten: false, ...ctx }); return s && [[s.first, ...s.rest].map(fill).join(' '), s.action ?? null]; };
  assert.deepEqual(end('engine_restarted'), ['The engine restarted in the middle. Your message is still here.', 'retry']);
  assert.deepEqual(end('engine_error', { saved: false }), ['Something in the engine broke.', 'retry']);
  assert.deepEqual(end('engine_error', {}, false), ['Something in the engine broke. Your message is still here.', null]);
  assert.deepEqual(end('queue_full'), ['Too many chats are waiting right now. Try again in a few minutes.', 'retry']);
  assert.deepEqual(end('held'), ['Someone is working on the engine. Your message is still here.', 'retry']);
  assert.deepEqual(end('too_long', { canShorten: true }, false), ['Our chat has grown too long for me to read at once. Shorten it, and I’ll answer. Everything you wrote stays.', 'shorten']);
  assert.deepEqual(end('too_long', {}, false), ['Our chat has grown too long for me to read at once. Your message is still here.', null]);
  assert.deepEqual(end('length', { failed: false }), ['That’s as long as one answer can get.', 'goOn']);
  for (const why of ['finished', 'client_left', 'stopped', 'made_room', 'new_reason']) assert.equal(end(why), null, why);
  assert.equal(end('engine_error', { failed: false }), null, 'an answer that did arrive has not failed');
});

test('every language has the sentences, with the same places for numbers', async () => {
  const names = { 'de-DE': 'DE_DE', 'es-ES': 'ES_ES', 'fr-FR': 'FR_FR', 'it-IT': 'IT_IT', 'nb-NO': 'NB_NO', 'nl-NL': 'NL_NL', 'pt-BR': 'PT_BR', 'sv-SE': 'SV_SE' };
  const keys = Object.keys(en).filter((k) => k.startsWith('chat.engine.'));
  assert.ok(keys.length > 50);
  for (const [loc, id] of Object.entries(names)) {
    const cat = (await server.ssrLoadModule(`/src/v2/i18n/chat/${loc}.ts`))[`${id}_CHAT`];
    for (const k of keys) assert.deepEqual((cat[k].match(/\{\w+\}/g) || []).sort(), (en[k].match(/\{\w+\}/g) || []).sort(), `${loc} ${k}`);
  }
});

// ── In the chat ──

// Each world is its own chat: a reply still running in one must not reach the next test.
let chatCount = 0;
const turns = (n) => Array.from({ length: n }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: `m${i}` }));
function world({ saved = [], running = null, answers = [] } = {}) {
  let out; const enc = new TextEncoder(); const id = `balcony${++chatCount}`;
  const w = { hash: `#/chat/${id}`, chats: [], compacts: 0, compactFails: false,
    push: (...evs) => { for (const e of evs) out.enqueue(enc.encode(`data: ${JSON.stringify(e)}\n\n`)); }, close: () => out.close() };
  const sse = (evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
  w.handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: {} };
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id, title: 'Balcony', updatedAt: 1, createdAt: 1 }] };
    if (/\/history$/.test(rel)) return method === 'GET' ? { history: saved, revision: 'r1' } : { ok: true, revision: 'r2' };
    if (rel === '/api/chat/running') return typeof running === 'function' ? running() : { running: false };
    if (rel === '/api/chat') {
      const b = typeof body === 'string' ? JSON.parse(body) : body;
      if (b.compactOnly) { w.compacts += 1; return w.compactFails ? sse([{ type: 'error', text: 'no' }]) : sse([{ type: 'done', model: 'm' }]); }
      w.chats.push(b.message);
      if (answers.length) return sse(answers.shift());
      return new Response(new ReadableStream({ start(c) { out = c; } }), { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context')) return json({}, 404);
    return undefined;
  };
  return w;
}
async function mount(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const h = d.React.createElement;
  await d.mount(h(TooltipProvider, null, h(WorkspaceProvider, null, h(ChatSurface))));
  await d.settle(250);
}
async function send(d) {
  await d.setValue(d.q('textarea[aria-label="Message"]'), 'And in winter?');
  await d.click(d.q('button[aria-label="Send"]'));
  await d.settle(200);
}
const line = (d) => d.q('[data-engine-line]');

test('nothing for two seconds, then one line in place of every other wait; it goes when the words come', async () => {
  const w = world({ saved: turns(2) });
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d); await send(d);
    w.push({ type: 'detach', kept: false }, { type: 'status', id: 'loadingModel', text: 'Loading' }, wait('chat', 62));
    await d.settle(400);
    assert.equal(line(d), null, 'quiet at first');
    assert.equal(d.q('[data-wait]'), null, 'and the older wait line is not shown beside it');
    await d.waitFor(() => line(d), { timeout: 4000, what: 'the line' });
    assert.match(line(d).textContent, /^Another chat is first\.About a minute\./);
    assert.equal(line(d).querySelector('[data-engine-said]').textContent, 'Another chat is first. About a minute.');
    w.push(read({ why: 'slept' }));
    await d.waitFor(() => /I was asleep/.test(line(d)?.textContent ?? ''), { what: 'the reading state' });
    await d.click(line(d).querySelector('button'));
    assert.match(line(d).querySelector('dl').textContent, /Kept from beforenothingTo read180,960 tokens.*Why againI was asleep, the copy was gone/);
    w.push({ type: 'tool', index: 0, name: 'tavily_search', args: '{"query":"ferns"}' }, st('tool'));
    await d.waitFor(() => !line(d) && d.q('[data-live-steps]'), { what: 'the step in its place' });
    w.push(read({ why: 'slept' }));
    await d.waitFor(() => line(d) && !d.q('[data-live-steps]'), { what: 'the engine goes first again, and never two lines' });
    w.push(st('writing', { write: { thinking: false } }), { type: 'delta', text: 'Every two weeks.' });
    await d.waitFor(() => d.text().includes('Every two weeks.'));
    assert.equal(line(d), null);
    w.push(st('done', { final: true, end: { why: 'finished' } }), { type: 'done', model: 'm' }); w.close();
    await d.settle(200);
    assert.equal(d.q('[data-engine-end]'), null);
  });
});

test('the place in line in the chat: only `queue`, both, and the feed ending in the middle; always one line', async () => {
  const queue = (position, etaS = 62, state = 'queued') => ({ type: 'queue', state, position, etaS });
  const lines = (d) => d.qa('[data-engine-line], [data-queue], [data-wait]').length;
  // Today's server: only `queue`.
  const one = world({ saved: turns(2) });
  await withDom(server, { hash: one.hash, handler: one.handler }, async (d) => {
    await mount(d); await send(d);
    one.push(queue(3));
    await d.waitFor(() => /2 chats are in line before yours/.test(d.q('[data-queue]')?.textContent ?? ''), { what: 'the plain line' });
    assert.equal(line(d), null); assert.equal(lines(d), 1);
  });
  // Both, `queue` first, as a server does that reads the place itself; then the feed ends and only `queue` goes on.
  const w = world({ saved: turns(2) });
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d); await send(d);
    w.push(queue(3), own(3, 62));
    await d.waitFor(() => /number 3 in line/.test(line(d)?.textContent ?? ''), { timeout: 4000, what: 'the engine line with the place' });
    assert.equal(lines(d), 1, 'one line, not two');
    w.push(queue(3));
    await d.settle(100); assert.equal(lines(d), 1);
    w.push(st('waiting', { wait: { position: 3, behind: 'chat', leftS: 62 } }));
    await d.waitFor(() => /Another chat is first/.test(line(d)?.textContent ?? ''));
    const heard = line(d).querySelector('[data-engine-said]').textContent;
    w.push(queue(2));
    await d.waitFor(() => /number 2 in line/.test(line(d)?.textContent ?? ''), { what: 'the place from `queue` after the feed' });
    assert.equal(lines(d), 1);
    assert.equal(line(d).querySelector('[data-engine-said]').textContent, heard, 'a screen reader does not hear the same wait again');
    w.push({ type: 'queue', state: 'prefill', position: 0 });
    await d.waitFor(() => !/in line/.test(line(d)?.textContent ?? ''), { what: 'the place gone with the line' });
    w.push({ type: 'delta', text: 'Every two weeks.' });
    await d.waitFor(() => d.text().includes('Every two weeks.') && lines(d) === 0, { what: 'the answer alone' });
  });
});

test('"Shorten it": shortens, sends the same message again, and is not offered a second time', async () => {
  const tooLong = [st('failed', { final: true, end: { why: 'too_long', retry: false } }), { type: 'error', text: 'raw words of the server' }];
  const w = world({ saved: turns(8), answers: [tooLong, tooLong] });
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d); await send(d);
    const card = await d.waitFor(() => d.q('[data-engine-end="too-long"]'), { what: 'how it ended' });
    assert.ok(!d.text().includes('raw words of the server'), 'one explanation, not two');
    assert.equal(card.querySelector('button').textContent, 'Shorten it');
    await d.click(card.querySelector('button'));
    await d.waitFor(() => w.chats.length === 2, { what: 'the message sent again' });
    assert.equal(w.compacts, 1);
    assert.deepEqual(w.chats, ['And in winter?', 'And in winter?']);
    await d.waitFor(() => d.q('[data-engine-end="too-long"]') && !d.q('[data-engine-end] button'), { what: 'no second try' });
  });
});

test('no "Shorten it" where it cannot help: a short chat, the message alone too long, or shortening that failed', async () => {
  const tooLong = () => [st('failed', { final: true, end: { why: 'too_long', retry: false } }), { type: 'error', text: 'x' }];
  const short = world({ answers: [tooLong()] });
  await withDom(server, { hash: short.hash, handler: short.handler }, async (d) => {
    await mount(d); await send(d);
    await d.waitFor(() => d.q('[data-engine-end]'));
    assert.equal(d.q('[data-engine-end] button'), null);
  });
  const alone = world({ saved: turns(8), answers: [[st('failed', { end: { why: 'too_long' } }), { type: 'error', code: 'message_too_long', text: 'This message is too long.' }]] });
  await withDom(server, { hash: alone.hash, handler: alone.handler }, async (d) => {
    await mount(d); await send(d);
    await d.waitFor(() => d.text().includes('This message is too long.'));
    assert.equal(d.q('[data-engine-end]'), null);
  });
  const fails = world({ saved: turns(8), answers: [tooLong()] }); fails.compactFails = true;
  await withDom(server, { hash: fails.hash, handler: fails.handler }, async (d) => {
    await mount(d); await send(d);
    await d.click((await d.waitFor(() => d.q('[data-engine-end] button'))));
    await d.waitFor(() => fails.compacts === 1 && !d.q('[data-engine-end] button'));
    assert.equal(fails.chats.length, 1, 'nothing is sent when it was not shortened');
  });
});

test('"Your message is still here" only when the server really has it', async () => {
  for (const [saves, words] of [[true, /^Something in the engine broke\.Your message is still here\.Try again$/], [false, /^Something in the engine broke\.Try again$/]]) {
    const w = world({ saved: turns(2), answers: [[st('failed', { final: true, end: { why: 'engine_error', retry: true } }), { type: 'error', text: 'x' }]] });
    const handler = (rel, method, body) => (!saves && /\/history$/.test(rel) && method === 'POST' ? json({ error: 'no' }, 500) : w.handler(rel, method, body));
    await withDom(server, { hash: w.hash, handler }, async (d) => {
      await mount(d); await send(d);
      await d.waitFor(() => d.q('[data-engine-end="broke"]'), { what: 'how it ended' });
      await d.settle(300);
      assert.match(d.q('[data-engine-end]').textContent, words);
    });
  }
});

test('coming back to a running answer: its state now, from the server, and gone when it no longer runs', async () => {
  let now = { running: true, engine: read({ why: 'slept', pct: 47, leftS: 185 }, 160) };
  const w = world({ saved: [{ role: 'user', content: 'And in winter?' }], running: () => now });
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d);
    await d.waitFor(() => /45%, about 3 minutes to go\./.test(line(d)?.textContent ?? ''), { what: 'the state after coming back' });
    assert.ok(!line(d).textContent.includes('keep this page open'));
    now = { running: true };
    await d.settle(1800);
    assert.ok(line(d), 'an answer without the state keeps the last one');
    now = { running: false };
    await d.waitFor(() => !line(d), { timeout: 5000, what: 'no state for an answer that is not running' });
  });
});
