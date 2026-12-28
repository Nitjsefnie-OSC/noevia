'use strict';
// "Connect Gmail", the parts without a page: what is taken from the server and from the address, and which sentence belongs to it. Everything here is made up.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer } = require('./v2-dom-harness.cjs');

let server; let api; let back; let model; let t;
test.before(async () => {
  server = await startServer();
  api = await server.ssrLoadModule('/src/shared/mail-api.ts');
  back = await server.ssrLoadModule('/src/v2/lib/mail-return.ts');
  model = await server.ssrLoadModule('/src/v2/lib/mail-model.ts');
  await server.ssrLoadModule('/src/v2/i18n/settings/index.ts');
  const { EN_GB_SETTINGS } = await server.ssrLoadModule('/src/v2/i18n/settings/en-GB.ts');
  t = (key, vars = {}) => { assert.ok(EN_GB_SETTINGS[key], `a sentence for ${key}`); return EN_GB_SETTINGS[key].replace(/\{(\w+)\}/g, (_, k) => vars[k] ?? `{${k}}`); };
});
test.after(async () => { await server.close(); });

const NOW = Date.parse('2026-12-30T18:06:00Z');
const row = (more = {}) => ({ id: 'his', state: 'none', address: null, since: null, lastRead: null, endedAt: null, reason: null, rights: [], checkedAt: null, last: null, lastTry: null, ...more });
const parse = (more) => api.parseMailAccount(row(more), NOW);
const STRANGE = ['<b>x</b>', 'CONNECTED', 'connected ', '__proto__', 'constructor', '', 7, null, undefined, {}, ['connected']];
const win = (hash) => {
  const kept = new Map(); const seen = [];
  const location = { pathname: '/', search: '', hash };
  return { location, seen, kept, store: { get: (k) => kept.get(k) ?? null, set: (k, v) => { kept.set(k, v); return true; }, remove: (k) => kept.delete(k) }, history: { replaceState: (_s, _t, url) => { seen.push(url); location.hash = url.slice(url.indexOf('#')); } } };
};

test('a mailbox is read field by field, and a value off its list is dropped', () => {
  const a = parse({ state: 'connected', address: 'someone@example.org', since: '2026-12-30T18:00:00Z', lastRead: '2026-12-30T18:05:00Z', rights: ['read'], checkedAt: '2026-12-30T18:06:00Z' });
  assert.deepEqual(a, { id: 'his', state: 'connected', address: 'someone@example.org', since: Date.parse('2026-12-30T18:00:00Z'), lastRead: Date.parse('2026-12-30T18:05:00Z'), endedAt: null, reason: null, last: null, checkedAt: NOW, lastTry: null });
  for (const v of STRANGE) {
    assert.equal(parse({ state: v }).state, 'unknown', `state ${JSON.stringify(v)}`);
    assert.equal(parse({ state: 'ended', reason: v }).reason, null);
    assert.equal(parse({ state: 'unknown', last: v }).last, null);
    assert.equal(api.parseMailAccount(row({ id: v }), NOW), null);
  }
  for (const v of ['<img src=x>@example.org', 'a b@example.org', 'someone@example', 'Subject: hello', `${'a'.repeat(300)}@example.org`, 'someone@example.org\nBcc: x@example.org', {}, 3]) {
    assert.equal(parse({ address: v }).address, null, String(v));
    assert.equal(parse({ lastTry: { address: v } }).lastTry, null);
  }
  for (const v of ['yesterday', '1970-01-01T00:00:00Z', '2099-01-01T00:00:00Z', 5, null]) assert.equal(parse({ state: 'connected', rights: ['read'], since: v }).since, null, String(v));
});

test('connected with other rights than the page promises is not shown as connected', () => {
  for (const rights of [[], ['modify'], ['read', 'modify'], ['read', 'send'], 'read', null]) {
    const a = parse({ state: 'connected', rights, checkedAt: '2026-12-30T18:06:00Z' });
    assert.equal(a.state, 'other_rights', JSON.stringify(rights));
    assert.deepEqual(model.stateWords(t, a, NOW), ['Google gave other rights than planned. Please disconnect and connect again.']);
    for (const r of back.MAIL_RESULTS) assert.equal(model.noteWords(t, { result: r }, [a]), '', `${r}: neither "that worked" nor "nothing was connected"`);
  }
  assert.equal(parse({ id: 'novie', state: 'connected', rights: ['modify'] }).state, 'connected');
  assert.equal(parse({ id: 'novie', state: 'connected', rights: ['read'] }).state, 'other_rights');
  assert.equal(parse({ state: 'other_rights' }).state, 'unknown', 'a word of the page, not of the server');
});

