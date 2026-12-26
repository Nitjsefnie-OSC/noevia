'use strict';
// The Diary as a conversation (diary-talk.cjs through the real chat handler): words first, then the answer, then the note.
// The Diary service is a made-up one that behaves like services/diary (tests/test_words_first.py holds the real one). Made-up days only.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createDiaryTalk } = require('./diary-talk.cjs');
const { diaryUse } = require('./diary-scope.cjs');
const { rows, published } = require('../tests/server/diary-records.cjs');

process.env.NOEVIA_DIARY_TALK = '1';
const DAY = '2030-05-04';
const ID = (n) => `0000000${n}-0000-4000-8000-000000000000`;
const ANSWER = 'You forgot to eat because the work had you. What was it about?';
const NOTE = 'The companion noticed that the work had carried you past your hunger.';
const later = () => new Promise((r) => { setImmediate(r); });
const until = async (ok) => { for (let i = 0; i < 400; i++) { if (ok()) return; await new Promise((r) => { setTimeout(r, 5); }); } assert.fail('waited too long'); };
const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

/** A made-up Diary service: a file per day, words once per id, an answer that can be held, a note. */
function service() {
  const s = { calls: [], file: [], answer: ANSWER, note: NOTE, words: null, held: null, old: false, summary: null, cut: false };
  s.fetch = async (url, init = {}) => {
    const at = new URL(String(url)); assert.equal(at.host, 'diary.invalid', 'nothing but the Diary service is spoken to');
    const route = at.pathname; const body = init.body ? JSON.parse(init.body) : null;
    s.calls.push([route, body]);
    if (route === '/api/health') return json({ ok: true, ...(s.old ? {} : { words_first: 1 }) });
    if (s.old) return json({ detail: 'Not Found' }, 404);
    if (route === '/api/entries/words') {
      if (s.words) return s.words(body);
      if (!s.file.some((e) => e.xid === body.id)) s.file.push({ xid: body.id, me: body.text, note: '', day: body.entryDay, time: body.entryTime });
      return json({ ok: true, xid: body.id, day: body.entryDay, queued: false, hash: 'h1' });
    }
    if (route === '/api/entries/answer') {
      assert.ok(s.file.some((e) => e.xid === body.id), 'the words are in the file before the model is asked');
      if (typeof s.answer === 'function') return s.answer(body, init);
      const say = [{ type: 'status', text: 'Opening diary context…' }, { type: 'status', text: 'Generating companion response…' }, ...s.answer.match(/.{1,9}/gs).map((text) => ({ type: 'delta', text }))];
      const end = [{ type: 'answer', text: s.answer }, { type: 'diary', reply: s.answer, truncated: s.cut }, { type: 'done' }];
      return new Response(new ReadableStream({ async start(c) {
        const put = (e) => c.enqueue(new TextEncoder().encode(`data: ${JSON.stringify(e)}\n\n`));
        init.signal?.addEventListener('abort', () => { s.ended = true; try { c.error(init.signal.reason); } catch { /* over */ } });
        say.forEach(put); if (s.held) await s.held; try { end.forEach(put); c.close(); } catch { /* aborted */ }
      } }), { headers: { 'Content-Type': 'text/event-stream' } });
    }
    if (route === '/api/entries/summary') {
      if (s.summary) return s.summary(body);
      const entry = s.file.find((e) => e.xid === body.id);
      if (!entry) return json({ code: 'entryGone' }, 410);
      entry.note ||= s.note;
      return json({ ok: true, xid: body.id, text: entry.note, hash: 'h2', edited: false });
    }
    throw new Error(`the old address must not be used: ${route}`);
  };
  s.asked = (route) => s.calls.filter(([r]) => r === `/api/entries/${route}`).length;
  return s;
}

