'use strict';
// `/api/novie-tab/*` for the stub server: the same addresses, statuses and cookie as the front (rs/bins/noevia-server/src/novie_tab.rs), with the made-up door behind
// it in place of `ssh`. The passkey is a real one of the browser: the script puts the door's made-up key into Chrome's virtual authenticator.
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const PREFIX = '/api/novie-tab';
const COOKIE = 'noevia_novie_pass';
const STATUS = { bad_request: 400, too_large: 413, locked: 423, touch_refused: 403, challenge_over: 409, not_found: 409, approval_over: 409, already_sent: 409, too_many: 429, busy: 409, wrong_number: 409, key_known: 409, keys_full: 409, bad_thing: 422 };

/** Mirrors rs/bins/noevia-server/src/novie_tab/things.rs so QA planted-fault checks match the real front. */
function validThingSnapshot(t) {
  const plain = (v) => !!v && typeof v === 'object' && !Array.isArray(v);
  const disallowed = /[\u0000-\u001f\u007f-\u009f\u00ad\u061c\u180e\u200b\u200c\u200e\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb\u{e0000}-\u{e007f}]/u;
  const line = (v, most) => typeof v === 'string' && !/^[\s\u200d\ufe0f]*$/.test(v) && [...v].length <= most && !disallowed.test(v);
  const varName = (k) => /^[a-z][a-z0-9_]{0,31}$/.test(k);
  if (!plain(t) || !Number.isInteger(t.rev) || t.rev < 1 || !plain(t.look) || !plain(t.values)) return false;
  if (Buffer.byteLength(JSON.stringify(t.look)) + Buffer.byteLength(JSON.stringify(t.values)) > 65536) return false;
  if (!line(t.look.title, 120) || !Array.isArray(t.look.parts) || t.look.parts.length < 1 || t.look.parts.length > 40) return false;
  if (Object.keys(t.look).some((k) => k !== 'title' && k !== 'parts')) return false;
  const names = new Set();
  for (const p of t.look.parts) {
    if (!plain(p) || p.kind !== 'list' || !varName(p.name) || names.has(p.name)) return false;
    if ('label' in p && p.label !== undefined && !line(p.label, 120)) return false;
    if (Object.keys(p).some((k) => k !== 'kind' && k !== 'name' && k !== 'label')) return false;
    names.add(p.name);
  }
  const vKeys = Object.keys(t.values);
  if (vKeys.length !== names.size || vKeys.some((k) => !names.has(k))) return false;
  for (const k of vKeys) {
    const arr = t.values[k];
    if (!Array.isArray(arr) || arr.length > 200) return false;
    for (const item of arr) {
      if (!plain(item) || !line(item.text, 200) || typeof item.done !== 'boolean' || Object.keys(item).length !== 2) return false;
    }
  }
  if (!plain(t.last) || ['added', 'removed', 'ticked', 'unticked'].some((k) => !Array.isArray(t.last[k]) || t.last[k].some((x) => !line(x, 200)))) return false;
  return (t.by === 'him' || t.by === 'her') && typeof t.at === 'string' && typeof t.back === 'boolean';
}

/** The front's own headers for its page, so that a check runs under the real rules; `open` as for the one account that may speak. */
function pageHeaders(open) {
  const reply = fs.readFileSync(path.join(__dirname, '..', '..', 'rs', 'bins', 'noevia-server', 'src', 'reply.rs'), 'utf8');
  const text = (name) => new RegExp(`pub const ${name}: &str = "([^"]+)"`).exec(reply)[1];
  return { 'content-security-policy': text('CSP'), 'permissions-policy': text(open ? 'PERMISSIONS_POLICY_HEARS' : 'PERMISSIONS_POLICY') };
}