test('each state has its sentence, and only what is known stands in it', () => {
  const say = (more) => model.stateWords(t, parse(more), NOW).join(' ');
  assert.equal(say({}), 'Not connected.');
  assert.equal(say({ state: 'waiting' }), 'Google’s page is open. Come back here when you have allowed it.');
  assert.equal(say({ state: 'connected', rights: ['read'] }), 'Connected.');
  assert.match(say({ state: 'connected', rights: ['read'], since: '2026-12-30T18:00:00Z', lastRead: '2026-12-30T18:01:00Z' }), /^Connected since (30 Dec|Dec 30)\. Last read: 5 min\.? ago\.$/);
  assert.match(say({ state: 'connected', rights: ['read'], since: '2025-11-30T18:00:00Z', lastRead: '2026-12-30T18:05:40Z' }), /^Connected since (30 Nov 2025|Nov 30, 2025)\. Last read just now\.$/);
  const refused = say({ state: 'ended', reason: 'refused', endedAt: '2026-12-12T18:00:00Z' });
  assert.match(refused, /^Google ended the connection on (12 Dec|Dec 12)\. That happens when .*password.*taken away.*six months\. Google doesn’t say which\.$/);
  assert.match(say({ state: 'ended', reason: 'refused' }), /^Google ended the connection\. /);
  assert.match(say({ state: 'ended', reason: 'project', endedAt: '2026-12-12T18:00:00Z' }), /ended on (12 Dec|Dec 12): .*ID or secret/);
  assert.match(say({ state: 'ended', reason: 'rights' }), /allow every point/);
  assert.match(say({ state: 'ended', reason: 'switched_off' }), /Gmail API/);
  assert.equal(say({ state: 'ended', reason: 'us' }), 'You disconnected it.');
  assert.equal(say({ state: 'ended', reason: 'something new' }), 'The connection ended. The reason isn’t known.');
  assert.equal(say({ state: 'unknown' }), 'Can’t be checked just now.');
  assert.match(say({ state: 'unknown', last: 'connected', checkedAt: '2026-12-30T18:00:00Z' }), /^Can’t be checked just now\. At \d\d?:00.* it was connected\.$/);
  assert.match(say({ state: 'unknown', last: 'ended', checkedAt: '2026-12-20T18:00:00Z' }), /Last checked on (20 Dec|Dec 20,) 2026.*: ended\.$/);
  assert.equal(say({ state: 'unknown', last: 'connected' }), 'Can’t be checked just now.', 'without its time the last state is not said');
});

test('a day that ends in a full stop does not give the sentence two', () => {
  const a = parse({ state: 'connected', rights: ['read'], since: '2026-12-20T18:00:00Z', lastRead: '2026-12-30T18:01:00Z' });
  assert.deepEqual(model.stateWords((key, v = {}) => (key.endsWith('Since') ? 'Verbunden seit 20. Dez..' : `Zuletzt gelesen: vor 5 Min..${v.x ?? ''}`), a, NOW), ['Verbunden seit 20. Dez.', 'Zuletzt gelesen: vor 5 Min.']);
});

test('the way back: two words of closed lists, out of the address at once', () => {
  const at = (q) => `#/settings/accounts-ai?${q}`;
  for (const result of back.MAIL_RESULTS) assert.deepEqual(back.parseMailReturn(at(`mail=his&result=${result}`)), { id: 'his', result });
  assert.deepEqual(back.parseMailReturn(at('result=not_here')), { id: null, result: 'not_here' });
  for (const bad of ['%3Cb%3Ehello', 'CONNECTED', 'connected%20', '__proto__', '']) assert.deepEqual(back.parseMailReturn(at(`mail=${bad}&result=${bad}`)), { id: null, result: 'failed' });
  for (const other of ['#/settings/accounts-ai', '#/settings/accounts-ai#mail', '#/chat?mail=his&result=connected', at('x=1')]) assert.equal(back.parseMailReturn(other), null, other);

  const w = win(at('mail=his&result=cancelled&code=made-up-code&state=made-up-state'));
  back.leaveForGoogle('me', w.store);
  back.takeMailReturn(w, NOW, w.store);
  assert.deepEqual(w.seen, ['/#/settings/accounts-ai#mail']);
  assert.deepEqual([...w.kept.values()].map((v) => JSON.parse(v)), [{ by: 'me', id: 'his', result: 'cancelled', at: NOW }], 'nothing else of the address is kept');
  assert.deepEqual(back.keptMailReturn('me', NOW + 1000, w.store), { id: 'his', result: 'cancelled' });
  assert.equal(back.keptMailReturn('me', NOW + 11 * 60_000, w.store), null, 'and not for long');
  assert.equal(back.keptMailReturn('somebody-else', NOW + 1000, w.store), null, 'nor for anybody else');
  back.forgetMailReturn(w.store);
  assert.equal(back.keptMailReturn('me', NOW + 1000, w.store), null);
  const plain = win('#/chat'); back.takeMailReturn(plain, NOW, plain.store); assert.deepEqual(plain.seen, []);
  for (const stored of ['{', '{"id":"his","result":"<b>","at":1}', JSON.stringify({ id: 'x', result: 'rights', at: NOW + 9e6 })]) { w.kept.set('noevia.v2.mail.return', stored); assert.equal(back.keptMailReturn('me', NOW, w.store), null, stored); }
});