function app(t, { svc = service(), dir, authn = { user: { id: 'user-a', role: 'member' }, session: { id: 's' }, legacy: false }, diaryOn = true } = {}) {
  const own = dir || fs.mkdtempSync(path.join(os.tmpdir(), 'diary-talk-'));
  if (!dir) t.after(() => fs.rmSync(own, { recursive: true, force: true }));
  const never = (name) => () => { throw new Error(`${name} must not be used for the Diary`); };
  const { handleChat } = createChatHandler({
    fetch: svc.fetch, fs, path, crypto: require('node:crypto'), DIARY_BASE: 'http://diary.invalid', diaryHeaders: () => ({}), diaryStorageRetry: (send) => send(false),
    currentWorkspace: () => ({ userId: 'user-a', dir: own }), requestScope: { getStore: () => ({ authn }) }, authService: { diaryEnabled: () => diaryOn, audit() {} },
    modelManager: { listModels: async () => ({ ok: true, body: { data: [{ id: 'made-up' }] } }) }, diaryExtras: require('./diary-extras.cjs'),
    json: (res, status, body) => { res.refused = { status, body }; res.end(); },
    getProvider: never('getProvider'), getProject: never('getProject'), autoRoles: never('autoRoles'), resolveTools: never('resolveTools'), classifyFastOrSmart: never('classifyFastOrSmart'),
    createToolExchange() {}, reasoningEffort: {}, toolPolicy: { mode: () => 'allow' }, isWriteTool: () => false, visionDescriptions: new Map(), DEFAULT_TOOLBOXES: [], routingModes: {}, rag: {}, prefill: {},
  });
  const send = (body, req = {}) => {
    const res = new EventEmitter(); res.setMaxListeners(50);
    Object.assign(res, { events: [], destroyed: false, writableEnded: false, writeHead(status) { res.status = status; },
      write(line) { if (line.startsWith('data: ')) res.events.push(JSON.parse(line.slice(6))); return true; }, end() { if (!res.writableEnded) { res.writableEnded = true; res.emit('finish'); } } });
    res.over = handleChat(req, res, { spaceId: 'diary', save: 'words-first', exchangeId: ID(1), entryDay: DAY, entryTime: `${DAY}T09:41:07-05:00`, message: 'I worked all day, but I forgot to eat.', ...body }, authn).then(() => res);
    res.leave = () => { res.destroyed = true; res.emit('close'); };
    return res;
  };
  return { svc, dir: own, send, ask: (body, req) => send(body, req).over, row: (n = 1) => rows({ dir: own }, DAY).find((r) => r.id === ID(n)) };
}
const shape = (res) => res.events.filter((e) => !['status', 'delta'].includes(e.type)).map((e) => [e.type, e.part || e.code].filter(Boolean).join(':'));

test('words, answer, note: in this order, all of it told and kept', async (t) => {
  const a = app(t);
  const r = await a.ask({ message: '  exactly this  \n' });
  assert.deepEqual(shape(r), ['saved:words', 'answered', 'saved:summary', 'done']);
  assert.equal(r.events.filter((e) => e.type === 'delta').map((e) => e.text).join(''), ANSWER);
  assert.equal(r.events.findIndex((e) => e.part === 'words') < r.events.findIndex((e) => e.type === 'delta'), true);
  assert.deepEqual(a.svc.file, [{ xid: ID(1), me: '  exactly this  \n', note: NOTE, day: DAY, time: `${DAY}T09:41:07-05:00` }]);
  assert.deepEqual([a.row().state, a.row().content, a.row().summary, a.row().answer], ['complete', ANSWER, { state: 'saved', text: NOTE, edited: false }, { state: 'complete', by: 'companion', shortened: false }]);
  assert.deepEqual([...published({ dir: a.dir })], [], 'nothing is called running any more');
});

test('words that are not kept: the model is not asked, the record has them, and the same id tries again', async (t) => {
  const a = app(t);
  for (const [answer, code] of [[() => json({ code: 'storageAway' }, 503), 'storageAway'], [() => json({}, 424), 'storageLogin'], [() => { throw new Error('no connection'); }, 'storageAway'], [() => json({ ok: true, xid: 'another' }), 'storageAway']]) {
    a.svc.words = answer;
    const r = await a.ask();
    assert.deepEqual(shape(r), [`words_failed:${code}`, 'done']);
    assert.deepEqual([a.svc.asked('answer'), a.row().state, a.row().words.state, a.row().message], [0, 'failed', 'failed', 'I worked all day, but I forgot to eat.']);
  }
  a.svc.words = null;
  assert.deepEqual(shape(await a.ask()), ['saved:words', 'answered', 'saved:summary', 'done']);
});

