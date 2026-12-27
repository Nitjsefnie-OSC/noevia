'use strict';
// "Connect Gmail" on screen, against a made-up mail service: where it is found, what stands there in each state, and what each press does.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GOOGLE = 'https://accounts.google.com/o/oauth2/v2/auth?client_id=made-up';
const row = (more = {}) => ({ id: 'his', state: 'none', address: null, since: null, lastRead: null, endedAt: null, reason: null, rights: [], checkedAt: null, last: null, lastTry: null, ...more });
const ON = { state: 'connected', address: 'someone@example.org', since: '2026-12-01T10:00:00Z', rights: ['read'] };
/** A made-up server. `accounts` may be changed while the page is open; `connect` and `end` answer the two writes. */
const service = (accounts, more = {}) => {
  const s = { accounts, flag: true, status: 200, connect: () => ({ url: GOOGLE, until: '2026-12-30T18:16:00Z' }), end: () => { s.accounts = [row()]; return { disconnected: true, revokedAtGoogle: true }; }, ...more };
  s.handler = async (rel, method) => {
    if (rel === '/api/features') return { flags: s.flag ? { mail: true } : {} };
    if (rel === '/api/mail/accounts') return s.status === 200 ? { accounts: s.accounts } : json({}, s.status);
    if (/^\/api\/mail\/accounts\/\w+\/connect$/.test(rel) && method === 'POST') return s.connect();
    if (/^\/api\/mail\/accounts\/\w+$/.test(rel) && method === 'DELETE') return s.end();
    return json({}, 404);
  };
  return s;
};
const keep = (d, id, result) => d.w.sessionStorage.setItem('noevia.v2.mail.return', JSON.stringify({ by: 'u1', id, result, at: Date.now() }));

/** The cards alone, with a spy in place of leaving the page. */
async function cards(d, { strict = false } = {}) {
  const { MailCards, useMail } = await d.ssr('/src/v2/shell/MailPane.tsx');
  const left = [];
  const leave = (url) => left.push(url);
  const Host = () => d.React.createElement(MailCards, { mail: useMail(true, leave) });
  const el = d.React.createElement(Host);
  await d.mount(strict ? d.React.createElement(d.React.StrictMode, null, el) : el);
  await d.waitFor(() => !d.q('[data-mail-loading]'), { what: 'the answer' });
  return left;
}
const note = (d) => d.q('[data-mail-note]')?.textContent.trim() ?? '';
const writes = (d) => d.requests.filter((r) => r.method !== 'GET').map((r) => `${r.method} ${r.url}`);
const withService = (s, fn, opts = {}) => withDom(server, { hash: '#/settings/mail', handler: s.handler, ...opts }, (d) => fn(d, s));

async function settings(d, isMobile = false) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  if (isMobile) d.w.matchMedia = global.matchMedia = (q) => ({ matches: /max-width/.test(q), media: q, addEventListener() {}, removeEventListener() {} });
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Host)));
  await d.settle(150);
}

test('without the server’s yes nothing of it shows: no page, no search hit, no request; its address opens the page beside it', async () => {
  await withService(service([row()], { flag: false }), async (d) => {
    await settings(d);
    await d.waitFor(() => d.w.location.hash === '#/settings/providers', { what: 'the page beside it' });
    assert.ok(!d.q('[data-settings-page-btn="mail"]'));
    for (const word of ['mail', 'Gmail', 'google']) { await d.setValue(d.q('[data-settings-search]'), word); assert.ok(!d.q('[data-settings-page-btn="mail"]'), word); }
    assert.ok(!d.requests.some((r) => r.url.startsWith('/api/mail')));
  });
});

test('with it: a page of its own on a wide screen, found as mail, Gmail and Google', async () => {
  await withService(service([row()]), async (d) => {
    await settings(d);
    await d.waitFor(() => d.q('[data-mail="his"]'), { what: 'the mailbox' });
    assert.equal(d.q('[data-settings-page] h1').textContent, 'Mail');
    for (const word of ['mail', 'Gmail', 'google', 'inbox']) { await d.setValue(d.q('[data-settings-search]'), word); assert.ok(d.q('[data-settings-page-btn="mail"]'), word); }
  });
});