test('a window that never saw the press keeps only "not signed in here"', () => {
  for (const result of back.MAIL_RESULTS) {
    const w = win(`#/settings/accounts-ai?mail=his&result=${result}`);
    back.takeMailReturn(w, NOW, w.store);
    assert.equal(back.keptMailReturn('me', NOW, w.store)?.result ?? null, result === 'not_here' ? 'not_here' : null, result);
  }
});

test('the result leaves the address before anything else of the page reads it', () => {
  const main = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'main.tsx'), 'utf8');
  const at = (s) => { const i = main.indexOf(s); assert.ok(i > 0, s); return i; };
  assert.ok(at('\ntakeMailReturn(window);') < at('= entryAction({'));
  assert.ok(at('\ntakeMailReturn(window);') < at('const openedWith = window.location.href'));
  assert.ok(at("addEventListener('hashchange', () => { if (parseMailReturn(") < at('createRoot(document'));
});

test('each result has its sentence; what the mailbox says counts for more than the word from the address', () => {
  const none = parse({}); const on = parse({ state: 'connected', rights: ['read'] });
  const say = (r, ...about) => model.noteWords(t, { result: r }, about.length ? about : [none]);
  const said = back.MAIL_RESULTS.filter((r) => r !== 'connected').map((r) => say(r));
  assert.equal(new Set(said).size, said.length, 'no two results read the same');
  for (const s of said) assert.match(s, /Nothing was connected\./);
  assert.match(say('not_here'), /aren’t signed in to Noevia/);
  assert.match(say('project'), /ID and secret of your Google project/);
  for (const s of said) assert.doesNotMatch(s, /\bstep \d/i, 'there is no list with steps to point at');
  assert.equal(say('connected', on), 'That worked: it is connected.');
  for (const a of [none, parse({ state: 'waiting' }), parse({ state: 'unknown' })]) assert.equal(say('connected', a), '', 'an address alone connects nothing');
  for (const r of back.MAIL_RESULTS) if (r !== 'connected') assert.equal(say(r, on), '', `${r} beside a connected mailbox`);
  for (const r of back.MAIL_RESULTS) { assert.equal(say(r, parse({ state: 'unknown' })), '', `${r}, not checked`); assert.equal(model.noteWords(t, { result: r }, []), '', `${r}, no answer`); }
  // The rest of what is said once, beside a state that says otherwise.
  for (const end of ['both', 'here']) { assert.equal(model.noteWords(t, { end }, [on]), '', 'never "disconnected" beside "connected"'); assert.match(model.noteWords(t, { end }, [none]), /^Disconnected/); }
  assert.equal(model.noteWords(t, { end: 'service' }, [none]), ''); assert.match(model.noteWords(t, { end: 'service' }, [on]), /still connected/);
  assert.equal(model.noteWords(t, { say: 'already' }, [none]), ''); assert.equal(model.noteWords(t, { say: 'nothing' }, [on]), '');
  assert.equal(say('other_account', parse({ lastTry: { address: 'other@example.org', at: '2026-12-30T18:05:00Z' } })), 'That was another Google account (other@example.org). Nothing was connected.');
  assert.equal(say('other_account'), 'That was another Google account. Nothing was connected.');
});

test('only Google’s own sign-in page is ever opened', () => {
  assert.equal(api.googleAddress('https://accounts.google.com/o/oauth2/v2/auth?x=1'), 'https://accounts.google.com/o/oauth2/v2/auth?x=1');
  for (const bad of ['http://accounts.google.com/', 'https://accounts.google.com.example.org/', 'https://example.org/?accounts.google.com', 'https://accounts.google.com@example.org/', 'https://user:pw@accounts.google.com/', 'https://accounts.google.com:8443/', 'javascript:alert(1)', '//accounts.google.com/', '', null, {}]) assert.equal(api.googleAddress(bad), null, String(bad));
  assert.equal(model.GOOGLE_CONNECTIONS, 'https://myaccount.google.com/connections');
});

test('no language names a number of a step, and the four sentences before the first Connect are there in all nine', async () => {
  for (const lang of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const words = Object.values(await server.ssrLoadModule(`/src/v2/i18n/settings/${lang}.ts`)).find((v) => v && typeof v === 'object');
    for (const k of ['who', 'chat', 'open', 'end']) assert.ok(words[`settings.mail.before.${k}`]?.length > 40, `${lang} ${k}`);
    assert.match(words['settings.mail.before.chat'], /Claude.*ChatGPT/);
    for (const [k, v] of Object.entries(words)) if (k.startsWith('settings.mail.')) assert.doesNotMatch(v, /\d/, `${lang} ${k}`);
  }
});