test('words the storage takes later are said to wait, and the talk goes on', async (t) => {
  const a = app(t);
  a.svc.words = (b) => { a.svc.file = [{ xid: b.id, me: b.text, note: '' }]; return json({ ok: true, xid: b.id, queued: true, hash: null }, 202); };
  const r = await a.ask();
  assert.deepEqual([r.events.find((e) => e.part === 'words').queued, shape(r).at(-2)], [true, 'saved:summary']);
});

test('no answer: words stay, the reason is told, and only the answer is asked for again', async (t) => {
  const a = app(t);
  const say = (...events) => () => new Response(events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { headers: { 'Content-Type': 'text/event-stream' } });
  const asking = { type: 'status', text: 'Generating companion response…' };
  for (const [answer, code, reason] of [
    [say(asking, { type: 'error', code: 'modelFailed', reason: 'chat_timeout', saved: false, text: 'x' }, { type: 'done' }), 'modelFailed', 'chat_timeout'],
    [say(asking, { type: 'error', code: 'modelFailed', reason: 'empty_answer' }), 'modelFailed', 'empty_answer'],
    [say(asking, { type: 'error', text: 'x', reason: 'no <token>' }), 'modelFailed', undefined],
    [say({ type: 'error', code: 'contextUnavailable', text: 'x' }), 'contextFailed', undefined],
    [say(asking, { type: 'delta', text: 'half an ans' }), 'companionAway', undefined],
    [() => json({}, 502), 'companionAway', undefined], [() => { throw new Error('gone'); }, 'companionAway', undefined],
  ]) {
    a.svc.answer = answer;
    const r = await a.ask(); const failed = r.events.find((e) => e.type === 'answer_failed');
    assert.deepEqual([shape(r), failed.reason], [['saved:words', `answer_failed:${code}`, 'done'], reason]);
    assert.deepEqual([a.row().state, a.row().answer.code, a.svc.asked('summary')], ['failed', code, 0]);
  }
  a.svc.answer = ANSWER;
  await a.ask();
  assert.deepEqual([a.svc.asked('words'), a.svc.file.length, a.row().state, a.row().content], [1, 1, 'complete', ANSWER]);
});

test('a finished message sent again gives the whole answer, and nothing is asked or written', async (t) => {
  const a = app(t); await a.ask(); const calls = a.svc.calls.length; const file = path.join(a.dir, 'diary-conversations', DAY, `${ID(1)}.json`); const kept = fs.readFileSync(file, 'utf8');
  const r = await a.ask();
  assert.deepEqual([shape(r), r.events.find((e) => e.type === 'answer').text], [['saved:words', 'answer', 'answered', 'saved:summary', 'done'], ANSWER]);
  assert.deepEqual([a.svc.calls.length, fs.readFileSync(file, 'utf8')], [calls, kept]);
  assert.deepEqual((await a.ask({ message: 'another text' })).refused.body.code, 'differentText');
});

test('a second device follows the running answer; one that leaves does not end it', async (t) => {
  const a = app(t); let go; a.svc.held = new Promise((r) => { go = r; });
  const one = a.send({}); await until(() => one.events.some((e) => e.type === 'delta'));
  const two = a.send({}); await until(() => two.events.some((e) => e.type === 'answer'));
  assert.equal(two.events.find((e) => e.type === 'answer').text, one.events.filter((e) => e.type === 'delta').map((e) => e.text).join(''));
  assert.equal([...published({ dir: a.dir })].length, 1); assert.equal(a.row().state, 'running');
  one.leave(); go();
  await two.over;
  assert.deepEqual([shape(two).slice(-3), a.svc.asked('answer'), a.svc.asked('words'), a.row().state], [['answered', 'saved:summary', 'done'], 1, 1, 'complete']);
});

test('stop: the words stay, no note is made, what was said is kept, and the call to the service ends', async (t) => {
  const a = app(t); a.svc.held = new Promise(() => {});
  const one = a.send({}); await until(() => one.events.some((e) => e.type === 'delta'));
  assert.deepEqual((await a.ask({ stop: true })).refused.body, { stopped: true });
  await one.over;
  assert.deepEqual([shape(one).slice(-2), a.svc.ended, a.svc.asked('summary'), a.row().answer.state, a.row().content.length > 0], [['answer_failed:stopped', 'done'], true, 0, 'stopped', true]);
  assert.deepEqual((await a.ask({ stop: true })).refused.body, { stopped: false });
  a.svc.held = null;
  assert.deepEqual(shape(await a.ask()).slice(-2), ['saved:summary', 'done']);
});

