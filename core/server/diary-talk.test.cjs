'use strict';
// The Diary as a conversation (diary-talk.cjs through the real chat handler): words first, then the answer, then the note.
// The Diary service is a made-up one that behaves like services/diary (tests/test_words_first.py holds the real one). Made-up days only.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createDiaryTalk, talkFor, talkCount } = require('./diary-talk.cjs');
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
    if (route === '/api/health') return json({ ok: true }); // the Rust half answers here, and knows nothing of this
    if (s.known) return s.known();
    if (s.old) return json({ detail: 'Not Found' }, 404);
    if (route === '/api/entries/words' && !init.method) return json({ words_first: 1 });
    if (route === '/api/entries/words') {
      if (s.words) return s.words(body);
      if (!s.file.some((e) => e.xid === body.id)) s.file.push({ xid: body.id, me: body.text, note: '', day: body.entryDay, time: body.entryTime });
      return json({ ok: true, xid: body.id, day: body.entryDay, queued: false, hash: 'h1' });
    }
    if (route === '/api/entries/answer') {
      if (typeof s.answer !== 'function') assert.ok(s.file.some((e) => e.xid === body.id), 'the words are in the file before the model is asked');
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

function app(t, { svc = service(), dir, user = 'user-a', authn = { user: { id: user, role: 'member' }, session: { id: 's' }, legacy: false }, diaryOn = true } = {}) {
  const own = dir || fs.mkdtempSync(path.join(os.tmpdir(), 'diary-talk-'));
  if (!dir) t.after(() => fs.rmSync(own, { recursive: true, force: true }));
  const never = (name) => () => { throw new Error(`${name} must not be used for the Diary`); };
  const { handleChat, resumeDiaryNotes } = createChatHandler({
    fetch: svc.fetch, fs, path, crypto: require('node:crypto'), DIARY_BASE: 'http://diary.invalid', diaryHeaders: () => ({}), diaryStorageRetry: (send) => send(false),
    currentWorkspace: () => ({ userId: user, dir: own }), requestScope: { getStore: () => ({ authn }) }, authService: { diaryEnabled: () => diaryOn, audit() {} },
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
  return { svc, dir: own, send, resume: resumeDiaryNotes, ask: (body, req) => send(body, req).over, row: (n = 1) => rows({ dir: own }, DAY).find((r) => r.id === ID(n)) };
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
    [say({ type: 'error', code: 'modelNotServed', text: 'x' }), 'modelNotServed', undefined], [say({ type: 'error', code: 'busyModel', text: 'x' }), 'busyModel', undefined],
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
  const call = (route, body, o = {}) => svc.fetch(`http://diary.invalid${route}`, { method: 'POST', body: JSON.stringify(body), signal: o.signal });
  const res = new EventEmitter(); const seen = []; Object.assign(res, { write: (e) => seen.push(e), end() {} });
  const wire = { open() {}, stop() {}, frame: (e) => e };
  svc.summary = () => json({ code: 'summaryFailed' }, 502);
  await talk.handle({ on: true, res, dir, call, wire, json: assert.fail, body: { save: 'words-first', exchangeId: ID(1), entryDay: DAY, entryTime: `${DAY}T10:00:00Z`, message: 'mine' } });
  const row = () => rows({ dir }, DAY)[0];
  assert.deepEqual([seen.at(-2).type, seen.at(-2).code, row().content, row().summary.state, row().state], ['summary_failed', 'summaryFailed', ANSWER, 'failed', 'complete']);
  assert.equal(svc.file[0].note, '', 'the whole answer never takes its place');
  for (const gap of [30_000, 120_000, 600_000]) { const [fn, ms] = timers.shift(); assert.ok(ms <= gap && ms > gap - 5000, `${ms}`); fn(); await until(() => timers.length); }
  svc.summary = null; timers.shift()[0](); await until(() => row().summary.state === 'saved');
  assert.deepEqual(svc.calls.filter(([r]) => r === '/api/entries/summary').map(([, b]) => b.later), [undefined, true, true, true, true], 'only the first is waited for');
  assert.deepEqual([svc.file[0].note, svc.asked('answer'), timers.length], [NOTE, 1, 0]);
});

test('after a restart the missing notes are made, from the record, without a second answer or entry', async (t) => {
  const a = app(t); a.svc.summary = () => json({}, 502); await a.ask();
  const file = path.join(a.dir, 'diary-conversations', DAY, `${ID(1)}.json`);
  fs.writeFileSync(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file, 'utf8')), state: 'running', summary: { state: 'running' } })); // killed between answer and note
  a.svc.summary = null;
  const call = (route, body, o = {}) => a.svc.fetch(`http://diary.invalid${route}`, { method: 'POST', body: JSON.stringify(body), signal: o.signal });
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
  assert.deepEqual(a.svc.calls.map(([route]) => route), ['/api/entries/words', '/api/entries/words']);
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
    [{ entryTime: '2030-05-04T09:41:07' }, 400], [{ entryTime: undefined }, 400], [{ entryDay: '2030-05-05' }, 400], [{ message: ' \n' }, 400], [{ message: 7 }, 400], [{ message: 'half \ud83d here' }, 400], [{ message: 'x'.repeat(100_001) }, 413], [{ save: 'later' }, 400], [{ save: null }, 400]]) {
    assert.equal((await a.ask(body)).refused?.status, status, JSON.stringify(body).slice(0, 80));
  }
  assert.deepEqual([a.svc.calls, fs.existsSync(path.join(a.dir, 'diary-conversations'))], [[], false]);
});