test('the search of the whole app and of a phone names it only when it is there, in every language', async () => {
  const s = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  const { destinationHits } = await server.ssrLoadModule('/src/v2/lib/rail-search.ts');
  const phone = (q, offered) => s.searchConsolidatedSettings(false, q, (id) => id, (p) => p, s.SETTINGS_KEYWORDS, offered).some((m) => m.sectionId === 'mail');
  for (const q of ['mail', 'gmail', 'google']) { assert.ok(phone(q, ['Mail']), q); assert.ok(!phone(q), `${q}, not offered`); assert.ok(destinationHits(q, [], [...s.SETTINGS_PAGE_LIST, 'Mail']).some((m) => m.slug === 'mail'), q); }
  assert.deepEqual(s.resolveSettingsRoute('accounts-ai', false, 'mail'), { groupId: 'accounts-ai', sectionId: 'mail', redirected: false });
  assert.equal(s.resolveSettingsPage('accounts-ai', false, 'mail').canonical, '#/settings/mail');
});

test('a phone’s closed section says the state in one short line', async () => {
  await withService(service([]), async (d) => {
    const { mailSummary } = await d.ssr('/src/v2/shell/MailPane.tsx'); const { useT } = await d.ssr('/src/v2/i18n/index.ts'); const { parseMailAccount } = await d.ssr('/src/shared/mail-api.ts');
    let t; const Get = () => { t = useT(); return null; };
    await d.mount(d.React.createElement(Get));
    const say = (...rows) => mailSummary(t, { kind: 'accounts', accounts: rows.map((r) => parseMailAccount(r)) });
    const hers = { id: 'novie', state: 'connected', rights: ['modify'] };
    assert.equal(say(row(ON)), 'Connected'); assert.equal(say(row(ON), row(hers)), 'Connected');
    assert.equal(say(row(), row(hers)), 'Your Gmail: Not connected');
    assert.equal(say(row({ ...ON, rights: [] })), 'Other rights than planned');
    assert.equal(mailSummary(t, { kind: 'failed' }), 'Can’t be checked just now'); assert.equal(mailSummary(t, { kind: 'hidden' }), '');
  });
});

test('before the first Connect the four sentences stand there in one size; one press opens Google once, a double press too', async () => {
  let open; const gate = new Promise((r) => { open = r; });
  await withService(service([row()], { connect: async () => { await gate; return { url: GOOGLE }; } }), async (d) => {
    const left = await cards(d);
    const before = d.qa('[data-mail-before] li');
    assert.equal(before.length, 4);
    assert.equal(new Set(before.map((li) => li.className)).size, 1, 'the same size');
    assert.match(before[2].textContent, /isn’t sealed off/);
    assert.match(d.q('[data-mail-what]').textContent, /could read it, never send, change or delete/);
    const button = d.q('[data-mail-connect]');
    await d.act(async () => { button.click(); button.click(); });
    assert.equal(button.textContent, 'Opening Google…'); assert.ok(button.disabled);
    open(); await d.settle();
    assert.deepEqual(writes(d), ['POST /api/mail/accounts/his/connect']);
    assert.deepEqual(left, [GOOGLE]);
    assert.ok(d.q('[data-mail-connect]').disabled, 'pressed until the page is left');
    // The browser's own Back can bring this very page back.
    const e = new d.w.Event('pageshow'); Object.defineProperty(e, 'persisted', { value: true });
    await d.act(async () => { d.w.dispatchEvent(e); }); await d.settle();
    assert.ok(!d.q('[data-mail-connect]').disabled);
  });
});

test('an address that is not Google’s is not opened, and what the server refuses is said', async () => {
  const cases = [
    [() => ({ url: 'https://example.org/accounts.google.com' }), /didn’t work\. Nothing was connected/],
    [() => json({ code: 'service', error: 'made-up <b>text</b>' }, 503), /mail service didn’t answer\. Nothing was connected/],
    [() => json({ code: 'other', error: 'made-up <b>text</b>' }, 500), /didn’t work\. Nothing was connected/],
    [() => { throw new Error('made-up <b>text</b>'); }, /didn’t work\. Nothing was connected/],
  ];
  for (const [connect, says] of cases) await withService(service([row()], { connect }), async (d) => {
    const left = await cards(d);
    await d.click(d.q('[data-mail-connect]')); await d.settle();
    assert.deepEqual(left, []); assert.match(note(d), says);
    assert.ok(!d.text().includes('made-up'), 'no text of the server');
    assert.ok(!d.q('[data-mail-connect]').disabled);
  });
  const s = service([row()], { connect: () => { s.accounts = [row(ON)]; return json({ code: 'connected' }, 409); } });
  await withService(s, async (d) => {
    await cards(d); await d.click(d.q('[data-mail-connect]')); await d.settle();
    assert.equal(note(d), 'It is already connected.'); assert.equal(d.q('[data-mail]').dataset.mailState, 'connected');
  });
});

