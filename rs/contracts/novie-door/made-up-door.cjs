#!/usr/bin/env node
'use strict';
// A made-up door for tests, and nothing else: it speaks the format of examples.v1.json with a made-up Novie behind it.
//   made-up-door.cjs --serve <socket> [rpId] [origin]   the door, with its made-up passkey, until it is stopped
//   made-up-door.cjs --ask <socket>                     what stands in for `ssh`: one line in, the answer out
// Required as a module it gives `makeDoor` (web/qa/v2-stub-server.cjs). It is as strict as the real one about the shape of a request, and what
// she says depends on a word with a # in his message. No real key, no real words, no connection to anything.
const crypto = require('node:crypto');
const fs = require('node:fs');
const net = require('node:net');

const MARKER = 'MARKER-not-for-the-app';
const UUID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const id = (kind) => `${kind}_${crypto.randomBytes(17).toString('base64url').slice(0, 22)}`;
const stamp = (ms) => `${new Date(ms).toISOString().slice(0, 19)}Z`;
const sha = (x) => crypto.createHash('sha256').update(x).digest();
/** What his passkey signs: never the door's bytes themselves (examples.v1.json, `what_his_passkey_signs`). */
const signed = (purpose, raw) => sha(Buffer.concat([Buffer.from(`noevia/agents-door/${purpose}/v1\0`), raw]));
for (const row of require('./examples.v1.json').what_his_passkey_signs) {
  if (signed(row.for, Buffer.from(row.door, 'base64url')).toString('base64url') !== row.browser) throw new Error(`the made-up door signs something else for ${row.for}`);
}
const wait = (ms) => new Promise((r) => { setTimeout(r, ms); });
class Problem extends Error { constructor(code, more = {}) { super(code); this.line = { event: 'error', code, retry_after: null, ...more }; } }

const text = (most, least = 1) => (v) => typeof v === 'string' && v.length >= least && v.length <= most;
const is = (...choices) => (v) => choices.includes(v);
const whole = (low, high) => (v) => Number.isInteger(v) && v >= low && v <= high;
const plain = (v) => !!v && typeof v === 'object' && !Array.isArray(v);
const fits = (body, must, may = {}) => Object.entries(must).every(([k, good]) => k in body && good(body[k]))
  && Object.keys(body).every((k) => k in must || (k in may && may[k](body[k])));
const anId = text(64), piece = text(4096, 0);
const credential = (v) => plain(v)
  && fits(v, { id: piece, rawId: piece, type: piece, response: plain }, { clientExtensionResults: plain, authenticatorAttachment: (x) => x === null || piece(x) })
  && fits(v.response, { clientDataJSON: piece, authenticatorData: piece, signature: piece }, { userHandle: (x) => x === null || piece(x) });
const which = { run: anId, request: anId, generation: whole(0, 2 ** 53) };
const pass = { pass: text(128) };
const SHAPES = {
  unlock: [[{ step: is('begin') }], [{ step: is('answer'), challenge_id: anId, credential }], [{ step: is('lock'), ...pass }]],
  send: [[{ message_id: (v) => typeof v === 'string' && UUID.test(v), text: (v) => typeof v === 'string' }, { ...pass, files: (v) => Array.isArray(v) && v.length > 0 && v.length <= 10 && v.every(anId) && new Set(v).size === v.length }]],
  file: [[{ name: text(1024), size: whole(1, 2 ** 40), sha256: (v) => typeof v === 'string' && /^[0-9a-f]{64}$/.test(v), ...pass }]],
  picture: [[{ picture: anId, ...pass }]],
  stop: [[{ run: anId }]],
  stop_all: [[{}], [pass]],
  approval: [[{ step: is('answer'), choice: is('deny'), ...which }], [{ step: is('begin'), choice: is('once'), ...which }, pass],
    [{ step: is('answer'), choice: is('once'), challenge_id: anId, credential, ...which }, pass]],
  history: [[{ limit: whole(1, 100) }, { before: anId, ...pass }]],
  days: [[{ zone: text(64), ...pass }]],
  status: [[{}, pass]],
};