test('a note that fails keeps words and answer, says so, and is made up for by itself', async (t) => {
  const svc = service(); const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'diary-talk-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const timers = []; const talk = createDiaryTalk({ setTimer: (fn, ms) => { timers.push([fn, ms]); return {}; }, log() {} });
  const call = (route, body, o = {}) => svc.fetch(`http://diary.invalid${route}`, { body: JSON.stringify(body), signal: o.signal });
  const res = new EventEmitter(); const seen = []; Object.assign(res, { write: (e) => seen.push(e), end() {} });
  const wire = { open() {}, stop() {}, frame: (e) => e };
  svc.summary = () => json({ code: 'summaryFailed' }, 502);
  await talk.handle({ on: true, res, dir, call, wire, json: assert.fail, body: { save: 'words-first', exchangeId: ID(1), entryDay: DAY, entryTime: `${DAY}T10:00:00Z`, message: 'mine' } });
  const row = () => rows({ dir }, DAY)[0];
  assert.deepEqual([seen.at(-2).type, seen.at(-2).code, row().content, row().summary.state, row().state], ['summary_failed', 'summaryFailed', ANSWER, 'failed', 'complete']);
  assert.equal(svc.file[0].note, '', 'the whole answer never takes its place');
  for (const gap of [30_000, 120_000, 600_000]) { const [fn, ms] = timers.shift(); assert.equal(ms, gap); fn(); await until(() => timers.length); }
  svc.summary = null; timers.shift()[0](); await until(() => row().summary.state === 'saved');
  assert.deepEqual([svc.file[0].note, svc.asked('answer'), timers.length], [NOTE, 1, 0]);
});

test('after a restart the missing notes are made, from the record, without a second answer or entry', async (t) => {
  const a = app(t); a.svc.summary = () => json({}, 502); await a.ask();
  const file = path.join(a.dir, 'diary-conversations', DAY, `${ID(1)}.json`);
  fs.writeFileSync(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file, 'utf8')), state: 'running', summary: { state: 'running' } })); // killed between answer and note
  a.svc.summary = null;
  const call = (route, body, o = {}) => a.svc.fetch(`http://diary.invalid${route}`, { body: JSON.stringify(body), signal: o.signal });
  await createDiaryTalk().resumeNotes(a.dir, call);
  assert.deepEqual([a.row().summary.state, a.svc.file.length, a.svc.file[0].note, a.svc.asked('answer'), a.row().content], ['saved', 1, NOTE, 1, ANSWER]);
});

test('killed between words and answer: the same id goes on, never a second entry', async (t) => {
  const a = app(t); a.svc.answer = () => json({}, 502); await a.ask();
  const file = path.join(a.dir, 'diary-conversations', DAY, `${ID(1)}.json`); const row = JSON.parse(fs.readFileSync(file, 'utf8'));
  fs.writeFileSync(file, JSON.stringify({ ...row, state: 'running', answer: { state: 'running' }, content: 'half' }));
  assert.equal(a.row().state, 'uncertain');
  a.svc.answer = ANSWER; const again = app(t, { svc: a.svc, dir: a.dir });
  assert.deepEqual(shape(await again.ask()), ['saved:words', 'answered', 'saved:summary', 'done']);
  assert.deepEqual([a.svc.file.length, a.svc.asked('words'), a.row().content], [1, 1, ANSWER]);
});

test('an entry he deleted does not come back', async (t) => {
  const a = app(t); a.svc.summary = () => { a.svc.file = []; return json({ code: 'entryGone' }, 410); };
  assert.deepEqual(shape(await a.ask()).slice(-2), ['summary_failed:entryGone', 'done']);
  a.svc.summary = null; const calls = a.svc.calls.length;
  await a.ask();
  assert.deepEqual([a.svc.calls.length, a.svc.file.length, a.row().summary.state], [calls, 0, 'gone']);
});

