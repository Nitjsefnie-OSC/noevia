'use strict';
// The Diary's conversation as the server plays it (words first, then the answer, then the summary), for the page's tests and for the stub server. Made-up text only.
// One exchange per id: its run goes on by itself, whoever listens; a second request with the same id follows it or makes only what is missing.
const crypto = require('node:crypto');

const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
const longDate = (day) => { const [y, m, d] = day.split('-').map(Number); return `${MONTHS[m - 1]} ${d}, ${y}`; };
/** services/diary/agent/corpus.py escape_entry_text */
const escapeText = (text) => text.replace(/<!--(?=\s*xid:)/g, '<\\!--').split('\n').map((line, i) => (i && /^#{1,6}(?:[ \t]|$)/.test(line) ? `\\${line}` : line.replace(/^\*\*(?=(?:Me|Assistant|Claude):\*\*)/, '\\*\\*'))).join('\n');
/** As it stands in the file: not a blank of his is trimmed (corpus.py render_words). The hash is of the stripped block. */
const block = (e) => `**Me:** ${escapeText(e.me)}\n\n**Assistant:** ${escapeText(e.assistant.trim())}`;
const pause = (ms) => new Promise((r) => { setTimeout(r, ms); });

/**
 * `next` holds what happens to the coming exchanges, one step per request that runs something; an empty list means that all goes well:
 *   {refuse:{status,code}} said before anything is done; {wordsFail:code}; {queued:true}; {answer:'…'|''}; {fail:{code,reason}} after the words;
 *   {busy:promise} until then the model works for somebody else, said again and again; with {fail:{code:'busyModel'}} it never gets free. {recordSays:false}: the record doesn't say so while it lasts; {every:ms} how often it is said; {taken:code|''} the status said once the model has taken the request;
 *   {summary:'…'|null} null: it fails; {cut:'words'|'saved'|'answer'} the line breaks before the words are saved (and they are lost with it), right after them, or in the middle of the answer;
 *   {hold:{words,answer,summary}} promises to wait for.
 */
function play({ first = true, why = 'serviceTooOld', wordsRoute = false, days = {}, slow = 0 } = {}) {
  const st = { first, why, wordsRoute, days, records: new Map(), next: [], asked: [], writes: [], refuseReads: null, slow };
  const runs = new Map();
  const entry = (id) => { for (const day of Object.keys(st.days)) { const e = st.days[day].find((x) => x.xid === id); if (e) return e; } return null; };
  const fileOf = (day) => {
    const list = st.days[day];
    if (!list?.length) return '';
    return `## ${DAYS[new Date(`${day}T12:00:00Z`).getUTCDay()]}, ${longDate(day)}\n\n${list.map((e) => e.raw ?? `### ${e.time}${e.added ? ` — Added ${longDate(e.added)}` : ''}\n\n${block(e)}\n\n<!-- xid:${e.xid} -->\n`).join('\n')}`;
  };
  const month = (m) => Object.keys(st.days).filter((d) => d.startsWith(m)).sort().map(fileOf).join('\n');

  const rows = (day) => structuredClone([...st.records.values()].filter((r) => r.day === day));

  function start(b, step) {
    const run = { events: [], done: false, cut: null, wake: [], stop: false, stopped: null };
    run.stopped = new Promise((r) => { run.end = () => { run.stop = true; r(); }; });
    const say = (ev) => { run.events.push(ev); for (const w of run.wake.splice(0)) w(); };
    const rec = st.records.get(b.exchangeId) ?? { id: b.exchangeId, day: b.entryDay, kind: 'capture', save: 'words-first', message: b.message, entryTime: b.entryTime, startedAt: Date.now(), words: { state: 'pending' }, answer: { state: 'none' }, summary: { state: 'none' }, content: '' };
    runs.set(b.exchangeId, run);
    /** The words never got into the file: the server finds out at a later step. */
    const never = () => { st.days[rec.day] = (st.days[rec.day] ?? []).filter((e) => e.xid !== rec.id); st.writes = st.writes.filter((w) => w.id !== rec.id); rec.words = { state: 'failed', code: 'notSaved' }; if (rec.answer.state === 'running') rec.answer = { state: 'failed', code: 'notSaved' }; };
    (async () => {
      const hold = step.hold ?? {};
      if (hold.words) await hold.words;
      if (step.cut === 'words') { run.cut = 0; return; }
      st.records.set(rec.id, rec);
      rec.state = 'running';
      if (step.wordsFail) { rec.words = { state: 'failed', code: step.wordsFail }; rec.state = 'failed'; say({ type: 'words_failed', xid: rec.id, code: step.wordsFail, text: 'x' }); return; }
      if (rec.words.state !== 'saved') {
        rec.words = { state: step.queued ? 'queued' : 'saved' };
        if (!step.queued && !entry(rec.id)) {
          const on = b.entryTime.slice(0, 10);
          (st.days[b.entryDay] ??= []).push({ xid: rec.id, time: b.entryTime.slice(11, 16), added: on === b.entryDay ? null : on, me: b.message, assistant: '' });
          st.writes.push({ id: rec.id, day: b.entryDay, me: b.message });
        }
      }
      say({ type: 'saved', part: 'words', xid: rec.id, queued: rec.words.state === 'queued' });
      if (step.cut === 'saved') run.cut = run.events.length;
      if (rec.answer.state !== 'complete') {
        rec.answer = { state: 'running' }; rec.content = '';
        // The words as they stand in the file now, and the talk before them from the records.
        st.asked.push({ id: rec.id, words: entry(rec.id)?.me ?? rec.message, history: [...st.records.values()].filter((r) => r.id !== rec.id && r.day === rec.day && r.answer.state === 'complete').slice(-8).map((r) => r.message) });
        if (step.notSaved === 'answer') { never(); say({ type: 'answer_failed', code: 'notSaved', text: 'x' }); return; }
        if (step.busy) {
          let free = false; void Promise.resolve(step.busy).then(() => { free = true; });
          if (step.recordSays !== false) rec.answer.code = 'busyModel';
          while (!free && !run.stop) { say({ type: 'status', code: 'busyModel', text: 'x' }); await Promise.race([new Promise((r) => { setTimeout(r, step.every ?? 60).unref(); }), step.busy, run.stopped]); }
          delete rec.answer.code;
          if (step.taken !== undefined && !run.stop) say({ type: 'status', ...(step.taken ? { code: step.taken } : {}) });
        }
        if (hold.answer) await Promise.race([hold.answer, run.stopped]);
        if (step.fail && !run.stop) { rec.answer = { state: 'failed', ...step.fail }; say({ type: 'answer_failed', text: 'x', ...step.fail }); return; }
        const answer = step.answer ?? 'That is a made-up answer.\n\nIt has two parts.';
        for (const part of answer.match(/\s*\S+/g) ?? []) {
          if (run.stop) break;
          rec.content += part; say({ type: 'delta', text: part });
          if (step.cut === 'answer' && run.cut === null) run.cut = run.events.length;
          await Promise.race([pause(st.slow), run.stopped]);
        }
        if (hold.rest) await Promise.race([hold.rest, run.stopped]);
        if (run.stop) { rec.answer = { state: 'stopped', code: 'stopped' }; say({ type: 'answer_failed', code: 'stopped', text: 'x' }); return; }
        if (!rec.content.trim()) { rec.answer = { state: 'failed', code: 'modelFailed', reason: 'empty_answer' }; say({ type: 'answer_failed', code: 'modelFailed', reason: 'empty_answer', text: 'x' }); return; }
        rec.answer = { state: 'complete', by: 'companion', shortened: step.shortened === true };
      } else say({ type: 'answer', text: rec.content });
      say({ type: 'answered', by: 'companion', shortened: rec.answer.shortened });
      rec.summary = { state: 'running' };
      if (hold.summary) await hold.summary;
      if (step.notSaved === 'summary') { never(); rec.summary = { state: 'none' }; say({ type: 'words_failed', xid: rec.id, code: 'notSaved', text: 'x' }); return; }
      if (step.summary === null) { rec.summary = { state: 'failed', code: 'summaryFailed' }; say({ type: 'summary_failed', code: 'summaryFailed', text: 'x' }); return; }
      finish(rec.id, step.summary ?? 'The hour keeps him up, not the year: by nine, half of what looked due at three no longer mattered, and nothing had been done in between.');
      say({ type: 'saved', part: 'summary', xid: rec.id, text: rec.summary.text, edited: false });
    })().catch(() => undefined).finally(() => { if (rec.state === 'running') rec.state = rec.answer.state === 'complete' ? 'complete' : 'failed'; if (run.cut === null) say({ type: 'done' }); run.done = true; for (const w of run.wake.splice(0)) w(); });
    return run;
  }
  /** The summary comes: into the file, under his words. */
  function finish(id, text) {
    const rec = st.records.get(id), e = entry(id);
    if (e) e.assistant = text;
    rec.summary = e || rec.words.state === 'queued' ? { state: 'saved', text } : { state: 'gone', code: 'entryGone' };
  }
  /** The storage is back: what waited goes into the file. */
  function storageBack() {
    for (const r of st.records.values()) if (r.words.state === 'queued') { r.words = { state: 'saved' }; (st.days[r.day] ??= []).push({ xid: r.id, time: r.entryTime.slice(11, 16), added: null, me: r.message, assistant: r.summary.text ?? '' }); }
  }
  async function* follow(run, late = false) {
    let i = 0;
    // Who listens later gets what is there so far, and the next "busy" when it is said again.
    const had = late ? run.events.length : 0;
    for (;;) {
      while (i < run.events.length && (run.cut === null || i < run.cut)) { const ev = run.events[i++]; if (i > had || ev.type !== 'status') yield ev; }
      if (run.done || (run.cut !== null && i >= run.cut)) return;
      await new Promise((r) => { run.wake.push(r); });
    }
  }
  /** `{status, json}` or `{events}`; null: not a request of the conversation. */
  function handle(url, method, b) {
    if (url === '/api/chat' && b?.spaceId === 'diary' && b.save === 'words-first') {
      if (b.probe) return { status: 200, json: { wordsFirst: st.first, wordsRoute: st.first && st.wordsRoute, ...(st.first ? {} : { why: st.why }) } };
      if (b.read && st.refuseWhole) return { status: st.refuseWhole, json: { error: 'x' } };
      if (b.read) return st.refuseReads || st.refuseRecords ? { status: st.refuseReads || st.refuseRecords, json: { error: 'x' } } : { status: 200, json: { exchanges: rows(b.entryDay) } };
      if (b.stop) { const run = runs.get(b.exchangeId); const on = !!run && !run.done; if (on) run.end(); return { status: 200, json: { stopped: on } }; }
      if (!st.first) return { status: 409, json: { code: st.why } };
      const on = runs.get(b.exchangeId);
      if (on && !on.done) return { events: follow(on, true) };
      if (b.follow && st.records.get(b.exchangeId)?.answer.state !== 'complete') return { events: (async function* () { yield { type: 'idle' }; yield { type: 'done' }; })() };
      const step = st.next.shift() ?? {};
      if (step.busyMs) step.busy = pause(step.busyMs); // over the wire, where no promise fits
      if (step.refuse) return { status: step.refuse.status, json: { error: 'x', code: step.refuse.code } };
      const rec = st.records.get(b.exchangeId);
      if (rec && rec.message !== b.message) return { status: 409, json: { code: 'differentText' } };
      if (rec?.summary.state === 'saved' && rec.words.state !== 'failed') return { events: (async function* () { yield { type: 'saved', part: 'words', xid: rec.id, queued: false }; yield { type: 'answer', text: rec.content }; yield { type: 'answered', by: 'companion', shortened: false }; yield { type: 'saved', part: 'summary', xid: rec.id, text: rec.summary.text }; yield { type: 'done' }; })() };
      return { events: follow(start(b, step)) };
    }
    let m;
    if (st.refuseReads && method === 'GET' && /^\/api\/diary\/(today|exchanges)/.test(url)) return { status: st.refuseReads, json: { error: 'x' } };
    if ((m = /^\/api\/diary\/exchanges\?day=(.+)$/.exec(url)) && method === 'GET') return { status: 200, json: { exchanges: rows(m[1]).slice(-100) } };
    if ((m = /^\/api\/diary\/today\?month=(.+)$/.exec(url)) && method === 'GET') return { status: 200, json: { todayLog: month(m[1]), standing: '' } };
    if (url === '/api/diary/entries/edit' && method === 'POST') {
      const e = entry(b.xid);
      if (st.editLater) return { status: 503, json: { error: 'The edit is queued until the storage is back' } };
      if (!e || crypto.createHash('sha256').update(block(e).trim()).digest('hex') !== b.base_hash) return { status: 409, json: { code: 'conflict' } };
      e.me = b.me.trim(); e.assistant = b.assistant;
      return { status: 200, json: { ok: true } };
    }
    return null;
  }
  return { st, handle, finish, storageBack, fileOf, entry, block };
}
/** The events as the stream the app reads. */
const line = (ev) => `data: ${JSON.stringify(ev)}\n\n`;
module.exports = { play, line, longDate, escapeText };
