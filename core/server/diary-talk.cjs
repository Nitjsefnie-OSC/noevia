'use strict';
// The Diary as a conversation: POST /api/chat { spaceId: 'diary', save: 'words-first' }. Code alone decides what is saved,
// when and how; the model writes an answer and a note, nothing else. In this order, each step written down before the next:
//   1. the record (diary-conversations/<day>/<id>.json) with the person's message
//   2. the words into the day's file, exactly as typed (Diary service /api/entries/words). Not kept: no model is asked.
//   3. the answer, streamed (/api/entries/answer). The record keeps all of it, without an end date.
//   4. a short note of it under the words (/api/entries/summary)
// The same id again makes only what is missing; while it runs, a second caller follows the first. A missing note is made up
// for here, with growing gaps, and after a restart (resumeNotes). The service's old address is never used on this path, so a
// service that doesn't know these three can save nothing the old way: it answers 404 and the caller is told.
// Only the Diary's own service is spoken to: no provider, no route, no other model is within reach of this module.
const fs = require('node:fs');
const path = require('node:path');
const { atomicJson } = require('./workspace.cjs');
const { hold, release, runs, validDay } = require('./diary-jobs.cjs');
const { readCappedJson } = require('./http.cjs');
const { relayableToken } = require('./diary-stream.cjs');

const SAVE = 'words-first';
const TEXT_MAX = 100_000;
const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d{1,6})?)?(Z|[+-]\d{2}:\d{2})$/;
const NOTE_GAPS_MS = [30_000, 2 * 60_000, 10 * 60_000, 60 * 60_000, 6 * 60 * 60_000];
const ANSWER_LIMIT_MS = 15 * 60_000;
const HISTORY_TURNS = 8;
// An evening goes on after midnight: while the last answered message of the day before is younger than this, the talk of the
// new day is filled up with that evening's, to HISTORY_TURNS in all. Fixed here; nothing in a request changes either.
const EVENING_MS = 3 * 60 * 60_000;
const RECENT_DAYS = 7;
const ASK_MS = 3000;
// After the last gap a note is tried once a day at most, and only when something opens its day.
const NOTE_LATER_MS = 24 * 60 * 60_000;
// The account is busy (another write, for as long as the service waits): the words are tried again here, with the same id.
const BUSY_GAP_MS = 2000, BUSY_TRIES = 5;
// The service checks only a few signatures at once and refuses the next with 401 though it is right. `call` signs anew each time.
const SIGN_TRIES = 4;

const WORDS = {
  storageAway: 'The Diary storage did not take the words. They are not saved yet.',
  busy: 'The Diary is busy. The words are not saved yet.',
  answerBusy: 'The Diary is busy, so no answer came. The words are saved.',
  serviceTooOld: 'The Diary service is too old for this; nothing was saved.',
  storageLogin: 'The Diary storage refused the saved login. The words are not saved yet.',
  modelFailed: 'No answer came. The words are saved.',
  waiting: 'Just a moment, the model is busy.',
  thinking: 'The model has read it and is thinking.',
  busyModel: 'The model was busy the whole time, so no answer came. The words are saved.',
  modelNotServed: 'The model the Diary is set to is not there. The words are saved.',
  contextFailed: 'The Diary could not be read for an answer. The words are saved.',
  companionAway: 'The Diary companion did not answer. The words are saved.',
  stopped: 'Stopped. The words are saved.',
  summaryFailed: 'The summary could not be made yet. Words and answer are kept.',
  entryGone: 'The entry is no longer in the Diary.',
  notSaved: 'The words are not in the Diary. They are kept here and can be sent again.',
};

const refusal = (status, code, error) => Object.assign(new Error(error), { status, code });

function readRow(file) {
  try { return JSON.parse(fs.readFileSync(file, 'utf8')); } catch (e) {
    if (e.code === 'ENOENT') return null;
    throw refusal(500, 'recordUnreadable', 'The record of this message cannot be read; nothing was changed.');
  }
}