test('an old service saves nothing: the caller is told, and no trace is left', async (t) => {
  const a = app(t); a.svc.old = true;
  assert.deepEqual((await a.ask({ probe: true })).refused.body, { wordsFirst: false, wordsRoute: false, why: 'serviceTooOld' });
  const r = await a.ask();
  assert.deepEqual([r.refused.status, r.refused.body.code, r.events, a.row()], [409, 'serviceTooOld', [], undefined]);
  assert.deepEqual(a.svc.calls.map(([route]) => route), ['/api/health', '/api/entries/words']);
  a.svc.old = false;
  assert.deepEqual((await a.ask({ probe: true })).refused.body, { wordsFirst: true, wordsRoute: false });
});

test('from the first byte the exchange counts as the Diary for whatever would take it to another model', async (t) => {
  const a = app(t); let marked = null;
  a.svc.words = async (b) => { marked = await diaryUse({ workspace: { dir: a.dir }, chatId: b.id, spaceId: 'free', history: [] }); return json({ ok: true, xid: b.id, queued: false }); };
  a.svc.file.push({ xid: ID(1), me: 'x', note: '' });
  await a.ask();
  assert.equal(marked, 'yes'); assert.equal(await diaryUse({ workspace: { dir: a.dir }, chatId: ID(2), spaceId: 'free', history: [] }), 'no');
});

test('only a person signed in here: no token, no service turn, no account without the Diary', async (t) => {
  const user = { id: 'user-a', role: 'member' };
  for (const authn of [{ user, session: null, legacy: false }, { user, session: null, legacy: true }, null]) {
    const a = app(t, { authn }); const r = await a.ask();
    assert.deepEqual([r.refused.status, a.svc.calls.length, a.row()], [403, 0, undefined]);
  }
  const off = app(t, { diaryOn: false }); assert.equal((await off.ask()).refused.status, 404);
  const a = app(t); t.mock.method(require('./rust-chat-turn.cjs'), 'relayedService', () => true);
  assert.deepEqual([(await a.ask()).refused.status, a.svc.calls.length], [403, 0]);
});

test('what is not a message is refused before anything is written', async (t) => {
  const a = app(t);
  for (const [body, status] of [[{ exchangeId: 'short' }, 400], [{ exchangeId: '../../../../etc/passwd' }, 400], [{ exchangeId: ID(1).toUpperCase().replace('0000-4000', 'ABCD-4000') }, 400], [{ entryDay: '2030-02-31' }, 400], [{ entryDay: '../x' }, 400],
    [{ entryTime: '2030-05-04T09:41:07' }, 400], [{ entryTime: undefined }, 400], [{ entryDay: '2030-05-05' }, 400], [{ message: ' \n' }, 400], [{ message: 7 }, 400], [{ message: 'x'.repeat(100_001) }, 413], [{ save: 'later' }, 400], [{ save: null }, 400]]) {
    assert.equal((await a.ask(body)).refused?.status, status, JSON.stringify(body).slice(0, 80));
  }
  assert.deepEqual([a.svc.calls, fs.existsSync(path.join(a.dir, 'diary-conversations'))], [[], false]);
});

test('the model is shown the day so far from the records: answered messages, whole, the last eight', async (t) => {
  const a = app(t);
  for (let n = 1; n <= 3; n++) { if (n === 2) a.svc.answer = () => json({}, 502); else a.svc.answer = `Answer ${n}, long enough to be cut in pieces.`; await a.ask({ exchangeId: ID(n), message: `message ${n}`, history: [{ role: 'user', content: 'made up by the page' }] }); await later(); }
  const [, body] = a.svc.calls.filter(([r]) => r === '/api/entries/answer').at(-1);
  assert.deepEqual(body.history, [{ role: 'user', content: 'message 1' }, { role: 'assistant', content: 'Answer 1, long enough to be cut in pieces.' }]);
});

