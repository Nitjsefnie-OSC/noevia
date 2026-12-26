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
const { hold, release, validDay } = require('./diary-jobs.cjs');
const { readCappedJson } = require('./http.cjs');
const { relayableToken } = require('./diary-stream.cjs');

const SAVE = 'words-first';
const TEXT_MAX = 100_000;
const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d{1,6})?)?(Z|[+-]\d{2}:\d{2})$/;
const NOTE_GAPS_MS = [30_000, 2 * 60_000, 10 * 60_000, 60 * 60_000, 6 * 60 * 60_000];
const ANSWER_LIMIT_MS = 15 * 60_000;
const HISTORY_TURNS = 8;
const RECENT_DAYS = 7;
// Opening a day tries a missing note once more, whatever the gaps say, but not again for one tried just now: the page reads
// the day over and over while a note is missing.
const OPENED_AGAIN_MS = 10 * 60_000;

const WORDS = {
  storageAway: 'The Diary storage did not take the words. They are not saved yet.',
  storageLogin: 'The Diary storage refused the saved login. The words are not saved yet.',
  modelFailed: 'No answer came. The words are saved.',
  modelNotServed: 'The model the Diary is set to is not there. The words are saved.',
  contextFailed: 'The Diary could not be read for an answer. The words are saved.',
  companionAway: 'The Diary companion did not answer. The words are saved.',
  stopped: 'Stopped. The words are saved.',
  summaryFailed: 'The summary could not be made yet. Words and answer are kept.',
  entryGone: 'The entry is no longer in the Diary.',
};

const refusal = (status, code, error) => Object.assign(new Error(error), { status, code });

function readRow(file) {
  try { return JSON.parse(fs.readFileSync(file, 'utf8')); } catch (e) {
    if (e.code === 'ENOENT') return null;
    throw refusal(500, 'recordUnreadable', 'The record of this message cannot be read; nothing was changed.');
  }
}