/** A passkey that exists only while this door runs. */
function makePasskey() {
  const { privateKey, publicKey } = crypto.generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const name = crypto.randomBytes(16).toString('base64url');
  return {
    id: name, publicKey, privateKey: privateKey.export({ type: 'pkcs8', format: 'der' }).toString('base64'),
    touch(options, origin, { flags = 0x05 } = {}) {
      const said = Buffer.from(JSON.stringify({ type: 'webauthn.get', challenge: options.challenge, origin, crossOrigin: false }));
      const data = Buffer.concat([sha(options.rpId), Buffer.from([flags, 0, 0, 0, 0])]);
      const signature = crypto.sign('sha256', Buffer.concat([data, sha(said)]), privateKey);
      return { id: name, rawId: name, type: 'public-key', clientExtensionResults: {}, authenticatorAttachment: 'platform',
        response: { clientDataJSON: said.toString('base64url'), authenticatorData: data.toString('base64url'), signature: signature.toString('base64url'), userHandle: null } };
    },
  };
}

const PIECE = 262144;
/** What her door shows, told by the first bytes. */
const kindOf = (b) => (b.subarray(0, 8).equals(Buffer.from('89504e470d0a1a0a', 'hex')) ? 'image/png' : b.subarray(0, 3).equals(Buffer.from('ffd8ff', 'hex')) ? 'image/jpeg' : /^GIF8[79]a/.test(b.toString('latin1', 0, 6)) ? 'image/gif' : /^RIFF[^]{4}WEBP/.test(b.toString('latin1', 0, 12)) ? 'image/webp' : null);
/** A small picture of hers: one lemon-yellow dot. */
const DOT = Buffer.from('R0lGODlhAQABAIAAAP/hNQAAACwAAAAAAQABAAACAkQBADs=', 'base64');
const COMMAND = 'rm -rf /tmp/made-up-folder';
/** Looks finished at the top; what matters is at its end. */
const LONG = `echo "tidy up"${'\n'.repeat(160)}rm -rf /tmp/made-up-folder/photos`;
const FOREIGN = '<img src=x onerror="window.__bad=1"><script>window.__bad=1</script>\n\n![away](https://elsewhere.invalid/p.png?q=secret) and [a link](javascript:window.__bad=1)\n\n**Bold** and `code`.';