// QA_NOVIE_HEAR=1: he may speak into the box, too. `hears` is that switch; POST /api/qa-novie-tab {"set":{"ear":"busy"}} makes the made-up listening service say
// no (any of its codes, `lost`, or `ok` again), {"set":{"closed":true}} serves the next page without leave for the microphone.
module.exports = (on, port, hears = false) => {
  if (!on) return { flag: {}, serve: () => false, hear: () => false, page: () => ({}) };
  const { makeDoor, signed, cbor, PIECE } = require(path.join(__dirname, '..', '..', 'rs', 'contracts', 'novie-door', 'made-up-door.cjs'));
  const door = makeDoor({ rpId: 'localhost', origins: [`http://localhost:${port}`] });
  const ears = require(path.join(__dirname, '..', '..', 'rs', 'contracts', 'novie-hear', 'made-up-ear.cjs'));
  let gone = false, ear = 'ok', closed = false;
  const sounds = [];
  /** The challenges for a passkey of a new device, each good once. */
  const given = new Map();
  /** The door's lines for one request, without what belongs to the line itself. */
  const ask = (fields, each, over) => {
    if (gone) { over('lost'); return; }
    let last = null;
    door.handle(JSON.stringify({ v: 1, id: crypto.randomUUID(), ...fields }), (text) => {
      const { v, id, n, ...line } = JSON.parse(text);
      last = line.event;
      each(line);
    }, () => over(last === 'end' || last === 'error' ? null : 'lost'));
  };
  const all = (fields) => new Promise((resolve) => { const lines = []; ask(fields, (l) => lines.push(l), (lost) => resolve(lost ? [{ event: 'error', code: lost, retry_after: null }] : lines)); });
  const cookies = (value, age) => [PREFIX, '/api/auth/logout'].map((at) => `${COOKIE}=${value}; Path=${at}; Max-Age=${age}; HttpOnly; Secure; SameSite=Strict`);

  async function answer(req, res, route, b, query) {
    const said = (status, body, more = {}) => { res.writeHead(status, { 'content-type': 'application/json', 'cache-control': 'no-store', date: new Date().toUTCString(), ...more }); res.end(JSON.stringify(body)); };
    const pass = (/(?:^|;\s*)noevia_novie_pass=([^;]+)/.exec(req.headers.cookie || '') || [])[1];
    const refuse = (e) => said(STATUS[e.code] ?? 503, e, e.code === 'locked' ? { 'set-cookie': cookies('', 0) } : {});
    const locked = () => refuse({ event: 'error', code: 'locked', retry_after: null });
    const one = async (fields, good) => { const [first] = await all(fields); if (first.event === 'error') refuse(first); else { const { event, for: _, ...rest } = first; good(rest); } };
    // As the front does: his passkey never signs the door's own bytes.
    const toSign = (purpose, x) => ({ ...x, options: { ...x.options, challenge: signed(purpose, Buffer.from(x.options.challenge, 'base64url')).toString('base64url') } });
    if (route === 'GET /status') { await one({ do: 'status', ...(pass ? { pass } : {}) }, (s) => said(200, s)); return; }
    if (route === 'GET /history') {
      if (!pass) { locked(); return; }
      const lines = await all({ do: 'history', pass, limit: Number(query.get('limit') || 50), ...(query.get('before') ? { before: query.get('before') } : {}) });
      if (lines[0].event === 'error') { refuse(lines[0]); return; }
      said(200, { messages: lines.filter((l) => l.event === 'message').map(({ event, ...m }) => m), older: lines.find((l) => l.event === 'page').older });
      return;
    }
    if (route === 'POST /unlock') { await one({ do: 'unlock', ...b, ...(b.step === 'lock' ? { pass } : {}) }, (x) => (x.pass ? said(200, { until: x.until }, { 'set-cookie': cookies(x.pass, 43200) }) : said(200, x.options ? toSign('unlock', x) : x))); return; }
    if (route === 'POST /stop') { await one({ do: 'stop', ...b }, () => said(200, { stopping: true })); return; }
    if (route === 'POST /drop') { if (!pass) { locked(); return; } await one({ do: 'drop', pass, ...b }, () => said(200, { dropped: true })); return; }
    if (route === 'POST /file') {
      if (!pass) { locked(); return; }
      const f = new URLSearchParams(String(req.headers['x-novie-file'])), bytes = Buffer.concat(req.qaBytes ?? []);
      const lines = [];
      await new Promise((r) => {
        const line = door.handle(JSON.stringify({ v: 1, id: crypto.randomUUID(), do: 'file', pass, name: f.get('name'), size: Number(f.get('size')), sha256: f.get('sha256') }), (x) => lines.push(JSON.parse(x)), r);
        for (let at = lines[0]?.have ?? 0; line?.more && at < bytes.length; at += PIECE) line.more(JSON.stringify({ data: bytes.subarray(at, at + PIECE).toString('base64') }));
      });
      const end = lines.at(-1);
      if (end.event === 'error') refuse({ event: 'error', code: end.code, retry_after: end.retry_after }); else said(200, { file: lines[0].file });
      return;
    }
    if (route === 'GET /picture') {
      if (!pass) { locked(); return; }
      const lines = await all({ do: 'picture', pass, picture: query.get('picture') });
      if (lines[0].event === 'error') { refuse(lines[0]); return; }
      const bytes = Buffer.concat(lines.filter((l) => l.event === 'piece').map((l) => Buffer.from(l.data, 'base64')));
      res.writeHead(200, { 'content-type': bytes[0] === 0x47 ? 'image/gif' : bytes[0] === 0x89 ? 'image/png' : 'image/jpeg', 'cache-control': 'no-store', 'content-security-policy': "default-src 'none'; sandbox" });
      res.end(bytes);
      return;
    }
    if (route === 'POST /seen') { if (!pass) { locked(); return; } await one({ do: 'seen', pass, ...b }, (x) => said(200, x)); return; }
    if (route === 'POST /key') {
      const { step, ask: which } = b, late = () => refuse({ event: 'error', code: 'challenge_over', retry_after: null });
      if (['begin', 'answer', 'refuse', 'noted'].includes(step) && !pass) { locked(); return; }
      if (step === 'can') { const [x] = await all({ do: 'add_key', step: 'wait', ask: `k_${'0'.repeat(22)}` }); said(200, { can: x.event === 'key_state' }); return; }
      if (step === 'make') {
        const token = crypto.randomBytes(16).toString('base64url'), challenge = crypto.randomBytes(32).toString('base64url');
        given.set(token, challenge);
        said(200, { token, options: { challenge, rp: { name: 'noevia', id: 'localhost' }, user: { id: crypto.randomBytes(32).toString('base64url'), name: 'Novie', displayName: 'Novie' }, pubKeyCredParams: [-8, -7, -257].map((alg) => ({ alg, type: 'public-key' })), timeout: 60000, attestation: 'none', excludeCredentials: [], authenticatorSelection: { residentKey: 'preferred', userVerification: 'required', requireResidentKey: false }, extensions: { credProps: true }, hints: [] } });
        return;
      }
      if (step === 'ask') {
        // The front checks the registration with the code of its own passkeys and reads the key out of it; this reads the same places.
        const challenge = given.get(b.token), { response } = b.credential;
        given.delete(b.token);
        if (!challenge) { late(); return; }
        const client = JSON.parse(Buffer.from(response.clientDataJSON, 'base64url')), data = cbor(Buffer.from(response.attestationObject, 'base64url')).value.get('authData'), long = data.readUInt16BE(53);
        if (client.challenge !== challenge || client.type !== 'webauthn.create' || client.origin !== `http://localhost:${port}` || (data[32] & 0x45) !== 0x45) { refuse({ event: 'error', code: 'touch_refused', retry_after: null }); return; }
        const rest = data.subarray(55 + long), key = rest.subarray(0, rest.length - cbor(rest).rest.length);
        await one({ do: 'add_key', step, key: { id: data.subarray(55, 55 + long).toString('base64url'), public: key.toString('base64url') }, name: b.name }, (x) => said(200, { ask: x.ask, number: x.number, until: x.until }));
        return;
      }
      await one({ do: 'add_key', ...b, ...(pass && !['wait', 'drop'].includes(step) ? { pass } : {}), ask: which }, (x) => said(200, x.options ? toSign('add-key', x) : x.state ? { state: x.state } : step === 'answer' ? { name: x.name, at: x.at, count: x.count } : { [step === 'refuse' ? 'refused' : 'noted']: true }));
      return;
    }
    if (route === 'GET /things') {
      if (!pass) { locked(); return; }
      const lines = await all({ do: 'things', pass });
      if (lines[0]?.event === 'error') { refuse(lines[0]); return; }
      const list = lines.filter((l) => l.event === 'thing').map(({ event, ...t }) => t);
      if (list.some((t) => !validThingSnapshot(t))) { refuse({ event: 'error', code: 'bad_thing', retry_after: null }); return; }
      said(200, { things: list });
      return;
    }
    if (route === 'GET /thing') {
      if (!pass) { locked(); return; }
      const id = query.get('thing');
      if (!id) { refuse({ event: 'error', code: 'bad_request', retry_after: null }); return; }
      await one({ do: 'thing', pass, thing: id }, (x) => {
        if (!validThingSnapshot(x)) { refuse({ event: 'error', code: 'bad_thing', retry_after: null }); return; }
        said(200, x);
      });
      return;
    }
    if (route === 'POST /thing') {
      if (!pass) { locked(); return; }
      const reqFields = b?.back === true ? { do: 'thing-back', pass, thing: b.thing, base: b.base } : { do: 'thing-set', pass, thing: b?.thing, base: b?.base, set: b?.set };
      const [first] = await all(reqFields);
      if (first.event === 'error') { refuse(first); return; }
      const { event, ...rest } = first;
      if (!validThingSnapshot(rest)) { refuse({ event: 'error', code: 'bad_thing', retry_after: null }); return; }
      if (event === 'changed') { said(409, { changed: true, ...rest }); return; }
      said(200, rest);
      return;
    }
    if (route === 'POST /approval') {
      if (b.choice === 'once' && !pass) { locked(); return; }
      await one({ do: 'approval', ...b, ...(b.choice === 'once' ? { pass } : {}) }, (x) => said(200, x.choice ? { choice: x.choice } : toSign('once', x)));
      return;
    }
    if (route !== 'POST /send') { said(404, { error: 'Not found' }); return; }
    if (!pass) { locked(); return; }
    res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store, no-transform', date: new Date().toUTCString() });
    const tell = (l) => { if (!res.destroyed) res.write(`data: ${JSON.stringify(l)}\n\n`); };
    ask({ do: 'send', pass, ...b }, tell, (lost) => { if (lost) tell({ event: 'error', code: lost, retry_after: null }); res.end(); });
  }

  return {
    flag: { novieTab: true, ...(hears ? { novieHears: true } : {}) },
    page: () => (hears ? pageHeaders(!closed) : {}),
    /** Before the stub reads a body as text: this one is sound. */
    hear(req, res, p) {
      if (!hears || p !== `${PREFIX}/hear` || req.method !== 'POST') return false;
      const pieces = [];
      req.on('data', (d) => pieces.push(d));
      req.on('end', async () => {
        const sound = Buffer.concat(pieces);
        const say = (status, body) => { res.writeHead(status, { 'content-type': 'application/json', 'cache-control': 'no-store' }); res.end(JSON.stringify(body)); };
        const no = (code, status) => say(status, { event: 'error', code });
        const pass = (/(?:^|;\s*)noevia_novie_pass=([^;]+)/.exec(req.headers.cookie || '') || [])[1];
        const [state] = pass ? await all({ do: 'status', pass }) : [];
        if (!state?.unlocked) { no('locked', 423); return; }
        if (sound.length > ears.LONGEST) { no('too_long', 413); return; }
        const view = new Int16Array(sound.buffer.slice(sound.byteOffset, sound.byteOffset + sound.length));
        sounds.push({ bytes: sound.length, loudest: view.reduce((top, v) => Math.max(top, Math.abs(v)), 0), type: req.headers['content-type'] });
        if (ear !== 'ok') { no(ear, ear === 'busy' ? 429 : 503); return; }
        const said = ears.answer({ v: 1, id: 'qa', do: 'hear', bytes: sound.length }, sound);
        setTimeout(() => { if (said.event === 'text') say(200, { text: said.text }); else no(said.code, 400); }, 700);
      });
      return true;
    },
    serve(req, res, p, b) {
      if (p === '/api/qa-novie-tab') {
        if (b.set) { door.set(b.set); if ('gone' in b.set) gone = b.set.gone; if ('ear' in b.set) ear = b.set.ear; if ('closed' in b.set) closed = b.set.closed; }
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ sounds, key: { id: door.key.id, privateKey: door.key.privateKey }, heard: door.heard.map((h) => ({ ...h, pass: h.pass ? 'yes' : undefined })), touches: door.touches, history: door.history, dropped: door.dropped, things: [...door.things.values()].map((e) => e.versions[e.versions.length - 1]) }));
        return true;
      }
      if (!p.startsWith(`${PREFIX}/`)) return false;
      void answer(req, res, `${req.method} ${p.slice(PREFIX.length)}`, b, new URL(req.url, 'http://h').searchParams);
      return true;
    },
  };
};