test('the model is shown the day so far from the records: answered messages, whole, the last eight', async (t) => {
  const a = app(t);
  for (let n = 1; n <= 3; n++) { if (n === 2) a.svc.answer = () => json({}, 502); else a.svc.answer = `Answer ${n}, long enough to be cut in pieces.`; await a.ask({ exchangeId: ID(n), message: `message ${n}`, history: [{ role: 'user', content: 'made up by the page' }] }); await later(); }
  const [, body] = a.svc.calls.filter(([r]) => r === '/api/entries/answer').at(-1);
  assert.deepEqual([body.talk, body.history], [[{ id: ID(1), day: DAY, user: 'message 1', assistant: 'Answer 1, long enough to be cut in pieces.' }], undefined], 'with their ids: the service holds them against the file');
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

/** The module alone, with a clock and timers in the test's hand. */
function mk(t, o = {}) {
  const svc = service(); const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'diary-talk-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true })); const timers = []; const pauses = []; let clock = Date.parse(`${DAY}T10:00:00Z`);
  const talk = createDiaryTalk({ now: () => clock, setTimer: (fn, ms) => { timers.push([fn, ms]); return {}; }, log() {}, pause: async (ms) => { pauses.push(ms); }, ...o });
  const call = (route, body, x = {}) => svc.fetch(`http://diary.invalid${route}`, { method: 'POST', body: JSON.stringify(body), signal: x.signal });
  const ask = async (body) => { const res = new EventEmitter(), out = { events: [] }; Object.assign(res, { write: (e) => { out.events.push(e); }, end() { out.ended = true; } });
    out.over = talk.handle({ on: true, res, dir, call, probe: async () => true, wire: { open() {}, stop() {}, frame: (e) => e }, json: (_r, status, b) => { out.status = status; out.body = b; }, body: { save: 'words-first', exchangeId: ID(1), entryDay: DAY, entryTime: `${DAY}T10:00:00Z`, message: 'mine', ...body } }); return out; };
  const quiet = async () => { await until(() => talk.live.size === 0); for (let i = 0; i < 6; i++) await later(); };
  return { svc, dir, timers, pauses, talk, ask, call, quiet, done: async (body) => { const out = await ask(body); await out.over; return out; }, tick: (ms) => { clock += ms; }, rows: () => rows({ dir }, DAY) };
}

test('opening the day starts the missing summaries that are due; after the last gap one try a day', async (t) => {
  const a = mk(t, { gaps: [30_000] }); a.svc.summary = () => json({}, 502); const asked = () => a.svc.asked('summary');
  for (const n of [1, 2]) await a.done({ exchangeId: ID(n) });
  const open = async () => { assert.deepEqual((await a.done({ read: true })).body.exchanges.length, 2); await a.quiet(); };
  await open(); assert.equal(asked(), 2, 'their timer runs');
  a.tick(30_000); for (const [fn] of a.timers.splice(0)) { fn(); await a.quiet(); } assert.deepEqual([asked(), a.timers.length], [4, 0], 'that was the last gap');
  for (let i = 0; i < 143; i++) { a.tick(10 * 60_000); await open(); } assert.equal(asked(), 4, 'a page that stays open does not ask over and over');
  a.tick(11 * 60_000); await Promise.all([open(), open()]); assert.equal(asked(), 6, 'a day later one try each, though the day was read twice');
  a.svc.summary = null; a.tick(25 * 60 * 60_000); await open(); assert.ok(a.rows().every((r) => r.summary.state === 'saved'));
  const calls = a.svc.calls.length; a.tick(25 * 60 * 60_000); await open(); assert.equal(a.svc.calls.length, calls, 'nothing is missing any more');
});

test('a restart gives the missing summaries their time back, and tries at once only what is due', async (t) => {
  const a = mk(t); a.svc.summary = () => json({}, 502); await a.done({}); const n = a.svc.asked('summary'); const timers = [];
  const anew = (ms) => createDiaryTalk({ now: () => Date.parse(`${DAY}T10:00:00Z`) + ms, setTimer: (fn, wait) => { timers.push(wait); return {}; }, log() {} });
  await anew(10_000).resumeNotes(a.dir, a.call); assert.deepEqual([a.svc.asked('summary') - n, timers], [0, [20_000]]);
  await anew(31_000).resumeNotes(a.dir, a.call); assert.equal(a.svc.asked('summary') - n, 1);
});

test('a missing summary gives way: to his message, and to the engine\'s maintenance', async (t) => {
  let closed = false; const doors = []; const a = mk(t, { background: () => { if (closed) throw new Error('maintenance'); const c = new AbortController(); const door = { signal: c.signal, abort: () => c.abort(), left: 0, leave() { this.left++; } }; doors.push(door); return door; } });
  a.svc.summary = () => json({}, 502); await a.done({}); const n = a.svc.asked('summary');
  let go; a.svc.held = new Promise((r) => { go = r; }); const two = await a.ask({ exchangeId: ID(2), message: 'waiting for this' }); await until(() => a.svc.asked('answer') === 2);
  a.timers.shift()[0](); await later(); await later(); await a.done({ read: true }); await later();
  assert.deepEqual([a.svc.asked('summary') - n, a.timers.length], [0, 1], 'not while he waits, but later');
  go(); await two.over; a.svc.held = null; const m = a.svc.asked('summary');
  closed = true; a.tick(60_000); a.timers.shift()[0](); await later(); assert.deepEqual([a.svc.asked('summary') - m, a.rows()[0].summary.tries], [0, 1]); closed = false;
  // Maintenance begins in the middle of a try: the call ends, and it was no try.
  a.svc.summary = null; const real = a.svc.fetch; let ended = false;
  a.svc.fetch = (url, init) => (String(url).endsWith('/summary') ? new Promise((_, no) => { init.signal.addEventListener('abort', () => { ended = true; no(new Error('aborted')); }); }) : real(url, init));
  const waiting = a.timers.splice(0); a.tick(60_000); waiting.at(-1)[0](); await until(() => a.talk.live.size === 1); await later(); doors.at(-1).abort(); await a.quiet();
  const row = a.rows().find((r) => r.id === ID(1)); assert.deepEqual([ended, doors.every((d) => d.left === 1), row.summary.state, row.summary.tries], [true, true, 'failed', 1]);
  a.svc.fetch = real; a.tick(60_000); a.timers.at(-1)[0](); await a.quiet(); assert.equal(a.rows()[0].summary.state, 'saved');
});

test('words that waited, reached the file and were deleted by him are not sent once more', async (t) => {
  const a = mk(t); a.svc.words = (b) => json({ ok: true, xid: b.id, day: DAY, queued: true }, 202); a.svc.file.push({ xid: ID(1), me: 'mine', note: '' }); a.svc.summary = () => json({}, 503);
  await a.done({}); assert.equal(a.rows()[0].words.state, 'queued');
  a.svc.file = []; a.svc.words = null; a.svc.summary = null; const before = a.svc.asked('words');
  a.timers.shift()[0](); await a.quiet();
  assert.deepEqual([a.svc.asked('words') - before, a.svc.file.length, a.rows()[0].summary.state], [0, 0, 'gone']);
});

test('an entry that is gone when its message is sent again: no model is asked, and he is told', async (t) => {
  const a = mk(t); a.svc.words = () => json({ code: 'entryGone' }, 410);
  assert.deepEqual(shape(await a.done({})), ['words_failed:entryGone', 'done']);
  assert.deepEqual([a.svc.asked('answer'), a.rows()[0].words], [0, { state: 'saved', code: 'entryGone' }], 'for the page: written, and no longer in the file');
  a.svc.words = null; a.svc.file.push({ xid: ID(2), me: '', note: '' }); await a.done({ exchangeId: ID(2), message: 'next' });
  assert.deepEqual(a.svc.calls.filter(([r]) => r === '/api/entries/answer').at(-1)[1].talk, []);
});

test('a second device that joins while the words are tried is let go when that ends in a refusal', async (t) => {
  const a = mk(t); let go; const held = new Promise((r) => { go = r; }); a.svc.words = async () => { await held; return json({}, 404); };
  const one = await a.ask({}); const two = await a.ask({}); go(); await one.over; await two.over;
  assert.deepEqual([one.status, one.body.code, shape(two)], [409, 'serviceTooOld', ['words_failed:serviceTooOld', 'done']]);
});

test('refused though rightly signed, or busy: sent again with the same id, and only then said to be busy', async (t) => {
  const a = mk(t); const twice = (route) => { let n = 0; const real = a.svc.fetch; a.svc.fetch = (url, init) => (String(url).endsWith(route) && ++n <= 2 ? Promise.resolve(json({ detail: 'invalid tenant assertion' }, 401)) : real(url, init)); };
  for (const route of ['/words', '/answer', '/summary']) twice(route);
  assert.deepEqual(shape(await a.done({})), ['saved:words', 'answered', 'saved:summary', 'done']);
  assert.deepEqual([a.pauses.length, a.pauses.every((ms) => ms >= 100 && ms < 300), a.svc.file.length, new Set(a.svc.calls.map(([, b]) => b.id)).size], [6, true, 1, 1]);
  const real = a.svc.fetch; let sent = 0; a.svc.fetch = (url, init) => { sent++; return Promise.resolve(json({}, 401)); };
  assert.deepEqual(shape(await a.done({ exchangeId: ID(2), message: 'my text stays' })), ['words_failed:busy', 'done']);
  assert.ok(sent <= 24, `${sent}`); const row = a.rows().find((r) => r.id === ID(2)); assert.deepEqual([row.message, row.words, row.state], ['my text stays', { state: 'failed', code: 'busy' }, 'failed']);
  a.svc.fetch = real; assert.deepEqual(shape(await a.done({ exchangeId: ID(2), message: 'my text stays' })).at(-2), 'saved:summary');
  // Another write holds the account: the service says so, and the words are saved as soon as it lets go.
  let n = 0; a.svc.words = (b) => { if (++n < 3) return json({ code: 'busy' }, 503); a.svc.file.push({ xid: b.id, me: b.text, note: '' }); return json({ ok: true, xid: b.id, queued: false }); };
  assert.deepEqual(shape(await a.done({ exchangeId: ID(3), message: 'three' })), ['saved:words', 'answered', 'saved:summary', 'done']);
  a.svc.words = null; const busy = (ok) => { let k = 0; const say = a.svc.answer; a.svc.answer = (b, i) => { if (++k <= ok) return json({}, 503); a.svc.answer = say; return a.svc.fetch('http://diary.invalid/api/entries/answer', { method: 'POST', body: JSON.stringify(b), ...i }); }; };
  busy(2); assert.deepEqual(shape(await a.done({ exchangeId: ID(4), message: 'four' })), ['saved:words', 'answered', 'saved:summary', 'done']);
  busy(99); assert.deepEqual(shape(await a.done({ exchangeId: ID(5), message: 'five' })), ['saved:words', 'answer_failed:busy', 'done']);
});

test('a day is read whole, with the answers from before this way of saving', async (t) => {
  const a = mk(t); await a.done({}); const day = path.join(a.dir, 'diary-conversations', DAY);
  const old = { id: 'old-exchange-0001', day: DAY, kind: 'capture', message: 'before', content: 'an answer from before', state: 'complete', startedAt: 1 };
  fs.writeFileSync(path.join(day, `${old.id}.json`), JSON.stringify(old)); fs.writeFileSync(path.join(day, 'preparation-0001.json'), JSON.stringify({ ...old, id: 'preparation-0001', kind: 'preparation' }));
  const { exchanges } = (await a.done({ read: true })).body; assert.deepEqual([exchanges.map((e) => e.id), exchanges[0]], [[old.id, ID(1)], old]);
  await a.done({ exchangeId: ID(2), message: 'next' }); assert.deepEqual(a.svc.calls.filter(([r]) => r === '/api/entries/answer').at(-1)[1].talk.map((x) => x.id), [ID(1)]);
});

test('try again after he corrected his words: the record is known by what was sent, the talk goes on with what stands there now', async (t) => {
  const a = app(t); a.svc.answer = () => json({}, 502); await a.ask({ message: 'I went to the sae.' });
  const say = (...events) => () => new Response(events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { headers: { 'Content-Type': 'text/event-stream' } });
  a.svc.answer = say({ type: 'delta', text: ANSWER }, { type: 'diary', reply: ANSWER, truncated: false, words: 'I went to the sea.' }, { type: 'done' });
  assert.deepEqual(shape(await a.ask({ message: 'I went to the sae.' })), ['saved:words', 'answered', 'saved:summary', 'done']);
  assert.deepEqual([a.row().message, a.row().corrected, a.svc.file.length], ['I went to the sae.', 'I went to the sea.', 1]);
  a.svc.answer = ANSWER; await later(); await a.ask({ exchangeId: ID(2), message: 'and then home' });
  assert.equal(a.svc.calls.filter(([r]) => r === '/api/entries/answer').at(-1)[1].talk[0].user, 'I went to the sea.');
  a.svc.answer = say({ type: 'error', code: 'entryGone' }, { type: 'done' });
  assert.deepEqual(shape(await a.ask({ exchangeId: ID(3), message: 'deleted again' })).slice(-2), ['answer_failed:entryGone', 'done']);
});

test('whether the service can do it: yes, too old, or not known, and never the one for the other', async (t) => {
  const a = app(t); const probe = async () => { const r = (await a.ask({ probe: true })).refused; return [r.status, r.body.wordsFirst, r.body.why, r.body.code]; };
  assert.deepEqual(await probe(), [200, true, undefined, undefined]);
  for (const status of [404, 405]) { a.svc.known = () => json({ detail: 'x' }, status); assert.deepEqual(await probe(), [200, false, 'serviceTooOld', undefined]); }
  for (const known of [() => json({}, 500), () => json({}, 503), () => json({}, 401), () => json({}, 428), () => json({ ok: true }), () => new Response('<html>', { status: 200 }), () => { throw new Error('no connection'); }]) {
    a.svc.known = known; assert.deepEqual(await probe(), [503, undefined, undefined, 'companionAway']);
  }
  assert.equal(a.svc.asked('answer'), 0);
});

test('an evening goes on after midnight: its last messages, at most eight in all, for three hours, and only today', async (t) => {
  const a = mk(t); const NEXT = '2030-05-05'; const uuid = (n) => `000000${String(n).padStart(2, '0')}-0000-4000-8000-000000000000`;
  const say = async (n, day, at, more = {}) => { await a.done({ exchangeId: uuid(n), message: `message ${n}`, entryDay: day, entryTime: `${at}Z`, ...more }); return a.svc.calls.filter(([r]) => r === '/api/entries/answer').at(-1)[1].talk; };
  const ids = (talk) => talk.map((x) => Number(x.id.slice(6, 8)));
  for (let n = 1; n <= 9; n++) { a.tick(60_000); await say(n, DAY, `${DAY}T23:4${n}:00`); }
  a.tick(30 * 60_000); const first = await say(11, NEXT, `${NEXT}T00:20:00`);
  assert.deepEqual([ids(first), first.every((x) => x.day === DAY)], [[2, 3, 4, 5, 6, 7, 8, 9], true]);
  assert.deepEqual(ids(await say(12, NEXT, `${NEXT}T00:21:00`)), [3, 4, 5, 6, 7, 8, 9, 11]);
  // On an older day on purpose: that day's own talk and nothing else.
  assert.deepEqual(ids(await say(13, DAY, `${NEXT}T00:22:00`)), [2, 3, 4, 5, 6, 7, 8, 9]);
  assert.deepEqual(ids(await say(14, '2030-05-03', `${NEXT}T00:23:00`)), []);
  await say(20, '2030-04-30', '2030-04-30T23:50:00'); assert.ok(!ids(await say(21, '2030-05-01', `${NEXT}T00:23:30`)).includes(20), 'nor the evening before that day');
  // Nothing in the request stretches it, and nothing of the evening is written down for the new day.
  const wide = await say(15, NEXT, `${NEXT}T00:24:00`, { history: [{ role: 'user', content: 'x' }], talk: [{ id: uuid(1), user: 'x', assistant: 'y' }], turns: 99, evening: 1e9 });
  assert.equal(wide.length, 8);
  const own = fs.readdirSync(path.join(a.dir, 'diary-conversations', NEXT)).map((f) => fs.readFileSync(path.join(a.dir, 'diary-conversations', NEXT, f), 'utf8')).join('');
  for (let n = 1; n <= 9; n++) assert.ok(!own.includes(`message ${n}"`), `${n}`);
  a.tick(3 * 60 * 60_000 - 30 * 60_000); assert.deepEqual(ids(await say(16, NEXT, `${NEXT}T03:00:00`)), [11, 12, 15], 'three hours later the evening is over');
});
test('the evening before counts from its last message, by this server\'s clock', async (t) => {
  for (const [ms, there] of [[3 * 60 * 60_000 - 1000, 1], [3 * 60 * 60_000, 0]]) {
    const a = mk(t); await a.done({ entryTime: `${DAY}T23:50:00Z` }); a.tick(ms);
    await a.done({ exchangeId: ID(2), entryDay: '2030-05-05', entryTime: '2030-05-05T00:00:01Z', message: 'next' });
    assert.equal(a.svc.calls.filter(([r]) => r === '/api/entries/answer').at(-1)[1].talk.length, there);
  }
});

test('follow looks only: it joins what runs, gives back what is finished, and never starts anything', async (t) => {
  const a = mk(t); const follow = (n = 1) => a.done({ exchangeId: ID(n), follow: true, message: undefined, entryTime: undefined }); const idle = ['idle', 'done'];
  assert.deepEqual([shape(await follow()), a.svc.calls.length, a.rows()], [idle, 0, []]);
  a.svc.held = new Promise(() => {}); const one = await a.ask({}); await until(() => one.events.some((e) => e.type === 'delta'));
  const two = await a.ask({ follow: true }); await until(() => two.events.length > 1);
  await a.done({ stop: true }); await one.over; await two.over; a.svc.held = null;
  assert.deepEqual(shape(two).slice(-2), ['answer_failed:stopped', 'done']);
  const calls = a.svc.calls.length; assert.deepEqual([shape(await follow()), a.svc.calls.length, a.rows()[0].answer.state], [idle, calls, 'stopped'], 'he stopped it: nobody makes it again by listening');
  a.svc.summary = () => json({}, 502); await a.done({}); const more = a.svc.calls.length;
  assert.deepEqual([shape(await follow()), a.svc.calls.length], [['saved:words', 'answer', 'answered', 'done'], more], 'the missing summary is not made by it either');
  const n = a.svc.asked('answer'); await a.done({}); assert.deepEqual([a.svc.asked('answer') - n, a.svc.asked('summary')], [0, 2], 'sent again by him: only what is missing');
  a.svc.answer = () => json({}, 500); await a.done({ exchangeId: ID(2), message: 'fails' }); const last = a.svc.calls.length;
  assert.deepEqual([shape(await follow(2)), a.svc.calls.length], [idle, last]);
  assert.equal((await a.done({ follow: true, exchangeId: '../x' })).status, 400);
});

test('words that waited for the storage: the day says what became of them, and nothing is written for it', async (t) => {
  const a = mk(t); a.svc.answer = () => json({}, 502); let state = null; const asked = [];
  a.svc.words = (b) => { if (!b.ask) return json({ ok: true, xid: b.id, queued: true }, 202); asked.push(b); return state(); };
  for (const n of [1, 2]) await a.done({ exchangeId: ID(n), message: `message ${n}` });
  const read = async () => (await a.done({ read: true })).body.exchanges.map((e) => [e.words.state, e.words.code]);
  for (const say of [() => json({ ok: true, queued: true }, 202), () => json({ code: 'storageAway' }, 503), () => { throw new Error('away'); }]) { state = say; assert.deepEqual(await read(), [['queued', undefined], ['queued', undefined]]); }
  let n = 0; state = () => (n++ ? json({ code: 'entryGone' }, 410) : json({ ok: true, queued: false }));
  assert.deepEqual(await read(), [['saved', undefined], ['saved', 'entryGone']]); const before = asked.length;
  assert.deepEqual([await read(), asked.length, asked.some((b) => 'text' in b)], [[['saved', undefined], ['saved', 'entryGone']], before, false]);
  assert.deepEqual(shape(await a.done({ exchangeId: ID(2), message: 'message 2' })), ['words_failed:entryGone', 'done']);
});

test('words the Diary never got are shown as not saved, and sending them again saves them', async (t) => {
  const never = () => json({ code: 'notSaved' }, 409); const back = async (a, n = 1) => { const r = await a.done({ exchangeId: ID(n), message: `message ${n}` }); const row = a.rows().find((x) => x.id === ID(n)); assert.deepEqual([shape(r).at(0), shape(r).slice(-2), row.words.state, row.state, a.svc.file.filter((e) => e.xid === ID(n)).length], ['saved:words', ['saved:summary', 'done'], 'saved', 'complete', 1]); };
  const wait = (a) => { a.svc.words = (b) => { if (b.ask) return never(); a.svc.file.push({ xid: b.id, me: b.text, note: '' }); return json({ ok: true, xid: b.id, queued: true }, 202); }; };
  // Seen when the day is read, with an answer and without one.
  const a = mk(t); wait(a); a.svc.summary = () => json({}, 503); await a.done({ message: 'message 1' }); a.svc.answer = () => json({}, 502); await a.done({ exchangeId: ID(2), message: 'message 2' }); a.svc.file = [];
  const { exchanges } = (await a.done({ read: true })).body; await a.quiet();
  assert.deepEqual(exchanges.map((e) => [e.message, e.words, e.state, e.content]), [['message 1', { state: 'failed', code: 'notSaved' }, 'failed', ANSWER], ['message 2', { state: 'failed', code: 'notSaved' }, 'failed', '']]);
  const calls = a.svc.calls.length; for (const [fn] of a.timers.splice(0)) fn(); await a.quiet(); assert.equal(a.svc.calls.length, calls, 'no summary is tried for words that are not there');
  a.svc.words = null; a.svc.summary = null; a.svc.answer = ANSWER; const answers = a.svc.asked('answer'); await back(a, 1); assert.equal(a.svc.asked('answer'), answers, 'his answer is there already'); await back(a, 2);
  // Seen by the summary, and by the answer.
  const b = mk(t); wait(b); b.svc.summary = () => { b.svc.file = []; return never(); }; assert.deepEqual(shape(await b.done({ message: 'message 1' })).slice(-2), ['words_failed:notSaved', 'done']);
  assert.deepEqual([b.rows()[0].words.state, b.rows()[0].content, b.timers.length], ['failed', ANSWER, 0]); b.svc.words = null; b.svc.summary = null; await back(b);
  const c = mk(t); wait(c); c.svc.answer = () => { c.svc.file = []; return new Response('data: {"type":"error","code":"notSaved"}\n\n', { headers: { 'Content-Type': 'text/event-stream' } }); };
  assert.deepEqual([shape(await c.done({ message: 'message 1' })).slice(-2), c.rows()[0].words.state], [['answer_failed:notSaved', 'done'], 'failed']); c.svc.words = null; c.svc.answer = ANSWER; await back(c);
});

test('what the model thinks reaches neither the page nor the record nor a log', async (t) => {
  const a = mk(t); const said = []; for (const name of ['log', 'warn', 'error', 'info']) t.mock.method(console, name, (...x) => said.push(x.join(' ')));
  const thought = 'Weighing whether the lantern keeper lied'; const say = (...events) => () => new Response(events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { headers: { 'Content-Type': 'text/event-stream' } });
  const written = []; const write = fs.writeFileSync; t.mock.method(fs, 'writeFileSync', (file, data, ...o) => { written.push(String(data)); return write(file, data, ...o); });
  a.svc.answer = say({ type: 'status', text: 'Generating companion response…' }, { type: 'reasoning', text: thought }, { type: 'delta', text: ANSWER, reasoning: thought }, { type: 'diary', reply: ANSWER, reasoning: thought, truncated: false }, { type: 'done' });
  const one = await a.done({}); assert.equal(a.rows()[0].content, ANSWER);
  a.svc.answer = say({ type: 'reasoning', text: thought }, { type: 'error', code: 'modelFailed', reason: 'length_cap', text: thought }); const two = await a.done({ exchangeId: ID(2), message: 'two' });
  assert.equal(JSON.stringify([one.events, two.events, a.rows(), written, said]).includes('lantern'), false);
  // Words that turn out to have been thought are taken back at once, on the page and in the record.
  a.svc.answer = say({ type: 'delta', text: thought }, { type: 'answer', text: '' }, { type: 'delta', text: ANSWER }, { type: 'diary', reply: ANSWER, truncated: false }, { type: 'done' });
  const three = await a.done({ exchangeId: ID(3), message: 'three' }); const back = three.events.findIndex((e) => e.type === 'answer' && e.text === '');
  assert.ok(back > 0); assert.equal(JSON.stringify([three.events.slice(back), a.rows()]).includes('lantern'), false);
});

const HIM = '11111111-1111-4111-8111-111111111111', HER = '22222222-2222-4222-8222-222222222222', THIRD = '33333333-3333-4333-8333-333333333333';
test('the switch takes every account, some accounts, or nobody; a slip is nobody', () => {
  for (const id of [HIM, HER]) assert.equal(talkFor('1', id), true);
  assert.deepEqual([HIM, HER, THIRD].map((id) => talkFor(`${HIM},${HER}`, id)), [true, true, false]); assert.equal(talkFor(HIM, HIM), true);
  for (const value of [undefined, null, '', '0', 'on', 'true', '*', 'all', ',', `${HIM},`, `,${HIM}`, `${HIM},,${HER}`, `${HIM}, ${HER}`, ` ${HIM}`, `${HIM}\n`, `${HIM};${HER}`, `1,${HIM}`, `${HIM},1`, `${HIM},x`, `${HIM.slice(0, -1)}`, `${HIM}0`, 'A'.repeat(8) + HIM.slice(8), `${HIM},${HER.slice(1)}`]) assert.equal(talkFor(value, HIM), false, JSON.stringify(value));
  for (const id of [undefined, null, '', '1', HIM.slice(0, 8), `${HIM},${HER}`, {}]) assert.equal(talkFor(`${HIM},${HER}`, id), false);
  // The start says how many, never who.
  const said = [undefined, '', '1', HIM, `${HIM},${HER}`, `${HIM},${HIM}`, `${HIM},x`, 'on'].map(talkCount);
  assert.deepEqual(said, ['0 accounts', '0 accounts', 'everybody', '1 account', '2 accounts', '1 account', '0 accounts (NOEVIA_DIARY_TALK is not understood)', '0 accounts (NOEVIA_DIARY_TALK is not understood)']);
  // The release kit allows exactly the same values.
  const row = fs.readFileSync(['../..', '../../..'].map((up) => path.resolve(__dirname, up, 'deploy/release-kit/web-switches.txt')).find((f) => fs.existsSync(f)), 'utf8').split('\n').find((l) => l.startsWith('NOEVIA_DIARY_TALK ')).split(' '); const kit = new RegExp(row[1]);
  assert.equal(row.length, 3); for (const [value, ok] of [['1', true], [HIM, true], [`${HIM},${HER}`, true], ['', false], ['0', false], ['11', false], [`${HIM},`, false], [`1,${HIM}`, false], [`${HIM}, ${HER}`, false]]) assert.equal(kit.test(value), ok, value);
});

test('two accounts in one process, one of them on the list; and after a restart with another list', async (t) => {
  t.after(() => { process.env.NOEVIA_DIARY_TALK = '1'; }); process.env.NOEVIA_DIARY_TALK = HIM;
  const as = (id, more = {}) => app(t, { user: id, ...more }); const him = as(HIM), her = as(HER);
  const [mine, hers] = await Promise.all([him.ask({ exchangeId: ID(1) }), her.ask({ exchangeId: ID(1) })]);
  assert.deepEqual([shape(mine).at(-1), hers.refused.status, hers.refused.body.code], ['done', 409, 'off']);
  assert.deepEqual([(await him.ask({ probe: true })).refused.body.wordsFirst, (await her.ask({ probe: true })).refused.body], [true, { wordsFirst: false, wordsRoute: false, why: 'off' }]);
  for (const body of [{ read: true }, { stop: true }, { follow: true }]) assert.deepEqual([(await her.ask(body)).refused.body.code], ['off']);
  assert.deepEqual([her.svc.calls.length, fs.readdirSync(her.dir)], [0, []], 'her Diary was not touched'); assert.equal(him.svc.file.length, 1);
  // The list names her now. What he wrote stays: the entry in the file, the record with the whole answer.
  him.svc.summary = () => json({}, 502); await him.ask({ exchangeId: ID(2), message: 'no summary yet' }); const kept = JSON.stringify(rows({ dir: him.dir }, DAY)); const file = JSON.stringify(him.svc.file); const calls = him.svc.calls.length;
  process.env.NOEVIA_DIARY_TALK = HER; const later = as(HIM, { svc: him.svc, dir: him.dir }); him.svc.summary = null;
  assert.equal((await later.ask({ exchangeId: ID(3), message: 'x' })).refused.body.code, 'off'); await later.resume();
  assert.deepEqual([JSON.stringify(rows({ dir: him.dir }, DAY)), JSON.stringify(him.svc.file), him.svc.calls.length], [kept, file, calls]);
  assert.equal(shape(await as(HER, { svc: her.svc, dir: her.dir }).ask({})).at(-1), 'done');
  // And on it again: he goes on where he was, and the missing summary is made.
  process.env.NOEVIA_DIARY_TALK = `${HER},${HIM}`; const again = as(HIM, { svc: him.svc, dir: him.dir }); assert.equal((await again.ask({ read: true })).refused.body.exchanges.length, 2);
  await again.ask({ exchangeId: ID(2), message: 'no summary yet' }); assert.equal(rows({ dir: him.dir }, DAY).find((r) => r.id === ID(2)).summary.state, 'saved');
});

test('busy stands in the record while it lasts, also for a page opened meanwhile, and is taken back once the model thinks', async (t) => {
  const a = mk(t); let out; const enc = new TextEncoder(); const say = (e) => out.enqueue(enc.encode(`data: ${JSON.stringify(e)}\n\n`));
  a.svc.answer = () => new Response(new ReadableStream({ start: (c) => { out = c; } }), { headers: { 'Content-Type': 'text/event-stream' } });
  const first = a.done({}); await until(() => out); const code = () => a.rows()[0].answer.code;
  say({ type: 'status', code: 'thinking', text: 'x' }); say({ type: 'status', code: 'busyModel', text: 'busy' }); await until(() => code() === 'busyModel');
  const second = a.done({ follow: true }); await new Promise((r) => setTimeout(r, 50));
  say({ type: 'status', code: 'thinking', text: 'x' }); await until(() => !code()); assert.equal(a.rows()[0].answer.state, 'running');
  say({ type: 'status', code: 'busyModel', text: 'busy' }); await until(() => code() === 'busyModel');
  say({ type: 'delta', text: ANSWER }); await until(() => !code()); say({ type: 'diary', reply: ANSWER, truncated: false }); say({ type: 'done' }); out.close();
  const told = (r) => r.events.filter((e) => e.type === 'status').map((e) => e.code);
  assert.deepEqual([told(await first), told(await second)], [['busyModel', 'thinking', 'busyModel', 'thinking'], ['busyModel', 'thinking', 'busyModel', 'thinking']]);
  assert.deepEqual(a.rows()[0].answer, { state: 'complete', by: 'companion', shortened: false });
});

test('a busy model is said to be busy while he waits, and the answer comes', async (t) => {
  const a = mk(t); const say = (...events) => () => new Response(events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { headers: { 'Content-Type': 'text/event-stream' } });
  a.svc.answer = say({ type: 'status', text: 'Generating companion response…' }, { type: 'status', code: 'busyModel', text: 'Just a moment, the model is busy.' }, { type: 'status', code: 'x y', text: 'z' }, { type: 'delta', text: ANSWER }, { type: 'diary', reply: ANSWER, truncated: false }, { type: 'done' });
  const r = await a.done({}); assert.deepEqual(r.events.filter((e) => e.type === 'status').map((e) => e.code), [undefined, 'busyModel', undefined, 'thinking']);
  assert.deepEqual([shape(r).at(-1), a.rows()[0].answer.state], ['done', 'complete']);
});