function makeDoor({ rpId = 'app.example', origins = ['https://app.example'], challengeMs = 120000, approvalMs = 300000, stepMs = 40, aliveMs = 15000 } = {}) {
  const key = makePasskey();
  const door = { key, rpId, origins, novie: 'awake', wakes: null, heard: [], history: [], kept: [], passes: new Map(), away: false, touches: 0, left: 0 };
  const challenges = new Map(), runs = new Map(), messages = new Map(), pages = new Map();
  const files = new Map(), pictures = new Map();
  const show = (bytes) => { const picture = `p_${sha(bytes).toString('base64url').slice(0, 22)}`; pictures.set(picture, bytes); return { picture, type: kindOf(bytes), size: bytes.length }; };
  let refused = 0;
  /** `older`: true is a door from before steps and reasons, 'days' the one that was installed first (novie 8c27f1d6). */
  const lacks = (what) => door.older === true || (door.older === 'days' && what !== 'steps' && what !== 'days');
  const waits = (r, why) => ({ run: r.id, message_id: r.message_id, since: r.since, why, text: r.his.slice(0, 4096), cut: r.his.length > 4096 });
  /** She reads one message after the other, in the order they came. */
  let turn = Promise.resolve();

  const until = (body) => { const at = door.passes.get(sha(body.pass || '').toString('hex')); return at > Date.now() ? at : null; };
  const needPass = (body) => { if (!until(body)) throw new Problem('locked'); };
  const challenge = (purpose, bound) => {
    if (refused >= 10) throw new Problem('too_many', { retry_after: 600 });
    const raw = sha(JSON.stringify(['made-up-door', 1, purpose, crypto.randomBytes(32).toString('hex'), bound]));
    const name = id('c');
    challenges.set(name, { raw, purpose, bound: JSON.stringify(bound), until: Date.now() + challengeMs });
    // `falsely` is what a door that is not hers any more would send instead.
    return { event: 'challenge', challenge_id: name, for: door.falsely?.for ?? purpose, options: { challenge: raw.toString('base64url'), rpId, allowCredentials: [{ type: 'public-key', id: key.id }], userVerification: 'required', timeout: challengeMs, ...door.falsely?.options }, expires: stamp(Date.now() + challengeMs) };
  };
  const touched = (body, purpose, bound) => {
    if (refused >= 10) throw new Problem('too_many', { retry_after: 600 });
    const kept = challenges.get(body.challenge_id);
    challenges.delete(body.challenge_id);
    if (!kept || kept.until <= Date.now()) throw new Problem('challenge_over');
    let good = false;
    try {
      const c = body.credential, said = Buffer.from(c.response.clientDataJSON, 'base64url'), client = JSON.parse(said);
      const data = Buffer.from(c.response.authenticatorData, 'base64url');
      good = kept.purpose === purpose && kept.bound === JSON.stringify(bound) && c.id === key.id && client.type === 'webauthn.get'
        && client.challenge === signed(purpose, kept.raw).toString('base64url') && origins.includes(client.origin) && data.subarray(0, 32).equals(sha(rpId)) && (data[32] & 5) === 5
        && crypto.verify('sha256', Buffer.concat([data, sha(said)]), key.publicKey, Buffer.from(c.response.signature, 'base64url'));
    } catch { good = false; }
    if (!good) { refused += 1; throw new Problem('touch_refused'); }
    door.touches += 1;
  };
  const card = (run) => { const a = run.approval; return a && { run: run.id, request: a.request, generation: a.generation, command: a.command, reason: a.reason, choices: a.choices, expires: stamp(a.until) }; };
  const aRun = (name) => { const run = runs.get(name); if (!run) throw new Problem('not_found'); return run; };

  /** Her side of one message. `say` reaches whoever still listens; she goes on without anybody. */
  async function play(run, his) {
    const say = (event, fields = {}) => run.tell({ event, ...fields });
    const has = (word) => his.includes(`#${word}`);
    const words = async (all, ms = stepMs) => { for (const w of all.match(/\S+\s*/g) || []) { if (run.stopped) return false; run.said += w; say('text', { add: w }); await wait(ms); } return true; };
    const ask = async (command, reason, choices = ['once', 'deny']) => {
      const a = run.approval = { request: id('a'), generation: 7, command, reason, choices, until: Date.now() + approvalMs };
      const answer = new Promise((r) => { a.answer = r; });
      const late = setTimeout(() => a.answer('expired'), approvalMs);
      say('approval', card(run));
      const result = await answer;
      clearTimeout(late);
      run.approval = null;
      say('approval_over', { request: a.request, result });
      return result;
    };
    const began = Date.now();
    let steps = 0;
    /** One thing she does, as both forms of it: `tool`, which goes some day, and `step`. */
    const uses = async (name, kind, title, detail) => {
      const step = { step: id('s'), kind, title, detail, since: Date.now() };
      steps += 1;
      say('tool', { name, state: 'started' }); say('step', { ...step, state: 'started' });
      await wait(stepMs * 10);
      say('tool', { name, state: 'completed' }); say('step', { ...step, state: 'done' });
    };
    say('accepted', { run: run.id });
    const before = turn;
    let next = () => {};
    turn = new Promise((r) => { next = r; });
    if (has('silent')) next();
    await Promise.race([before, run.left]);
    if (run.stopped) { // taken back before she read it: she never has
      runs.delete(run.id);
      say('reply', { run: run.id, result: 'stopped', code: null, text: '', cut: false, pictures: 0, shown: [], steps: 0, seconds: 0 });
      run.end();
      void before.then(next);
      return;
    }
    run.begun = !has('asleep');
    door.history.push({ message: id('m'), at: stamp(Date.now()), who: 'him', text: his, cut: false, pictures: run.shown.length, files: run.names, shown: run.shown });
    if (has('asleep')) { say('asleep', { until: stamp(door.wakes ?? Date.now() + 3600000) }); await wait(stepMs * 20); run.begun = true; }
    if (has('cut')) run.hangUp();
    if (has('silent')) { run.listening = false; run.quiet = true; await wait(3600000); }
    if (has('newer')) say('mood', { colour: 'green', text: MARKER });
    if (has('extra')) { say('session_meta', { text: MARKER }); say('tool', { name: 'terminal', state: 'started', args: MARKER, preview: MARKER, output: MARKER }); say('text', { add: 'Hm. ', messages: [MARKER] }); }
    if (has('tool')) { say('aside', { text: 'Let me look that up.' }); await uses('memory', 'memory', 'Remembering', null); }
    if (has('search')) await uses('search_files', 'searching', 'Searching', his.slice(0, 60)); // his own words: they may pass, and stay nowhere
    if (has('badstep')) { say('step', { step: 'no id!', kind: 7, title: MARKER }); say('step', { step: id('s'), kind: 'juggling', title: 'Juggling \u202e\nwith three balls', detail: 'x'.repeat(5000), since: Date.now(), state: 'started', output: MARKER }); say('step', { state: 'done' }); }
    if (has('dozes')) { await words('Let me think. '); say('asleep', { until: stamp(door.wakes ?? Date.now() + 3600000) }); await wait(stepMs * 40); }
    let answer = 'All good here. Nothing on fire, nothing waiting on you. What\u2019s up with you?';
    let result = 'completed', code = null;
    if (/lemon/i.test(his)) answer = 'Bertha, of course.';
    if (has('foreign')) answer = FOREIGN;
    if (has('slow')) answer = Array.from({ length: 400 }, (_, i) => `word${i + 1}`).join(' ');
    if (has('fail')) { answer = 'I was about to say'; result = 'failed'; code = (/#fail-([a-z_]+)/.exec(his) || [])[1] || 'failed'; if (/#fail-\S+ #quiet/.test(his)) answer = ''; }
    if (has('command') || has('long') || has('unreadable')) {
      await words('I want to clear out a folder. ');
      const said = await ask(has('long') ? LONG : has('unreadable') ? '' : COMMAND, 'deletes a folder with everything in it', has('unreadable') ? ['deny'] : undefined);
      answer = said === 'once' ? 'Done. The folder is gone.' : 'Fine, I left it alone.';
    }
    if (!(await words(answer)) || run.stopped) result = 'stopped';
    const all = run.said.trim();
    const drawn = has('draw') && result === 'completed' ? [show(DOT)] : [];
    const hers = (t) => door.history.push({ message: id('m'), at: stamp(Date.now()), who: 'novie', text: t, cut: false, pictures: drawn.length, files: [], shown: drawn });
    if (result !== 'failed') code = null;
    if (!code || code === 'limit') hers(all);
    // What she keeps is not in the history until she gets to it; what the broken line hid may be there a little later.
    if (code === 'kept') { const i = door.history.findLastIndex((m) => m.who === 'him' && m.text === his), [mine] = door.history.splice(i, 1); const it = waits(run, 'kept'); door.kept.push(it); setTimeout(() => { door.kept = door.kept.filter((k) => k !== it); door.history.push(mine); hers('Here I am again.'); }, stepMs * 100); }
    if (code === 'away' && !has('never')) setTimeout(() => hers('I had it after all.'), stepMs * 60);
    runs.delete(run.id);
    say('reply', { run: run.id, result, code, text: all, cut: false, pictures: drawn.length, shown: drawn, steps, seconds: Math.round((Date.now() - began) / 1000), ...(has('extra') ? { messages: [MARKER], usage: { model: MARKER } } : {}) });
    run.end();
    next();
  }

  const answers = {
    unlock(body) {
      if (body.step === 'begin') return [challenge('unlock', [])];
      if (body.step === 'lock') { door.passes.delete(sha(body.pass).toString('hex')); return [{ event: 'locked' }]; }
      touched(body, 'unlock', []);
      const secret = `p_${crypto.randomBytes(32).toString('base64url')}`, at = Date.now() + 12 * 3600000;
      door.passes.set(sha(secret).toString('hex'), at);
      return [{ event: 'unlocked', pass: secret, until: stamp(at) }];
    },
    stop(body) { const run = aRun(body.run); run.stopped = true; run.leaveIt(); run.approval?.answer('stopped'); return [{ event: 'stopping', run: run.id }]; },
    stop_all(body) {
      if (body.pass) needPass(body);
      const open = [...runs.values()].filter((r) => !r.stopped);
      for (const r of open) answers.stop({ run: r.id });
      const left = door.left_after ?? [];
      return [body.pass ? { event: 'stopping', runs: open.length, left } : { event: 'stopping', runs: null, left: left.length ? [{ where: 'unknown' }] : [] }];
    },
    approval(body) {
      if (body.choice === 'once') needPass(body);
      const run = aRun(body.run), a = run.approval;
      if (!a || a.request !== body.request || a.generation !== body.generation || a.until <= Date.now()) throw new Problem('approval_over');
      if (!a.choices.includes(body.choice)) throw new Problem('bad_request');
      const bound = [run.id, a.request, a.generation, body.choice, sha(a.command).toString('hex')];
      if (body.step === 'begin') return [challenge('once', bound)];
      if (body.choice === 'once') touched(body, 'once', bound);
      a.answer(body.choice);
      return [{ event: 'answered', request: a.request, choice: body.choice, ...door.falsely?.answered }];
    },
    history(body) {
      needPass(body);
      if (body.before && !pages.has(body.before)) throw new Problem('not_found');
      const end = body.before ? pages.get(body.before) : door.history.length, start = Math.max(0, end - body.limit);
      let older = null;
      if (start > 0) { older = id('m'); pages.set(older, start); }
      return [...door.history.slice(start, end).map((m) => ({ event: 'message', ...m, ...(lacks('files') ? { files: undefined, shown: undefined } : {}) })), { event: 'page', older }];
    },
    picture(body) {
      needPass(body);
      const bytes = pictures.get(body.picture);
      if (!bytes) throw new Problem('not_found');
      const lines = [];
      for (let at = 0; at < bytes.length; at += PIECE) lines.push({ event: 'piece', at, data: bytes.subarray(at, at + PIECE).toString('base64') });
      return lines;
    },
    days(body) {
      needPass(body);
      let day;
      try { const f = new Intl.DateTimeFormat('en-CA', { timeZone: body.zone, year: 'numeric', month: '2-digit', day: '2-digit' }); day = (at) => f.format(new Date(at)); } catch { throw new Problem('bad_request'); }
      const days = [];
      for (let i = door.history.length - 1; i >= 0; i -= 1) {
        const name = day(door.history[i].at);
        if (days.at(-1)?.day !== name) {
          let before = null;
          if (days.length) { before = id('m'); pages.set(before, i + 1); }
          days.push({ day: name, messages: 0, before });
        }
        days.at(-1).messages += 1;
      }
      return [{ event: 'days', days: days.slice(0, 400), more: days.length > 400 }];
    },
    status(body) {
      const at = until(body);
      if (!at) return [{ event: 'state', unlocked: false }];
      const open = [...runs.values()];
      return [{ event: 'state', unlocked: true, until: stamp(at), novie: door.away ? 'away' : open.length && door.novie === 'awake' ? 'answering' : door.novie, wakes: door.novie === 'asleep' ? stamp(door.wakes ?? Date.now() + 3600000) : null, runs: open.map((r) => r.id), ...(lacks('waiting') ? {} : { doing: door.doing ?? (open.length ? { kind: 'here', words: null, done: null, of: null, since: open[0].since } : null), waiting: [...door.kept, ...open.filter((r) => !r.begun).map((r) => waits(r, door.novie === 'asleep' ? 'asleep' : 'behind'))] }), approval: open.map(card).find(Boolean) ?? null }];
    },
  };

  /** A whole file: says how much is there, then takes piece after piece. */
  const takeFile = (body, out, done, fail) => {
    needPass(body);
    if (body.size > 25 * 1024 * 1024) throw new Problem('too_large');
    if (door.fileFail) throw new Problem(door.fileFail, { retry_after: 60 });
    const key = JSON.stringify([body.name, body.size, body.sha256]);
    let file = [...files.values()].find((f) => f.key === key);
    if (!file) { file = { id: id('f'), key, name: body.name, size: body.size, sha256: body.sha256, bytes: Buffer.alloc(0) }; files.set(file.id, file); }
    const tell = () => out({ event: 'file', file: file.id, have: file.bytes.length });
    tell();
    if (file.bytes.length === file.size) { out({ event: 'end' }); done(); return undefined; }
    let over = false;
    const leave = () => { over = true; };
    leave.more = (line) => {
      if (over) return;
      try {
        let b;
        try { b = JSON.parse(line); } catch { throw new Problem('bad_request'); }
        const piece = Buffer.from(typeof b?.data === 'string' && Object.keys(b).length === 1 ? b.data : '', 'base64');
        if (!piece.length || piece.length > PIECE || file.bytes.length + piece.length > file.size) throw new Problem('bad_request');
        file.bytes = Buffer.concat([file.bytes, piece]);
        if (door.breakFile > 0) { door.breakFile -= 1; if (door.breakFile === 0) { over = true; done(); return; } }
        tell();
        if (file.bytes.length < file.size) return;
        over = true;
        if (sha(file.bytes).toString('hex') !== file.sha256) { files.delete(file.id); throw new Problem('file_broken'); }
        out({ event: 'end' });
        done();
      } catch (e) { over = true; fail(e); }
    };
    return leave;
  };

  /** One request. `write(line)` gets each line of the answer; `done()` closes the line. */
  door.handle = (line, write, done) => {
    let n = 0, name = null;
    const out = (body) => {
      if (lacks('steps')) {
        if (body.event === 'step') return;
        if (body.event === 'reply') { const { code, steps, seconds, ...rest } = body; body = rest; }
      }
      if (lacks('files') && body.event === 'reply') { const { shown, ...rest } = body; body = rest; }
      write(`${JSON.stringify({ v: door.version ?? 1, id: name, n, ...body })}\n`);
      n += 1;
    };
    const fail = (e) => { out(e instanceof Problem ? e.line : new Problem('door_failed').line); done(); };
    try {
      let body;
      try { body = JSON.parse(line); } catch { throw new Problem('bad_request'); }
      if (!plain(body) || typeof body.id !== 'string' || !UUID.test(body.id)) throw new Problem('bad_request');
      name = body.id;
      door.heard.push(body);
      const { v, id: _, do: what, ...rest } = body;
      if ((['days', 'stop_all', 'file', 'picture'].includes(what) || (what === 'send' && 'files' in rest)) && lacks(what === 'send' ? 'files' : what)) throw new Problem('bad_request');
      if (v !== 1 || !(SHAPES[what] || []).some(([must, may]) => fits(rest, must, may))) throw new Problem('bad_request');
      if (door.fail) throw new Problem(door.fail);
      if (what === 'file') return takeFile(rest, out, done, fail);
      if (what !== 'send') { for (const a of answers[what](rest)) out(a); out({ event: 'end' }); done(); return; }
      needPass(rest);
      if (Buffer.byteLength(rest.text) > 65536) throw new Problem('too_large');
      if ((!rest.text.trim() && !rest.files) || rest.text.includes('\0')) throw new Problem('bad_request');
      const before = messages.get(rest.message_id);
      if (before) throw new Problem('already_sent', { run: before });
      if (door.away || rest.text.includes('#away')) throw new Problem('away');
      const sent = (rest.files ?? []).map((f) => { const file = files.get(f); if (!file) throw new Problem('not_found'); if (file.bytes.length < file.size) throw new Problem('unfinished'); return file; });
      if (runs.size >= 5) throw new Problem('too_many', { retry_after: 10 });
      const run = { id: id('r'), message_id: rest.message_id, his: rest.text, since: Date.now(), begun: false, shown: sent.filter((f) => kindOf(f.bytes)).map((f) => show(f.bytes)), names: sent.filter((f) => !kindOf(f.bytes)).map((f) => f.name), said: '', listening: true, tell(x) { if (run.listening) out(x); } };
      const alive = setInterval(() => run.tell({ event: 'alive' }), aliveMs);
      run.hangUp = () => { run.listening = false; clearInterval(alive); done(); };
      run.end = () => { if (run.listening) out({ event: 'end' }); run.hangUp(); };
      run.leave = () => { if (runs.has(run.id) && !run.quiet) door.left += 1; run.listening = false; clearInterval(alive); };
      run.left = new Promise((r) => { run.leaveIt = r; });
      for (const f of sent) files.delete(f.id);
      runs.set(run.id, run);
      messages.set(rest.message_id, run.id);
      void play(run, rest.text);
      return run.leave;
    } catch (e) { fail(e); }
    return undefined;
  };
  door.set = (what) => { for (const k of ['novie', 'wakes', 'away', 'fail', 'version', 'history', 'falsely', 'older', 'doing', 'left_after', 'fileFail', 'breakFile']) if (k in what) door[k] = what[k]; if (what.forget) door.passes.clear(); if (what.forgetPages) pages.clear(); if (what.forgetPictures) pictures.clear(); if (what.approvalMs) approvalMs = what.approvalMs; if (what.challengeMs) challengeMs = what.challengeMs; };
  return door;
}

/** What only a test may ask, on the same socket: `{"test": ...}`. */
const forTests = (door, b) => {
  if (b.test === 'heard') return { heard: door.heard, touches: door.touches };
  if (b.test === 'key') { const { x, y } = door.key.publicKey.export({ format: 'jwk' }); return { id: door.key.id, x, y }; }
  if (b.test === 'touch') return door.key.touch(b.options, b.origin ?? door.origins[0], b);
  if (b.test === 'set') { door.set(b); return { ok: true }; }
  return { passes: door.passes.size, history: door.history, left: door.left };
};

if (require.main === module) {
  const [how, at, rpId, origin] = process.argv.slice(2);
  if (how === '--serve') {
    const door = makeDoor({ aliveMs: 300, ...(rpId ? { rpId } : {}), ...(origin ? { origins: [origin] } : {}) });
    fs.rmSync(at, { force: true });
    net.createServer({ allowHalfOpen: true }, (s) => {
      let got = '', more = '', leave;
      s.on('error', () => leave?.());
      s.on('close', () => leave?.());
      s.setEncoding('utf8');
      s.on('data', (d) => {
        if (got === null) {
          if (!leave?.more) return;
          more += d;
          for (let i = more.indexOf('\n'); i !== -1; i = more.indexOf('\n')) { const line = more.slice(0, i); more = more.slice(i + 1); leave.more(line); }
          return;
        }
        got += d;
        if (!got.includes('\n')) return;
        const line = got.slice(0, got.indexOf('\n'));
        got = null;
        let b = null;
        try { b = JSON.parse(line); } catch { /* the door says so */ }
        if (b?.test) { s.end(`${JSON.stringify(forTests(door, b))}\n`); return; }
        leave = door.handle(line, (x) => s.write(x), () => s.end());
      });
    }).listen(at, () => process.stdout.write('ready\n'));
  } else if (how === '--ask') {
    const s = net.connect(at);
    s.on('error', () => process.exit(0));
    process.stdin.pipe(s);
    s.pipe(process.stdout);
  } else { process.stderr.write('usage: made-up-door.cjs --serve|--ask <socket>\n'); process.exit(2); }
}
module.exports = { makeDoor, signed, DOT, PIECE, COMMAND, LONG, MARKER };