test('no code deletes a finished record or its answer: not by age, not by number, and a long answer is whole', async (t) => {
  const a = app(t); const long = 'A long thought. '.repeat(20_000); a.svc.answer = long;
  await a.ask(); assert.equal(a.row().content, long);
  const day = path.join(a.dir, 'diary-conversations', DAY); const one = JSON.parse(fs.readFileSync(path.join(day, `${ID(1)}.json`), 'utf8'));
  const old = path.join(a.dir, 'diary-conversations', '2001-01-01'); fs.mkdirSync(old, { recursive: true });
  for (let i = 0; i < 250; i++) { const id = `${String(i).padStart(8, '0')}-1111-4111-8111-111111111111`; fs.writeFileSync(path.join(i % 2 ? day : old, `${id}.json`), JSON.stringify({ ...one, id, content: `answer ${i}`, startedAt: i, day: i % 2 ? DAY : '2001-01-01' })); }
  const all = () => fs.readdirSync(day).length + fs.readdirSync(old).length; const before = all();
  const call = () => { throw new Error('nothing is missing, so nothing is asked'); };
  await createDiaryTalk().resumeNotes(a.dir, call, 100_000);
  a.svc.answer = ANSWER; await a.ask({ exchangeId: ID(2) });
  assert.equal(all(), before + 1);
  const read = (await a.ask({ read: true })).refused.body.exchanges;
  assert.deepEqual([read.length, read.find((r) => r.id === ID(1)).content === long], [127, true], 'a day is read whole, however many there are');
});

test('the whole answer lies in diary-conversations/ and in no other file and no log: finished, stopped, cut, failed, note made again', async (t) => {
  const a = app(t); const said = []; for (const name of ['log', 'warn', 'error', 'info']) t.mock.method(console, name, (...x) => said.push(x.join(' ')));
  const whole = 'The lantern by the quiet canal, thought by thought. '.repeat(30);
  // Everything ever written, also what is renamed or removed again.
  const written = []; const write = fs.writeFileSync;
  t.mock.method(fs, 'writeFileSync', (file, data, ...o) => { written.push([String(file), String(data)]); return write(file, data, ...o); });
  a.svc.answer = whole;
  await a.ask(); // finished
  a.svc.held = new Promise(() => {}); // stopped
  const two = a.send({ exchangeId: ID(2) }); await until(() => two.events.some((e) => e.type === 'delta')); await a.ask({ exchangeId: ID(2), stop: true }); await two.over; a.svc.held = null;
  const half = (...end) => () => new Response([{ type: 'status', text: 'Generating companion response…' }, { type: 'delta', text: whole }, ...end].map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { headers: { 'Content-Type': 'text/event-stream' } });
  a.svc.answer = half(); await a.ask({ exchangeId: ID(3) }); // broken off
  a.svc.answer = half({ type: 'error', code: 'modelFailed', reason: 'chat_timeout', text: whole }); await a.ask({ exchangeId: ID(4) }); // failed
  a.svc.answer = whole; a.svc.summary = () => json({ error: whole }, 502); await a.ask({ exchangeId: ID(5) }); // no note
  a.svc.summary = null; await a.ask({ exchangeId: ID(5) }); // and made again
  assert.deepEqual([1, 2, 3, 4, 5].map((n) => a.row(n).answer.state), ['complete', 'stopped', 'failed', 'failed', 'complete']); assert.equal(a.row(5).summary.state, 'saved');
  const inside = path.join(a.dir, 'diary-conversations') + path.sep; const piece = 'by the quiet canal';
  assert.ok(written.some(([file, data]) => file.startsWith(inside) && data.includes(piece)));
  assert.deepEqual(written.filter(([file, data]) => !file.startsWith(inside) && data.includes(piece)).map(([file]) => file), []);
  const files = fs.readdirSync(a.dir, { recursive: true, withFileTypes: true }).filter((e) => e.isFile()).map((e) => path.join(e.parentPath, e.name));
  assert.ok(files.some((file) => !file.startsWith(inside)), 'there are other files to look into');
  assert.deepEqual(files.filter((file) => !file.startsWith(inside) && fs.readFileSync(file, 'utf8').includes(piece)), []);
  assert.deepEqual(files.filter((file) => file.endsWith('.tmp')), []);
  assert.ok(!said.join('\n').includes(piece));
});