/** `call(path, payload, { signal })`, given with each request, posts to the Diary service as the account that asked. */
function createDiaryTalk({ now = Date.now, setTimer = setTimeout, gaps = NOTE_GAPS_MS, log = console.warn, pause = (ms) => new Promise((r) => { setTimeout(r, ms); }), background = () => undefined, enter = () => undefined } = {}) {
  /** Exchanges that run in this process, by the file of their record. */
  const live = new Map();
  /** Missing notes that wait for their next try, by file; accounts whose missing notes are being made. */
  const waiting = new Set(), making = new Set();

  const fileOf = (dir, day, id) => path.join(dir, 'diary-conversations', day, `${id}.json`);

  /** What the page sent, checked; throws what to refuse it with. */
  function asked(body) {
    const { exchangeId: id, entryDay: day, entryTime: time, message } = body;
    if (typeof id !== 'string' || !ID.test(id)) throw refusal(400, 'invalid', 'exchangeId must be a lowercase UUID v4.');
    if (!validDay(day)) throw refusal(400, 'invalid', 'entryDay must be a day.');
    if (body.stop === true || body.follow === true) return { id, day };
    if (typeof time !== 'string' || !TIME.test(time) || Number.isNaN(Date.parse(time)) || day > time.slice(0, 10)) throw refusal(400, 'invalid', 'entryTime must be a time with its offset, not before entryDay.');
    if (typeof message !== 'string' || !message.trim()) throw refusal(400, 'invalid', 'message required');
    if (/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/.test(message)) throw refusal(400, 'invalid', 'message holds half a character');
    if (message.length > TEXT_MAX) throw Object.assign(refusal(413, 'tooLong', 'The message is too long.'), { max: TEXT_MAX });
    return { id, day, time, message };
  }

  /** All records of messages of a day, in the order they were sent; also those from before this way of saving. */
  function recordsOf(dir, day) {
    let names;
    try { names = fs.readdirSync(path.join(dir, 'diary-conversations', day)); } catch (e) { if (e.code === 'ENOENT') return []; throw e; }
    return names.filter((n) => /^[a-zA-Z0-9-]{16,80}\.json$/.test(n)).map((n) => { try { return readRow(fileOf(dir, day, n.slice(0, -5))); } catch { return null; } })
      .filter((r) => r && r.kind !== 'preparation' && typeof r.id === 'string').sort((a, b) => a.startedAt - b.startedAt || (a.id < b.id ? -1 : 1));
  }
  const dayRows = (dir, day) => recordsOf(dir, day).filter((r) => r.save === SAVE && ID.test(r.id));

  /** The talk so far: answered messages only, the newest last. The service holds each against the file: his words as they
   *  stand there now, and nothing of an entry that is gone. It goes to the model and into no record and no file. */
  function soFar(dir, row) {
    const answered = (day) => dayRows(dir, day).filter((r) => r.id !== row.id && r.startedAt <= row.startedAt && r.answer?.state === 'complete' && r.content && r.words?.code !== 'entryGone');
    const today = answered(row.day).slice(-HISTORY_TURNS);
    const free = HISTORY_TURNS - today.length;
    let evening = [];
    if (free > 0 && row.entryTime.slice(0, 10) === row.day) { // not for a message he puts on an older day
      evening = answered(new Date(Date.parse(`${row.day}T12:00:00Z`) - 24 * 60 * 60_000).toISOString().slice(0, 10)).filter((r) => String(r.entryTime).slice(0, 10) === r.day); // nor what was put there later
      const age = evening.length ? now() - evening.at(-1).startedAt : Infinity;
      evening = age >= 0 && age < EVENING_MS ? evening.slice(-free) : [];
    }
    return [...evening, ...today].map((r) => ({ id: r.id, day: r.day, user: r.corrected || r.message, assistant: r.content }));
  }

  function newRow({ id, day, time, message }) {
    return { id, day, kind: 'capture', save: SAVE, diary: true, message, entryTime: time, startedAt: now(), state: 'running',
      words: { state: 'pending' }, answer: { state: 'none' }, summary: { state: 'none' }, content: '' };
  }

  const done = (row) => ['saved', 'gone'].includes(row.summary.state);
  /** Someone waits for an answer of this account: no missing note is made meanwhile. */
  const answering = (dir) => [...live.values()].some((job) => job.dir === dir && job.answers && !job.answered);
  /** How long until a missing note may be tried again. */
  function dueIn(row) {
    const { tries = 0, at } = row.summary;
    return tries && at ? Math.max(0, at + (gaps[tries - 1] ?? NOTE_LATER_MS) - now()) : 0;
  }

  /** One exchange at work. `emit` reaches everyone who follows it. */
  function begin(dir, file, row, call, diagnose, answers = true) {
    const job = { dir, file, row, call, diagnose, answers, answered: row.answer.state === 'complete', followers: new Set(), stop: null, stopped: false };
    const rel = `${row.day}/${row.id}.json`;
    live.set(file, job);
    try {
      hold(dir, rel);
      // From the first byte: whoever ever names this exchange as a chat finds it marked as the Diary (diary-scope.cjs diaryUse).
      require('./diary-scope.cjs').markDiaryTouched(dir, row.id);
      row.state = 'running';
      if (row.answer.state !== 'complete') Object.assign(row, { answer: { state: 'none' }, content: '' }); // half an answer from before is none
      save(job);
    } catch (e) { live.delete(file); release(dir, rel); throw e; }
    // An answer goes on when the page is closed, so the engine's maintenance is told of it here and not only by the request.
    let leave; if (answers) try { leave = enter(); } catch { /* maintenance is waiting; the request that brought it is counted */ }
    job.end = () => { live.delete(file); release(dir, rel); leave?.(); };
    return job;
  }

  function save(job) { job.row.updatedAt = now(); atomicJson(job.file, job.row); job.savedAt = now(); }
  function emit(job, event) { for (const f of [...job.followers]) f(event); }

  /** Everyone who follows is told how it ended, and let go. */
  function letGo(job, event) { if (event) emit(job, event); emit(job, { type: 'done' }); job.followers.clear(); }

  /** Words, answer, note: what is missing of them. Never throws; what fails is in the record and told. */
  async function run(job, { tried = false } = {}) {
    const { row } = job;
    try {
      if (row.words.state !== 'saved' && !tried) await words(job, BUSY_TRIES);
      if (!['saved', 'queued'].includes(row.words.state) || row.words.code === 'entryGone') return;
      if (row.answer.state !== 'complete') await answerIt(job);
      job.answered = true;
      if (row.answer.state === 'complete' && !done(row)) await note(job);
    } catch (e) {
      // A record that cannot be written: what is in the Diary stays; the next try finds the last state that could be.
      log(`[diary] an exchange stopped early (${e?.code || e?.name || 'error'})`);
      emit(job, { type: row.answer.state === 'complete' ? 'summary_failed' : 'answer_failed', code: 'interrupted', text: WORDS.companionAway });
    } finally {
      row.state = row.words.state === 'failed' || row.answer.state !== 'complete' ? 'failed' : 'complete';
      try { save(job); } catch { /* the next start reads it as interrupted */ }
      job.end();
      letGo(job);
    }
    if (row.answer.state === 'complete' && row.summary.state === 'failed') later(job);
  }

  /** A POST to the service; refused with 401 it is signed anew and sent again, a few times. A 401 that stays means busy. */
  async function signed(job, route, payload, options) {
    for (let n = 1; ; n++) {
      const r = await job.call(route, payload, options);
      if (r.status !== 401 || n >= SIGN_TRIES || job.stopped) return r;
      try { await r.body?.cancel?.(); } catch { /* gone */ }
      await pause(100 + Math.floor(Math.random() * 200));
    }
  }
  /** One POST to the service, as { status, body }; status 0 without a connection. Busy: the same again, `tries` times. */
  async function post(job, route, payload, limit, tries = 1) {
    for (let n = 1; ; n++) {
      let status = 0, body = null;
      try { const r = await signed(job, route, payload); status = r.status; body = await readCappedJson(r, limit).catch(() => null); } catch { /* no connection */ }
      if (status === 401) { status = 503; body = { code: 'busy' }; }
      if (!(status === 503 && body?.code === 'busy') || n >= tries || job.stopped) return { status, body };
      await pause(BUSY_GAP_MS);
    }
  }

  async function words(job, tries = 1) {
    const { row } = job;
    const { status, body } = await post(job, '/api/entries/words', { id: row.id, text: row.message, entryDay: row.day, entryTime: row.entryTime }, 64 * 1024, tries);
    if (status === 404) { row.words = { state: 'failed', code: 'serviceTooOld' }; return; }
    if ((status === 200 || status === 202) && body?.ok === true && body.xid === row.id) {
      row.words = { state: body.queued ? 'queued' : 'saved', ...(typeof body.hash === 'string' ? { hash: body.hash } : {}) };
      save(job);
      emit(job, { type: 'saved', part: 'words', xid: row.id, queued: body.queued === true });
      return;
    }
    // Written once and no longer there: he deleted it, and nothing writes it again.
    if (status === 410) { row.words = { state: 'saved', code: 'entryGone' }; if (row.answer.state === 'complete') row.summary = { state: 'gone', code: 'entryGone' }; save(job); } else {
      const busy = status === 503 && body?.code === 'busy';
      row.words = { state: 'failed', code: status === 424 ? 'storageLogin' : busy ? 'busy' : 'storageAway' };
      if (busy && tries === 1) return; // tried again in a moment, told then
    }
    emit(job, { type: 'words_failed', xid: row.id, code: row.words.code, text: WORDS[row.words.code] });
  }

  async function answerIt(job, turn = 1) {
    const { row } = job;
    const failed = (code, reason) => {
      row.answer = { state: code === 'stopped' ? 'stopped' : 'failed', code, ...(reason ? { reason } : {}) };
      save(job);
      emit(job, { type: 'answer_failed', code, ...(reason ? { reason } : {}), text: WORDS[code === 'busy' ? 'answerBusy' : code] });
    };
    if (job.stopped) return failed('stopped');
    job.stop = new AbortController();
    const limit = setTimeout(() => job.stop.abort(), ANSWER_LIMIT_MS);
    limit.unref?.();
    row.answer = { state: 'running', by: 'companion' }; row.content = '';
    save(job);
    let stage = 'context', whole = null, error = null;
    try {
      const r = await signed(job, '/api/entries/answer', { id: row.id, text: row.message, talk: soFar(job.dir, row), entryDay: row.day, entryTime: row.entryTime }, { signal: job.stop.signal });
      if (!r.ok || !r.body) { try { await r.body?.cancel?.(); } catch { /* gone */ } error = { code: r.status === 424 || r.status === 428 ? 'contextFailed' : r.status === 401 || r.status === 503 ? 'busy' : 'companionAway' }; }
      else for await (const event of events(r.body)) {
        const busy = event.type === 'status' && event.code === 'busyModel';
        const taken = event.code === 'thinking' || ['delta', 'answer', 'diary'].includes(event.type);
        // Busy stands in the record as long as it lasts, for a page that is opened meanwhile.
        if (busy && !row.answer.code) { row.answer.code = 'busyModel'; save(job); }
        if (taken && row.answer.code) { delete row.answer.code; save(job); emit(job, { type: 'status', code: 'thinking', text: WORDS.thinking }); }
        if (event.code === 'thinking') continue;
        if (event.type === 'status') { if (event.text === 'Generating companion response…') stage = 'model'; emit(job, { type: 'status', text: String(event.text || '').slice(0, 1000), ...(busy ? { code: 'busyModel' } : {}) }); }
        else if (event.type === 'delta' && typeof event.text === 'string') { row.content += event.text; emit(job, { type: 'delta', text: event.text }); if (now() - job.savedAt >= 500) save(job); }
        else if (event.type === 'answer' && typeof event.text === 'string' && event.text !== row.content) { row.content = event.text; save(job); emit(job, { type: 'answer', text: event.text }); } // replaces all so far
        else if (event.type === 'diary' && typeof event.reply === 'string') whole = event;
        else if (event.type === 'error') error = { code: ['entryGone', 'notSaved', 'busy', 'busyModel', 'modelNotServed'].includes(event.code) ? event.code : event.code === 'contextUnavailable' || stage === 'context' ? 'contextFailed' : 'modelFailed', reason: relayableToken(event.reason) ? event.reason : undefined };
        else if (event.type === 'done') break;
      }
    } catch { error ??= { code: 'companionAway' }; } finally { clearTimeout(limit); }
    if (job.stopped) return failed('stopped');
    if (!whole || error) {
      error ??= { code: 'companionAway' };
      if (error.code === 'modelFailed' && !error.reason && job.diagnose) { try { if ((await job.diagnose())?.code === 'modelNotServed') error = { code: 'modelNotServed' }; } catch { /* the plain reason stands */ } }
      if (error.code === 'busy' && turn < BUSY_TRIES) { await pause(BUSY_GAP_MS); return answerIt(job, turn + 1); }
      if (error.code === 'notSaved') row.words = { state: 'failed', code: 'notSaved' };
      return failed(error.code, error.reason);
    }
    // The service's last word is the answer, without the log line and without a note about its length.
    if (whole.reply !== row.content) { row.content = whole.reply; emit(job, { type: 'answer', text: whole.reply }); }
    // He had corrected the entry: the service asked with the words as they stand in the file, and says which.
    if (typeof whole.words === 'string') row.corrected = whole.words;
    row.answer = { state: 'complete', by: 'companion', shortened: whole.truncated === true };
    save(job);
    emit(job, { type: 'answered', by: 'companion', shortened: row.answer.shortened });
  }

  async function note(job, late = false) {
    const { row } = job;
    const tries = (row.summary.tries || 0) + 1;
    row.summary = { ...row.summary, state: 'running', at: now() }; save(job);
    const { status, body } = await post(job, '/api/entries/summary', { id: row.id, answer: row.content, entryDay: row.day, entryTime: row.entryTime, ...(row.words.hash ? { hash: row.words.hash } : {}), ...(late ? { later: true } : {}) }, 256 * 1024);
    if (status === 200 && body?.ok === true && typeof body.text === 'string') {
      row.summary = { state: 'saved', text: body.text, edited: body.edited === true };
      if (row.words.state !== 'saved') row.words = { ...row.words, state: 'saved' };
      save(job);
      emit(job, { type: 'saved', part: 'summary', xid: row.id, text: body.text, edited: row.summary.edited });
      return;
    }
    if (status === 409 && body?.code === 'notSaved') { // nothing to put it under until he sends the words again
      row.words = { state: 'failed', code: 'notSaved' }; row.summary = { state: 'none' };
      save(job);
      emit(job, { type: 'words_failed', xid: row.id, code: 'notSaved', text: WORDS.notSaved });
      return;
    }
    const code = status === 410 ? 'entryGone' : 'summaryFailed';
    row.summary = { state: status === 410 ? 'gone' : 'failed', code, tries, at: now() };
    save(job);
    emit(job, { type: 'summary_failed', code, text: WORDS[code] });
  }

  /** The note once more by itself, later each time. After the last gap a restart or an opened day goes on with it. */
  function later({ dir, file, call }) {
    const row = readRow(file);
    if (gaps[(row?.summary?.tries || 1) - 1] !== undefined) wait(dir, file, call, dueIn(row));
  }
  function wait(dir, file, call, ms) {
    if (waiting.has(file)) return;
    waiting.add(file);
    const timer = setTimer(() => { waiting.delete(file); void retryNote(dir, file, call); }, ms);
    timer?.unref?.();
  }
  /** One try of a missing note. His message goes first, and so does the engine's maintenance: then it waits once more. */
  async function retryNote(dir, file, call) {
    if (live.has(file)) return;
    let door = null;
    try {
      const row = readRow(file);
      if (row?.save !== SAVE || row.answer?.state !== 'complete' || row.words?.state === 'failed' || done(row)) return;
      if (answering(dir)) return wait(dir, file, call, gaps[0] ?? 30_000);
      try { door = background(); } catch { return wait(dir, file, call, gaps[0] ?? 30_000); }
      const job = begin(dir, file, row, (route, body, o) => call(route, body, { ...o, ...(door?.signal ? { signal: door.signal } : {}) }), null, false);
      try { await note(job, true); } catch (e) { log(`[diary] an exchange stopped early (${e?.code || e?.name || 'error'})`); }
      row.state = row.words.state === 'failed' ? 'failed' : 'complete';
      // Interrupted for the engine's maintenance: that was no try.
      if (door?.signal?.aborted && row.summary.state === 'failed') row.summary = { ...row.summary, tries: row.summary.tries - 1 };
      try { save(job); } finally { job.end(); letGo(job); }
      if (row.summary.state === 'failed') { if (door?.signal?.aborted) wait(dir, file, call, gaps[0] ?? 30_000); else later({ dir, file, call }); }
    } catch (e) { log(`[diary] a missing summary could not be tried again (${e?.code || e?.name || 'error'})`); } finally { door?.leave(); }
  }

  /** After a start: the notes that are missing from the last days, one after the other. For one account, in its own context. */
  async function resumeNotes(dir, call, days = RECENT_DAYS) {
    let found = [];
    try { found = fs.readdirSync(path.join(dir, 'diary-conversations')).filter(validDay).sort().slice(-days); } catch { /* no talk yet */ }
    for (const day of found) await makeNotes(dir, dayRows(dir, day), call, true);
  }
  /** The missing notes among some records: those that are due, one after the other. `again`: the others get their timer back. */
  async function makeNotes(dir, among, call, again = false) {
    for (const row of among) {
      const file = fileOf(dir, row.day, row.id);
      if (row.answer?.state !== 'complete' || row.words?.state === 'failed' || done(row) || waiting.has(file)) continue;
      const ms = dueIn(row);
      if (ms === 0) await retryNote(dir, file, call);
      else if (again && gaps[row.summary.tries - 1] !== undefined) wait(dir, file, call, ms);
    }
  }
  /** Words that waited for the storage: do they stand in the Diary by now, or has he deleted them since? Asked only, nothing
   *  is written there. No answer in a moment: the record stays as it is. */
  async function askWaiting(dir, row, call) {
    const file = fileOf(dir, row.day, row.id);
    let status = 0;
    try { const r = await call('/api/entries/words', { ask: true, id: row.id, entryDay: row.day, entryTime: row.entryTime }, { signal: AbortSignal.timeout(ASK_MS) }); status = r.status; await r.body?.cancel?.(); } catch { /* not known */ }
    if (live.has(file) || ![200, 409, 410].includes(status)) return row;
    const now = readRow(file);
    if (now?.words?.state !== 'queued') return now || row;
    now.words = status === 409 ? { state: 'failed', code: 'notSaved' } : { state: 'saved', ...(status === 410 ? { code: 'entryGone' } : {}) };
    if (status === 409) now.state = 'failed';
    if (status === 410 && now.answer.state === 'complete') now.summary = { state: 'gone', code: 'entryGone' };
    atomicJson(file, now);
    return now;
  }

  /** A day was opened: its missing notes, behind the answer to the page. */
  async function opened(dir, among, call) {
    if (making.has(dir)) return;
    making.add(dir);
    try { await makeNotes(dir, among, call, true); } finally { making.delete(dir); }
  }

  /** A caller joins: everything so far, then what comes. Resolves when the exchange has ended or the caller has gone. */
  function follow(job, res, wire) {
    return new Promise((resolve) => {
      const { row } = job;
      const send = (event) => { if (!res.destroyed && !res.writableEnded) res.write(wire.frame(event)); if (event.type === 'done') leave(); };
      const leave = () => { job.followers.delete(send); res.off('close', leave); resolve(); };
      res.on('close', leave);
      so_far(row, send);
      job.followers.add(send);
    });
  }
  function so_far(row, send) {
    if (['saved', 'queued'].includes(row.words.state) && row.words.code !== 'entryGone') send({ type: 'saved', part: 'words', xid: row.id, queued: row.words.state === 'queued' });
    if (row.answer.state === 'running' && row.answer.code === 'busyModel') send({ type: 'status', code: 'busyModel', text: WORDS.waiting });
    if (row.content && ['running', 'complete'].includes(row.answer.state)) send({ type: 'answer', text: row.content });
    if (row.answer.state === 'complete') send({ type: 'answered', by: row.answer.by, shortened: row.answer.shortened === true });
    if (row.summary.state === 'saved') send({ type: 'saved', part: 'summary', xid: row.id, text: row.summary.text, edited: row.summary.edited === true });
    if (row.summary.state === 'gone') send({ type: 'summary_failed', code: 'entryGone', text: WORDS.entryGone });
  }

  /** POST /api/chat with `save`. `wire` writes the event stream; `json` a refusal before it. */
  async function handle({ res, body, dir, json, wire, call, diagnose, probe, on }) {
    try {
      if (body.save !== SAVE) throw refusal(400, 'invalid', 'Unknown way of saving.');
      if (body.probe === true) {
        const why = !on ? 'off' : (await probe()) ? null : 'serviceTooOld';
        return json(res, 200, { wordsFirst: !why, wordsRoute: false, ...(why ? { why } : {}) });
      }
      if (!on) throw refusal(409, 'off', 'The Diary talk is switched off; nothing was saved.');
      if (body.read === true) {
        if (!validDay(body.entryDay)) throw refusal(400, 'invalid', 'entryDay must be a day.');
        const dayOf = await Promise.all(recordsOf(dir, body.entryDay).map((row) => (row.save === SAVE && ID.test(row.id) && row.day === body.entryDay && row.words?.state === 'queued' && !live.has(fileOf(dir, row.day, row.id)) ? askWaiting(dir, row, call) : row)));
        json(res, 200, { exchanges: dayOf.map((row) => (row.state === 'running' && !live.has(fileOf(dir, body.entryDay, row.id)) && !runs(dir, `${body.entryDay}/${row.id}.json`) ? { ...row, state: 'uncertain' } : row)) });
        void opened(dir, dayOf.filter((row) => row.save === SAVE && ID.test(row.id) && row.day === body.entryDay), call).catch((e) => log(`[diary] missing summaries could not be made (${e?.code || e?.name || 'error'})`));
        return undefined;
      }
      const ask = asked(body);
      const file = fileOf(dir, ask.day, ask.id);
      let job = live.get(file);
      if (body.stop === true) {
        const running = !!job && job.row.answer.state !== 'complete';
        if (running) { job.stopped = true; job.stop?.abort(); }
        return json(res, 200, { stopped: running });
      }
      if (body.follow === true) { // looks only: joins what runs, gives back a whole answer, and starts nothing
        const kept = job ? null : readRow(file);
        wire.open();
        if (job) await follow(job, res, wire);
        else {
          const send = (event) => res.write(wire.frame(event));
          if (kept?.save === SAVE && kept.answer.state === 'complete') so_far(kept, send); else send({ type: 'idle' });
          send({ type: 'done' });
        }
        wire.stop();
        if (!res.destroyed) res.end();
        return undefined;
      }
      const row = job ? job.row : readRow(file);
      if (row && (row.save !== SAVE || row.message !== ask.message)) throw refusal(409, 'differentText', 'This id already holds another message.');
      if (!job && (!row || !(row.answer.state === 'complete' && done(row)))) {
        job = begin(dir, file, row || newRow(ask), call, diagnose);
        // The words are tried before the stream opens: a service that doesn't know this way is a plain refusal.
        if (job.row.words.state !== 'saved') {
          const before = job.row.words;
          try { await words(job); } catch (e) { job.end(); letGo(job, { type: 'words_failed', xid: ask.id, code: 'interrupted', text: WORDS.storageAway }); throw e; }
          if (job.row.words.code === 'serviceTooOld') {
            if (row) { Object.assign(job.row, { words: before, state: 'failed' }); save(job); } else fs.rmSync(file, { force: true });
            job.end();
            letGo(job, { type: 'words_failed', xid: ask.id, code: 'serviceTooOld', text: WORDS.serviceTooOld });
            throw refusal(409, 'serviceTooOld', WORDS.serviceTooOld);
          }
        }
        wire.open();
        const followed = follow(job, res, wire);
        const again = job.row.words.code === 'busy'; // the page is told once the tries are over
        if (job.row.words.code && !again) emit(job, { type: 'words_failed', xid: ask.id, code: job.row.words.code, text: WORDS[job.row.words.code] });
        void run(job, { tried: !again });
        await followed;
      } else {
        wire.open();
        if (job) await follow(job, res, wire);
        else { so_far(row, (event) => res.write(wire.frame(event))); res.write(wire.frame({ type: 'done' })); }
      }
      wire.stop();
      if (!res.destroyed) res.end();
    } catch (e) {
      if (!e?.status) throw e;
      return json(res, e.status, { error: e.message, code: e.code, ...(e.max ? { max: e.max } : {}) });
    }
  }

  return { handle, resumeNotes, live };
}