test('each state on screen, with its own button and no other', async () => {
  const cases = [
    [row(), 'Connect Gmail', null], [row({ state: 'waiting' }), 'Start again', null], [row(ON), null, 'Disconnect'],
    [row({ state: 'ended', reason: 'refused', endedAt: '2026-12-12T10:00:00Z' }), 'Connect again', null],
    [row({ ...ON, rights: ['read', 'modify'] }), null, 'Disconnect'],
    [row({ state: 'unknown', last: 'connected', checkedAt: '2026-12-01T10:00:00Z' }), null, null], [row({ state: '<b>new</b>' }), null, null],
  ];
  for (const [account, connect, end] of cases) await withService(service([account]), async (d) => {
    await cards(d);
    assert.equal(d.q('[data-mail-connect]')?.textContent ?? null, connect, account.state);
    assert.equal(d.q('[data-mail-disconnect]')?.textContent ?? null, end, account.state);
    assert.equal(!!d.q('[data-mail-retry]'), !connect && !end, account.state);
    assert.ok(!d.text().includes('new'));
    if (account.rights.length === 2) { assert.match(d.text(), /Google gave other rights than planned\. Please disconnect and connect again\./); assert.doesNotMatch(d.text(), /Can’t be checked|Connected since|can read it/); assert.ok(!d.q('[data-mail-what]')); }
    if (!connect && !end) assert.ok(!d.q('[data-mail-what]'), 'nothing is promised while it can’t be checked');
  });
});

test('Novie’s own mailbox comes second, says what is sent and what stays a draft, and has no button for that', async () => {
  await withService(service([row({ id: 'novie', state: 'connected', address: 'novie@example.org', rights: ['modify'] }), row(), row({ id: 'third' })]), async (d) => {
    await cards(d);
    assert.deepEqual(d.qa('[data-mail]').map((x) => x.dataset.mail), ['his', 'novie']);
    const hers = d.q('[data-mail="novie"]');
    assert.match(hers.textContent, /Mail to anybody else stays a draft for now\./);
    assert.deepEqual([...hers.querySelectorAll('button')].map((b) => b.textContent), ['Disconnect']);
  });
});

test('back from Google: said once at its mailbox, also when React mounts twice, and never against what the mailbox says', async () => {
  await withService(service([row({ lastTry: { address: 'other@example.org', at: '2026-12-30T18:05:00Z' } })]), async (d) => {
    keep(d, 'his', 'other_account');
    await cards(d, { strict: true });
    assert.equal(note(d), 'That was another Google account (other@example.org). Nothing was connected.');
    assert.equal(d.w.sessionStorage.getItem('noevia.v2.mail.return'), null);
  });
  await withService(service([row()]), async (d) => { keep(d, 'his', 'cancelled'); await cards(d); assert.match(note(d), /^You pressed Cancel at Google\./); });
  await withService(service([row()]), async (d) => { keep(d, 'his', 'connected'); await cards(d); assert.equal(note(d), ''); assert.doesNotMatch(d.text(), /That worked/); });
  await withService(service([row(ON)]), async (d) => { keep(d, 'his', 'connected'); await cards(d); assert.equal(note(d), 'That worked: it is connected.'); });
  await withService(service([row(ON)]), async (d) => { keep(d, 'his', 'cancelled'); await cards(d); assert.equal(note(d), ''); });
  await withService(service([row()]), async (d) => { keep(d, null, 'not_here'); await cards(d); assert.match(d.q('[data-mail-note="all"]').textContent, /aren’t signed in to Noevia\. Nothing was connected\. Try it on your computer/); });
  await withService(service([row()]), async (d) => { keep(d, 'novie', 'too_old'); await cards(d); assert.match(d.q('[data-mail-note="all"]').textContent, /too old/); });
});