/** `call(path, payload, { signal })`, given with each request, posts to the Diary service as the account that asked. */
function createDiaryTalk({ now = Date.now, setTimer = setTimeout, gaps = NOTE_GAPS_MS, log = console.warn } = {}) {
  /** Exchanges that run in this process, by the file of their record. */
  const live = new Map();
  /** Missing notes that wait for their next try, by file; days whose missing notes are being made. */
  const waiting = new Set(), making = new Set();

  const fileOf = (dir, day, id) => path.join(dir, 'diary-conversations', day, `${id}.json`);

  /** What the page sent, checked; throws what to refuse it with. */
  function asked(body) {
    const { exchangeId: id, entryDay: day, entryTime: time, message } = body;
    if (typeof id !== 'string' || !ID.test(id)) throw refusal(400, 'invalid', 'exchangeId must be a lowercase UUID v4.');
    if (!validDay(day)) throw refusal(400, 'invalid', 'entryDay must be a day.');
    if (body.stop === true) return { id, day };
    if (typeof time !== 'string' || !TIME.test(time) || Number.isNaN(Date.parse(time)) || day > time.slice(0, 10)) throw refusal(400, 'invalid', 'entryTime must be a time with its offset, not before entryDay.');
    if (typeof message !== 'string' || !message.trim()) throw refusal(400, 'invalid', 'message required');
    if (message.length > TEXT_MAX) throw Object.assign(refusal(413, 'tooLong', 'The message is too long.'), { max: TEXT_MAX });
    return { id, day, time, message };
  }

  /** The day's records of this way of saving, in the order they were sent. */
  function dayRows(dir, day) {
    let names;
    try { names = fs.readdirSync(path.join(dir, 'diary-conversations', day)); } catch (e) { if (e.code === 'ENOENT') return []; throw e; }
    return names.filter((n) => ID.test(n.slice(0, -5)) && n.endsWith('.json')).map((n) => { try { return readRow(fileOf(dir, day, n.slice(0, -5))); } catch { return null; } })
      .filter((r) => r?.save === SAVE).sort((a, b) => a.startedAt - b.startedAt || (a.id < b.id ? -1 : 1));
  }

  /** The talk of the day so far, as the model is shown it: answered messages only, the newest last. */
  function history(dir, row) {
    return dayRows(dir, row.day).filter((r) => r.id !== row.id && r.startedAt <= row.startedAt && r.answer?.state === 'complete' && r.content)
      .slice(-HISTORY_TURNS).flatMap((r) => [{ role: 'user', content: r.corrected || r.message }, { role: 'assistant', content: r.content }]);
  }

  function newRow({ id, day, time, message }) {
    return { id, day, kind: 'capture', save: SAVE, diary: true, message, entryTime: time, startedAt: now(), state: 'running',
      words: { state: 'pending' }, answer: { state: 'none' }, summary: { state: 'none' }, content: '' };
  }

  const done = (row) => ['saved', 'gone'].includes(row.summary.state);

  /** One exchange at work. `emit` reaches everyone who follows it. */
  function begin(dir, file, row, call, diagnose) {
    const job = { dir, file, row, call, diagnose, followers: new Set(), stop: null, stopped: false };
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
    job.end = () => { live.delete(file); release(dir, rel); };
    return job;
  }

  function save(job) { job.row.updatedAt = now(); atomicJson(job.file, job.row); job.savedAt = now(); }
  function emit(job, event) { for (const f of [...job.followers]) f(event); }

  /** Words, answer, note: what is missing of them. Never throws; what fails is in the record and told. */
  async function run(job, { answer = true, tried = false } = {}) {
    const { row } = job;
    try {
      if (row.words.state !== 'saved' && !tried) await words(job);
      if (!['saved', 'queued'].includes(row.words.state)) return;
      if (row.answer.state !== 'complete' && answer) await answerIt(job);
      if (row.answer.state === 'complete' && !done(row)) await note(job);
    } catch (e) {
      // A record that cannot be written: what is in the Diary stays; the next try finds the last state that could be.
      log(`[diary] an exchange stopped early (${e?.code || e?.name || 'error'})`);
      emit(job, { type: row.answer.state === 'complete' ? 'summary_failed' : 'answer_failed', code: 'interrupted', text: WORDS.companionAway });
    } finally {
      row.state = row.words.state === 'failed' || row.answer.state !== 'complete' ? 'failed' : 'complete';
      try { save(job); } catch { /* the next start reads it as interrupted */ }
      job.end();
      emit(job, { type: 'done' });
      job.followers.clear();
    }
    if (row.answer.state === 'complete' && row.summary.state === 'failed') later(job);
  }

  async function words(job) {
    const { row } = job;
    let status = 0, body = null;
    try {
      const r = await job.call('/api/entries/words', { id: row.id, text: row.message, entryDay: row.day, entryTime: row.entryTime });
      status = r.status; body = await readCappedJson(r, 64 * 1024).catch(() => null);
    } catch { /* no connection: not saved */ }
    if (status === 404) { row.words = { state: 'failed', code: 'serviceTooOld' }; return; }
    if ((status === 200 || status === 202) && body?.ok === true && body.xid === row.id) {
      row.words = { state: body.queued ? 'queued' : 'saved', ...(typeof body.hash === 'string' ? { hash: body.hash } : {}) };
      save(job);
      emit(job, { type: 'saved', part: 'words', xid: row.id, queued: body.queued === true });
      return;
    }
    const code = status === 424 ? 'storageLogin' : 'storageAway';
    row.words = { state: 'failed', code };
    emit(job, { type: 'words_failed', xid: row.id, code, text: WORDS[code] });
  }

  async function answerIt(job) {
    const { row } = job;
    const failed = (code, reason) => {
      row.answer = { state: code === 'stopped' ? 'stopped' : 'failed', code, ...(reason ? { reason } : {}) };
      save(job);
      emit(job, { type: 'answer_failed', code, ...(reason ? { reason } : {}), text: WORDS[code] });
    };
    if (job.stopped) return failed('stopped');
    job.stop = new AbortController();
    const limit = setTimeout(() => job.stop.abort(), ANSWER_LIMIT_MS);
    limit.unref?.();
    row.answer = { state: 'running', by: 'companion' }; row.content = '';
    save(job);
    let stage = 'context', whole = null, error = null;
    try {
      const r = await job.call('/api/entries/answer', { id: row.id, text: row.message, history: history(job.dir, row), entryDay: row.day, entryTime: row.entryTime }, { signal: job.stop.signal });
      if (!r.ok || !r.body) { try { await r.body?.cancel?.(); } catch { /* gone */ } error = { code: r.status === 424 || r.status === 428 ? 'contextFailed' : 'companionAway' }; }
      else for await (const event of events(r.body)) {
        if (event.type === 'status') { if (event.text === 'Generating companion response…') stage = 'model'; emit(job, { type: 'status', text: String(event.text || '').slice(0, 1000) }); }
        else if (event.type === 'delta' && typeof event.text === 'string') { row.content += event.text; emit(job, { type: 'delta', text: event.text }); if (now() - job.savedAt >= 500) save(job); }
        else if (event.type === 'diary' && typeof event.reply === 'string') whole = event;
        else if (event.type === 'error') error = { code: event.code === 'entryGone' ? 'entryGone' : event.code === 'contextUnavailable' || stage === 'context' ? 'contextFailed' : 'modelFailed', reason: relayableToken(event.reason) ? event.reason : undefined };
        else if (event.type === 'done') break;
      }
    } catch { error ??= { code: 'companionAway' }; } finally { clearTimeout(limit); }
    if (job.stopped) return failed('stopped');
    if (!whole || error) {
      error ??= { code: 'companionAway' };
      if (error.code === 'modelFailed' && !error.reason && job.diagnose) { try { if ((await job.diagnose())?.code === 'modelNotServed') error = { code: 'modelNotServed' }; } catch { /* the plain reason stands */ } }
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

  async function note(job) {
    const { row } = job;
    row.summary = { ...row.summary, state: 'running' }; save(job);
    let status = 0, body = null;
    try {
      const r = await job.call('/api/entries/summary', { id: row.id, answer: row.content, entryDay: row.day, entryTime: row.entryTime, ...(row.words.hash ? { hash: row.words.hash } : {}) });
      status = r.status; body = await readCappedJson(r, 256 * 1024).catch(() => null);
    } catch { /* made up for later */ }
    if (status === 200 && body?.ok === true && typeof body.text === 'string') {
      row.summary = { state: 'saved', text: body.text, edited: body.edited === true };
      if (row.words.state === 'queued') row.words.state = 'saved';
      save(job);
      emit(job, { type: 'saved', part: 'summary', xid: row.id, text: body.text, edited: row.summary.edited });
      return;
    }
    const code = status === 410 ? 'entryGone' : 'summaryFailed';
    row.summary = { state: status === 410 ? 'gone' : 'failed', code, tries: (row.summary.tries || 0) + 1 };
    save(job);
    emit(job, { type: 'summary_failed', code, text: WORDS[code] });
  }

  /** The note once more by itself, later each time. After the last gap a restart or an opened day goes on with it. */
  function later({ dir, file, call }) {
    const row = readRow(file);
    const gap = gaps[(row?.summary?.tries || 1) - 1];
    if (gap === undefined || waiting.has(file)) return;
    waiting.add(file);
    const timer = setTimer(() => { waiting.delete(file); void retryNote(dir, file, call); }, gap);
    timer?.unref?.();
  }
  async function retryNote(dir, file, call) {
    if (live.has(file)) return;
    try {
      const row = readRow(file);
      if (row?.save !== SAVE || row.answer?.state !== 'complete' || done(row)) return;
      await run(begin(dir, file, row, call, null), { answer: false });
    } catch (e) { log(`[diary] a missing summary could not be tried again (${e?.code || e?.name || 'error'})`); }
  }

  /** After a start: the notes that are missing from the last days, one after the other. For one account, in its own context. */
  async function resumeNotes(dir, call, days = RECENT_DAYS) {
    let found = [];
    try { found = fs.readdirSync(path.join(dir, 'diary-conversations')).filter(validDay).sort().slice(-days); } catch { /* no talk yet */ }
    for (const day of found) await makeNotes(dir, dayRows(dir, day), call);
  }
  async function makeNotes(dir, dayOf, call) {
    for (const row of dayOf) if (row.answer?.state === 'complete' && !done(row)) await retryNote(dir, fileOf(dir, row.day, row.id), call);
  }
  /** A day was opened: its missing notes, one after the other, behind the answer to the page. */
  async function opened(dir, day, dayOf, call) {
    const key = path.join(dir, day);
    if (making.has(key)) return;
    making.add(key);
    try { await makeNotes(dir, dayOf.filter((row) => !(row.summary?.tries && now() - row.updatedAt < OPENED_AGAIN_MS)), call); } finally { making.delete(key); }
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
    if (['saved', 'queued'].includes(row.words.state)) send({ type: 'saved', part: 'words', xid: row.id, queued: row.words.state === 'queued' });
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
        const dayOf = dayRows(dir, body.entryDay);
        json(res, 200, { exchanges: dayOf.map((row) => (row.state === 'running' && !live.has(fileOf(dir, row.day, row.id)) ? { ...row, state: 'uncertain' } : row)) });
        void opened(dir, body.entryDay, dayOf, call).catch((e) => log(`[diary] missing summaries could not be made (${e?.code || e?.name || 'error'})`));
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
      const row = job ? job.row : readRow(file);
      if (row && (row.save !== SAVE || row.message !== ask.message)) throw refusal(409, 'differentText', 'This id already holds another message.');
      if (!job && (!row || !(row.answer.state === 'complete' && done(row)))) {
        job = begin(dir, file, row || newRow(ask), call, diagnose);
        // The words are tried before the stream opens: a service that doesn't know this way is a plain refusal.
        if (job.row.words.state !== 'saved') {
          const before = job.row.words;
          try { await words(job); } catch (e) { job.end(); throw e; }
          if (job.row.words.code === 'serviceTooOld') {
            if (row) { Object.assign(job.row, { words: before, state: 'failed' }); save(job); } else fs.rmSync(file, { force: true });
            job.end();
            throw refusal(409, 'serviceTooOld', 'The Diary service is too old for this; nothing was saved.');
          }
        }
        wire.open();
        const followed = follow(job, res, wire);
        if (job.row.words.state === 'failed') emit(job, { type: 'words_failed', xid: ask.id, code: job.row.words.code, text: WORDS[job.row.words.code] });
        void run(job, { tried: true });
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

module.exports = { createDiaryTalk, SAVE, TEXT_MAX };