/** The events of the service's stream. A stream that ends inside a frame is an error. */
async function* events(body) {
  const decoder = new TextDecoder();
  let buffer = '';
  for await (const chunk of body) {
    buffer += decoder.decode(chunk, { stream: true });
    for (let end; (end = buffer.indexOf('\n\n')) !== -1; buffer = buffer.slice(end + 2)) {
      const line = buffer.slice(0, end).split('\n').find((l) => l.startsWith('data: '));
      if (!line) continue;
      let event = null;
      try { event = JSON.parse(line.slice(6)); } catch { /* not an event */ }
      if (event && typeof event === 'object') yield event;
    }
  }
  if (buffer.trim()) throw new Error('Incomplete diary stream');
}

const ACCOUNT = '[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}';
const FOR = new RegExp(`^${ACCOUNT}(?:,${ACCOUNT})*$`);
/** NOEVIA_DIARY_TALK: `1` = every account with a Diary, a comma list of account ids = only these, missing = nobody.
 *  Anything else (a slip, an empty part, an id of the wrong form) = nobody, never everybody. */
function talkFor(value, userId) {
  if (value === '1') return true;
  return typeof value === 'string' && typeof userId === 'string' && FOR.test(value) && value.split(',').includes(userId);
}

/** For the log at the start: for how many accounts it is on, never which. */
function talkCount(value) {
  if (value === '1') return 'everybody';
  if (value === undefined || value === '') return '0 accounts';
  return FOR.test(String(value)) ? `${new Set(value.split(',')).size} account${new Set(value.split(',')).size === 1 ? '' : 's'}` : '0 accounts (NOEVIA_DIARY_TALK is not understood)';
}

module.exports = { createDiaryTalk, talkFor, talkCount, SAVE, TEXT_MAX };