test('disconnect asks once, and says no more than the mail service did', async () => {
  const run = (end, check) => { const s = service([row(ON)], end ? { end: () => end(s) } : {}); return withService(s, async (d) => {
    await cards(d);
    await d.click(d.q('[data-mail-disconnect]')); await d.settle();
    assert.deepEqual(writes(d), [], 'nothing before the yes');
    assert.match(d.q('[role="alertdialog"]').textContent, /nothing new.*stays with her.*taken back at Google/);
    await d.act(async () => { const b = d.q('[data-mail-disconnect-yes]'); b.click(); b.click(); }); await d.settle(120);
    assert.deepEqual(writes(d), ['DELETE /api/mail/accounts/his']);
    check(d);
  }); };
  await run(null, (d) => { assert.equal(note(d), 'Disconnected, here and at Google.'); assert.equal(d.q('[data-mail]').dataset.mailState, 'none'); });
  await run((s) => { s.accounts = [row()]; return { disconnected: true, revokedAtGoogle: false, link: 'https://example.org/made-up' }; }, (d) => {
    assert.match(note(d), /^Disconnected here\. Please also take it away at Google/);
    const a = d.q('[data-mail-google]'); assert.equal(a.getAttribute('href'), 'https://myaccount.google.com/connections'); assert.match(a.rel, /noreferrer/);
  });
  await run(() => json({ code: 'service' }, 503), (d) => { assert.match(note(d), /still connected/); assert.equal(d.q('[data-mail]').dataset.mailState, 'connected'); });
  for (const end of [() => json({}, 502), () => { throw new Error('gone'); }, () => ({ disconnected: false }), () => ({})]) await run(end, (d) => { assert.match(note(d), /^No clear answer came/); assert.doesNotMatch(note(d), /^Disconnected/); });
});

test('no answer about the mailboxes: only that, whatever word came back', async () => {
  for (const [id, result] of [['his', 'cancelled'], ['his', 'something new'], ['his', 'connected'], [null, 'not_here']]) await withService(service([row(ON)], { status: 500 }), async (d, s) => {
    keep(d, id, result === 'something new' ? 'failed' : result);
    await cards(d);
    assert.equal(d.text().replace('Try again', '').trim(), 'Can’t be checked just now.', result);
    s.status = 200; await d.click(d.q('[data-mail-retry]')); await d.settle();
    assert.doesNotMatch(d.text(), /Nothing was connected/, 'and it is connected');
  });
});

test('what was asked before a press counts for nothing after it, and nothing is asked while one is on its way', async () => {
  // Disconnect: an answer from before it, and a look in between, must not bring "Connected since" back beside "Disconnected".
  let slow = null; let end;
  const s = service([row(ON)]); const plain = s.handler;
  s.handler = async (rel, method) => {
    if (rel === '/api/mail/accounts' && slow) { const old = JSON.stringify({ accounts: s.accounts }); await slow; return JSON.parse(old); }
    if (method === 'DELETE') { await new Promise((r) => { end = r; }); s.accounts = [row()]; return { disconnected: true, revokedAtGoogle: true }; }
    return plain(rel, method);
  };
  const look = (d) => d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); });
  const reads = (d) => d.requests.filter((r) => r.url === '/api/mail/accounts').length;
  await withService(s, async (d) => {
    await cards(d);
    let let_; slow = new Promise((r) => { let_ = r; });
    await look(d); slow = null; // asked before the press, answered after it
    await d.click(d.q('[data-mail-disconnect]')); await d.settle(); await d.click(d.q('[data-mail-disconnect-yes]'));
    const before = reads(d);
    await look(d); await d.settle(); assert.equal(reads(d), before, 'no look in between');
    end(); await d.settle();
    assert.equal(note(d), 'Disconnected, here and at Google.');
    let_(); await d.settle();
    assert.equal(d.q('[data-mail]').dataset.mailState, 'none', 'the late old answer changes nothing');
    assert.doesNotMatch(d.text(), /Connected since/);
  });
  // Connect: an answer from before it arrives while Google's page is on its way.
  let go; const c = service([row()], { connect: async () => { await new Promise((r) => { go = r; }); return { url: GOOGLE }; } }); const was = c.handler; let hold = null;
  c.handler = async (rel, method) => { if (rel === '/api/mail/accounts' && hold) { await hold; return { accounts: [row(ON)] }; } return was(rel, method); };
  await withService(c, async (d) => {
    const left = await cards(d);
    let free; hold = new Promise((r) => { free = r; });
    await look(d); hold = null; await d.click(d.q('[data-mail-connect]'));
    free(); await d.settle(); assert.equal(d.q('[data-mail]').dataset.mailState, 'none');
    go(); await d.settle(); assert.deepEqual(left, [GOOGLE]);
    assert.equal(JSON.parse(d.w.sessionStorage.getItem('noevia.v2.mail.return')).by, 'u1');
    // An installed app on a phone opened Google's page above this one: coming back frees the button.
    await look(d); await d.settle(); assert.ok(!d.q('[data-mail-connect]').disabled);
  });
});