test('the switch: without it nothing of this is there, and the page is told why', async (t) => {
  const a = app(t); await a.ask(); const calls = a.svc.calls.length;
  for (const value of [undefined, '', '0', 'true', ' 1']) {
    if (value === undefined) delete process.env.NOEVIA_DIARY_TALK; else process.env.NOEVIA_DIARY_TALK = value;
    t.after(() => { process.env.NOEVIA_DIARY_TALK = '1'; });
    assert.deepEqual((await a.ask({ probe: true })).refused.body, { wordsFirst: false, wordsRoute: false, why: 'off' });
    for (const body of [{ exchangeId: ID(2) }, { read: true }, { stop: true }]) { const r = await a.ask(body); assert.deepEqual([r.refused.status, r.refused.body.code], [409, 'off']); }
  }
  assert.deepEqual([a.svc.calls.length, a.row(2)], [calls, undefined], 'nothing is asked, nothing is written');
});

test('opening the day starts the missing summaries, also after the last gap, and not over and over', async (t) => {
  const svc = service(); const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'diary-talk-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  let clock = Date.parse(`${DAY}T10:00:00Z`); const timers = [];
  const talk = createDiaryTalk({ now: () => clock, setTimer: (fn) => { timers.push(fn); return {}; }, gaps: [30_000], log() {} });
  const call = (route, body, o = {}) => svc.fetch(`http://diary.invalid${route}`, { body: JSON.stringify(body), signal: o.signal });
  const wire = { open() {}, stop() {}, frame: (e) => e }; const quiet = () => Object.assign(new EventEmitter(), { write() {}, end() {} });
  const base = { save: 'words-first', entryDay: DAY, entryTime: `${DAY}T10:00:00Z`, message: 'mine' };
  const open = async () => { let got; await talk.handle({ on: true, res: quiet(), dir, call, wire, json: (r, status, body) => { got = [status, body.exchanges.length]; }, body: { ...base, read: true } }); assert.deepEqual(got, [200, 2]); };
  svc.summary = () => json({}, 502);
  for (const n of [1, 2]) await talk.handle({ on: true, res: quiet(), dir, call, wire, json: assert.fail, body: { ...base, exchangeId: ID(n) } });
  const asked = () => svc.asked('summary'); const idle = () => until(() => talk.live.size === 0);
  assert.equal(timers.length, 2); for (const fn of timers.splice(0)) fn(); await until(() => asked() === 4); await idle();
  assert.equal(timers.length, 0, 'that was the last gap');
  await open(); await later(); assert.equal(asked(), 4, 'tried just now');
  clock += 11 * 60_000; await open(); await open(); await until(() => asked() === 6); await idle(); await later(); assert.equal(asked(), 6, 'one try each, though the day was read twice');
  svc.summary = null; clock += 11 * 60_000; await open(); await until(() => rows({ dir }, DAY).every((r) => r.summary.state === 'saved'));
  const calls = svc.calls.length; clock += 11 * 60_000; await open(); await later(); assert.equal(svc.calls.length, calls, 'nothing is missing any more');
});

test('try again after he corrected his words: the record is known by what was sent, the talk goes on with what stands there now', async (t) => {
  const a = app(t); a.svc.answer = () => json({}, 502); await a.ask({ message: 'I went to the sae.' });
  const say = (...events) => () => new Response(events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { headers: { 'Content-Type': 'text/event-stream' } });
  a.svc.answer = say({ type: 'delta', text: ANSWER }, { type: 'diary', reply: ANSWER, truncated: false, words: 'I went to the sea.' }, { type: 'done' });
  assert.deepEqual(shape(await a.ask({ message: 'I went to the sae.' })), ['saved:words', 'answered', 'saved:summary', 'done']);
  assert.deepEqual([a.row().message, a.row().corrected, a.svc.file.length], ['I went to the sae.', 'I went to the sea.', 1]);
  a.svc.answer = ANSWER; await later(); await a.ask({ exchangeId: ID(2), message: 'and then home' });
  assert.equal(a.svc.calls.filter(([r]) => r === '/api/entries/answer').at(-1)[1].history[0].content, 'I went to the sea.');
  a.svc.answer = say({ type: 'error', code: 'entryGone' }, { type: 'done' });
  assert.deepEqual(shape(await a.ask({ exchangeId: ID(3), message: 'deleted again' })).slice(-2), ['answer_failed:entryGone', 'done']);
});