test('a result that comes while the page is open is said there, and asked about', async () => {
  await withService(service([row()]), async (d) => {
    await cards(d); assert.equal(note(d), '');
    keep(d, 'his', 'too_old');
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('noevia:mail-return')); }); await d.settle();
    assert.match(note(d), /too old/); assert.equal(d.w.sessionStorage.getItem('noevia.v2.mail.return'), null);
    assert.equal(d.requests.filter((r) => r.url === '/api/mail/accounts').length, 2);
  });
});

test('the link to Google is touch-sized wherever the phone’s layout is on, not by width', async () => {
  const s = service([row(ON)], { end: () => { s.accounts = [row()]; return { disconnected: true, revokedAtGoogle: false }; } });
  await withService(s, async (d) => {
    await cards(d); await d.click(d.q('[data-mail-disconnect]')); await d.settle(); await d.click(d.q('[data-mail-disconnect-yes]')); await d.settle();
    const c = d.q('[data-mail-google]').className; assert.match(c, /phone:min-h-touch/); assert.doesNotMatch(c, /max-md:/);
  });
});

test('the word that came back is gone at sign-out and for anybody else, also without mail', async () => {
  const KEY = 'noevia.v2.mail.return'; const back = { id: 'his', result: 'cancelled', at: Date.now() };
  await withDom(server, { handler: () => ({}) }, async (d) => {
    const state = await d.ssr('/src/shared/account-device-state.ts');
    const put = (v) => d.w.sessionStorage.setItem(KEY, typeof v === 'string' ? v : JSON.stringify(v)); const got = () => JSON.parse(d.w.sessionStorage.getItem(KEY));
    put({ by: 'a', ...back }); state.clearDeviceState(); assert.equal(got(), null, 'sign-out, or the session’s end');
    put({ by: 'a', ...back }); state.claimDeviceState('b'); assert.equal(got(), null, 'another account signs in');
    put({ by: 'a', ...back }); state.claimDeviceState('a'); assert.equal(got().result, 'cancelled', 'the one who pressed signs in again');
    put(back); state.claimDeviceState('a'); assert.equal(got(), null, 'nobody pressed here');
    put({ id: null, result: 'not_here', at: Date.now() }); state.claimDeviceState('a'); assert.equal(got().by, 'a', 'a window that only knows "not signed in here": the next to sign in');
    state.claimDeviceState('b'); assert.equal(got(), null, 'and nobody after');
    const tab = await d.ssr('/src/shared/account-session.ts');
    state.claimDeviceState('a'); put({ by: 'a', ...back }); d.w.localStorage.setItem('noevia:session-account', 'b');
    // It also sets a timer for a reload that was declined, which would outlive this page.
    const timer = global.setTimeout; global.setTimeout = () => 0; try { assert.ok(tab.accountChangedElsewhere()); } finally { global.setTimeout = timer; }
    assert.equal(got(), null, 'another tab changed the account');
    put('{'); state.claimDeviceState('a'); assert.equal(d.w.sessionStorage.getItem(KEY), null);
    state.clearDeviceState();
  });
  // An account without mail: gone as soon as the server has said so.
  await withService(service([], { flag: false }), async (d) => { keep(d, null, 'not_here'); await settings(d); await d.waitFor(() => !d.w.sessionStorage.getItem(KEY), { what: 'the word to go' }); });
});

test('on its way ends after ten minutes, whatever the server still says', async () => {
  await withService(service([row({ state: 'waiting' })]), async (d) => {
    const real = Date.now; let shift = 0; Date.now = () => real() + shift;
    try {
      await cards(d);
      assert.match(d.text(), /Google’s page is open/);
      const look = async () => { await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }); await d.settle(); };
      shift = 9 * 60_000; await look(); assert.match(d.text(), /Google’s page is open/);
      shift = 10 * 60_000 + 1000; await look();
      assert.doesNotMatch(d.text(), /Google’s page is open/); assert.equal(note(d), 'Nothing was connected.'); assert.equal(d.q('[data-mail-connect]').textContent, 'Connect Gmail');
    } finally { Date.now = real; }
  });
});

test('a server that fails says so and can be asked again; one without mail for this person shows nothing', async () => {
  const s = service([row(ON)], { status: 500 });
  await withService(s, async (d) => {
    await cards(d);
    assert.match(d.q('[data-mail-failed]').textContent, /Can’t be checked just now\./);
    s.status = 200; await d.click(d.q('[data-mail-retry]')); await d.settle();
    assert.equal(d.q('[data-mail]').dataset.mailState, 'connected');
  });
  await withService(service([], { status: 404 }), async (d) => { await cards(d); assert.equal(d.text().trim(), ''); });
});
