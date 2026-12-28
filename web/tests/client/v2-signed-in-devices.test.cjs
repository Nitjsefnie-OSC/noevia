'use strict';
// #231: Settings > Account > "Signed-in devices" with hundreds of sessions. This device comes first with its own sign-out, the rest follow
// most-recent first, and the list opens short with "Show more". jsdom through Vite SSR with a fetch stub that records every request.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const NOW = Date.now();
/** `n` sessions, newest first by lastSeenAt; `flag(i)` decides what `current` holds on entry i (undefined = no field). */
function sessions(n, flag = () => undefined) {
  return Array.from({ length: n }, (_, i) => {
    const s = { id: `s${i + 1}`, createdAt: NOW - (i + 1) * 90000, lastSeenAt: NOW - (i + 1) * 60000, expiresAt: NOW + 1e9, userAgent: `Browser ${i + 1}` };
    const c = flag(i);
    if (c !== undefined) s.current = c;
    return s;
  });
}

async function open(d, list, signOut = async () => {}) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AccountPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const user = { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', diaryEnabled: true };
  await d.mount(d.React.createElement(SessionContext.Provider, { value: { user, signOut } }, d.React.createElement(AccountPane)));
  await d.settle();
  return list;
}
const world = (list, calls = []) => ({ handler: (rel, method) => {
  if (rel === '/api/profile' && method === 'GET') return { user: { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', disabled: false, diaryEnabled: true }, passkeys: [], sessions: list };
  if (/^\/api\/auth\/sessions\//.test(rel) && method === 'DELETE') { calls.push(rel); return { ok: true }; }
  return undefined;
} });
const section = (d) => d.qa('section').find((s) => s.querySelector('h3')?.textContent === 'Signed-in devices');
const rows = (d) => [...section(d).querySelectorAll('ul > li')];
const rowName = (li) => li.querySelector('[data-device-name]').textContent;
const rawOf = (li) => li.querySelector('[data-device-raw]').textContent;
const signOutOf = (li) => li.querySelector('button[aria-label^="Sign out"]');
const count = (d) => section(d).querySelector('[role="status"]')?.textContent ?? '';

test('this device comes first with the label and its own sign-out; the other devices are capped below it', async () => {
  const list = sessions(307, (i) => (i === 149 ? true : undefined));
  const signOut = [];
  await withDom(server, { role: 'member', handler: world(list).handler }, async (d) => {
    await open(d, list, async () => { signOut.push('out'); });
    const r = rows(d);
    assert.equal(r.length, 6, 'this device plus the 5 most recent others');
    assert.equal(rowName(r[0]), 'This device');
    assert.equal(section(d).querySelector('ul').tagName, 'UL', 'a real list');
    assert.match(signOutOf(r[0]).textContent, /^Sign out$/);
    assert.deepEqual(r.slice(1).map(rawOf), ['Browser 1', 'Browser 2', 'Browser 3', 'Browser 4', 'Browser 5'], 'newest first; the current entry is not repeated');
    assert.equal(count(d), '307 devices, showing 6');
    await d.click(signOutOf(r[0]));
    assert.deepEqual(signOut, ['out'], 'signing out this device is the normal sign-out');
    assert.equal(d.requests.filter((q) => q.method === 'DELETE').length, 0, 'it revokes no other session');
  });
});

test('Show more reveals 20 more and the count follows; Show fewer goes back', async () => {
  const list = sessions(307, (i) => (i === 3 ? true : undefined));
  await withDom(server, { role: 'member', handler: world(list).handler }, async (d) => {
    await open(d, list);
    const more = () => d.qa('button').find((b) => b.textContent.trim() === 'Show more');
    await d.click(more());
    assert.equal(rows(d).length, 26);
    assert.equal(count(d), '307 devices, showing 26');
    assert.equal(section(d).querySelector('[role="status"]').getAttribute('aria-live'), 'polite');
    for (let i = 0; i < 20; i++) if (more()) await d.click(more());
    assert.equal(rows(d).length, 307, 'everything is reachable');
    assert.equal(more(), undefined, 'no Show more once all are shown');
    await d.click(d.qa('button').find((b) => b.textContent.trim() === 'Show fewer devices'));
    assert.equal(rows(d).length, 6);
  });
});

test('without any current flag there is no This device marker and the list is still capped', async () => {
  const list = sessions(307);
  await withDom(server, { role: 'member', handler: world(list).handler }, async (d) => {
    await open(d, list);
    assert.equal(rows(d).length, 5);
    assert.ok(!section(d).textContent.includes('This device'));
    assert.equal(count(d), '307 devices, showing 5');
  });
});

test('a non-boolean current is treated as absent', async () => {
  for (const junk of ['true', 1, {}, null, 'yes']) {
    const list = sessions(12, (i) => (i === 4 ? junk : undefined));
    await withDom(server, { role: 'member', handler: world(list).handler }, async (d) => {
      await open(d, list);
      assert.ok(!section(d).textContent.includes('This device'), `current: ${JSON.stringify(junk)}`);
      assert.equal(rows(d).length, 5);
    });
  }
});

test('the rest are sorted by last use, newest first, whatever order the server sends', async () => {
  const list = sessions(9).reverse();
  await withDom(server, { role: 'member', handler: world(list).handler }, async (d) => {
    await open(d, list);
    assert.deepEqual(rows(d).map(rawOf), ['Browser 1', 'Browser 2', 'Browser 3', 'Browser 4', 'Browser 5']);
    assert.match(rows(d)[0].textContent, /Last seen 1 minute ago/);
  });
});

test('signing out another device sends the same single revoke request as before', async () => {
  const list = sessions(20, (i) => (i === 0 ? true : undefined));
  const calls = [];
  await withDom(server, { role: 'member', handler: world(list, calls).handler }, async (d) => {
    await open(d, list);
    const other = rows(d)[1];
    assert.equal(rawOf(other), 'Browser 2');
    assert.equal(rowName(other), 'Another device', 'a text nobody knows gets no made-up name');
    const button = signOutOf(other);
    assert.equal(button.getAttribute('aria-label'), 'Sign out Another device');
    await d.click(button);
    assert.deepEqual(calls, ['/api/auth/sessions/s2']);
    const delete_ = d.requests.filter((q) => q.method === 'DELETE');
    assert.deepEqual(delete_.map((q) => q.url), ['/api/auth/sessions/s2']);
    assert.equal(delete_[0].body, undefined, 'no body, as before');
  });
});

const UA = {
  winChrome: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36',
  iphoneSafari: 'Mozilla/5.0 (iPhone; CPU iPhone OS 26_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Mobile/15E148 Safari/604.1',
  macSafari: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Safari/605.1.15',
};

test('plain names from what a browser says about itself', async () => {
  const { deviceName } = await server.ssrLoadModule('/src/v2/lib/device-name.ts');
  const chrome = 'AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36';
  const ios = 'AppleWebKit/605.1.15 (KHTML, like Gecko)';
  for (const [text, app, system] of [
    [UA.winChrome, 'Chrome', 'Windows'],
    [UA.iphoneSafari, 'Safari', 'iPhone'],
    [UA.macSafari, 'Safari', 'Mac'],
    [`Mozilla/5.0 (Windows NT 10.0; Win64; x64) ${chrome} Edg/143.0.0.0`, 'Edge', 'Windows'],
    [`Mozilla/5.0 (X11; Linux x86_64) ${chrome} OPR/124.0.0.0`, 'Opera', 'Linux'],
    [`Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) ${chrome}`, 'Chrome', 'ChromeOS'],
    [`Mozilla/5.0 (Linux; Android 16; K) ${chrome.replace(' Safari', ' Mobile Safari')}`, 'Chrome', 'Android'],
    ['Mozilla/5.0 (Linux; Android 16; SM-S931B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/29.0 Chrome/136.0.0.0 Mobile Safari/537.36', 'Samsung Internet', 'Android'],
    ['Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:146.0) Gecko/20100101 Firefox/146.0', 'Firefox', 'Mac'],
    [`Mozilla/5.0 (iPad; CPU OS 18_7 like Mac OS X) ${ios} CriOS/143.0.0.0 Mobile/15E148 Safari/604.1`, 'Chrome', 'iPad'],
    // The phone edition of Chrome asking for the desktop page is no Mac.
    [`Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) ${ios} CriOS/143.0.0.0 Safari/605.1.15`, 'Chrome', null],
    [`Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) ${ios} Version/26.1 Safari/605.1.15 Ddg/26.1`, 'DuckDuckGo', 'Mac'],
    [`Mozilla/5.0 (X11; Linux x86_64) ${ios} Version/16.0 Safari/605.1.15 Epiphany/605.1.15`, 'GNOME Web', 'Linux'],
    // They borrow Safari's text and don't say who they are.
    [`Mozilla/5.0 (X11; Linux x86_64) ${ios} Version/26.0 Safari/605.1.15`, null, 'Linux'],
    ['Mozilla/5.0 (Linux; U; Android 4.0.3; de-de) AppleWebKit/534.30 (KHTML, like Gecko) Version/4.0 Mobile Safari/534.30', null, 'Android'],
    ['Noevia/1.0 (Macintosh; Mac OS X 26.1)', 'noevia', 'Mac'],
    ['Noevia/1 CFNetwork/3860 Darwin/25.1.0', 'noevia', null],
    ['Mozilla/5.0 (Windows Phone 10.0; Android 6.0.1; Microsoft; Lumia 950) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/52.0 Mobile Safari/537.36 Edge/15.0', 'Edge', null],
    ['curl/8.7.1', null, null], ['', null, null], [null, null, null], [undefined, null, null], [{ a: 1 }, null, null], ['Browser 1', null, null],
  ]) {
    const got = deviceName(text);
    assert.deepEqual([got.app, got.system], [app, system], String(text));
    assert.equal(got.mayBeIpad, ['Safari', 'DuckDuckGo'].includes(app) && system === 'Mac', `iPad note: ${text}`);
  }
});

const three = () => [
  { id: 's1', createdAt: NOW, lastSeenAt: NOW - 60000, expiresAt: NOW + 1e9, userAgent: UA.winChrome },
  { id: 's2', createdAt: NOW, lastSeenAt: NOW - 120000, expiresAt: NOW + 1e9, userAgent: UA.macSafari, current: true },
  { id: 's3', createdAt: NOW, lastSeenAt: NOW - 180000, expiresAt: NOW + 1e9, userAgent: UA.iphoneSafari },
];

test('rows read in plain words; this device is first and marked; the raw text opens under Details', async () => {
  await withDom(server, { role: 'member', handler: world(three()).handler }, async (d) => {
    await open(d);
    const r = rows(d);
    assert.deepEqual(r.map(rowName), ['Safari on Mac', 'Chrome on Windows', 'Safari on iPhone']);
    assert.deepEqual(r.map((li) => li.textContent.includes('This device')), [true, false, false]);
    assert.equal(signOutOf(r[0]).getAttribute('aria-label'), 'Sign out This device');
    const details = r[0].querySelector('[aria-expanded]');
    const box = d.w.document.getElementById(details.getAttribute('aria-controls'));
    assert.deepEqual([details.getAttribute('aria-expanded'), box.hidden, details.getAttribute('aria-label')], ['false', true, 'Details for Safari on Mac']);
    await d.click(details);
    assert.deepEqual([details.getAttribute('aria-expanded'), box.hidden], ['true', false]);
    assert.equal(rawOf(r[0]), UA.macSafari, 'whole, not cut');
    assert.match(box.textContent, /iPad can also show up as a Mac/);
    assert.ok(!r[1].textContent.includes('iPad'));
  });
});

/** A server whose DELETE of the others runs `end(list)`: what it returns is the list from then on; a throw is a 500. */
function othersWorld(end, { listFails = false } = {}) {
  let list = three(); let asked = 0;
  return { asked: () => asked, handler: (rel, method) => {
    if (rel === '/api/auth/sessions/others' && method === 'DELETE') {
      asked++;
      try { list = end(list); return { ok: true, ended: 2 }; } catch { return json({ error: 'Internal error' }, 500); }
    }
    if (rel === '/api/profile' && listFails && asked) return json({ error: 'Internal error' }, 500);
    return world(list).handler(rel, method);
  } };
}
const othersButton = (d) => d.q('[data-sign-out-others]');
const result = (d) => d.q('[data-others-result]').textContent;
async function confirmOthers(d) {
  await d.click(othersButton(d));
  await d.settle();
  const dialog = d.q('[role="alertdialog"]');
  await d.click([...dialog.querySelectorAll('button')].find((b) => b.textContent === 'Sign out the others'));
  await d.settle();
  return dialog;
}

test('Sign out all other devices asks first, says what it does and does not do, and leaves this one', async () => {
  const s = othersWorld((l) => l.filter((x) => x.current));
  await withDom(server, { role: 'member', handler: s.handler }, async (d) => {
    await open(d);
    await d.click(othersButton(d));
    await d.settle();
    const text = d.q('[role="alertdialog"]').textContent;
    assert.match(text, /They have to sign in again\. This device doesn’t\./);
    assert.match(text, /App keys, app passwords and approved apps stay\. Lost a device\? Remove its passkey in Accounts & AI, and its app password or app in Devices\./);
    assert.equal(s.asked(), 0, 'nothing happens before the confirmation');
    await d.click([...d.qa('[role="alertdialog"] button')].find((b) => b.textContent === 'Cancel'));
    await d.settle();
    assert.equal(s.asked(), 0, 'nor after Cancel');
    await confirmOthers(d);
    assert.deepEqual(d.requests.filter((q) => q.method === 'DELETE').map((q) => q.url), ['/api/auth/sessions/others'], 'one call');
    assert.deepEqual(rows(d).map(rowName), ['Safari on Mac']);
    assert.equal(result(d), 'All other devices are signed out.');
    assert.equal(othersButton(d), null, 'no button with nobody left');
  });
});

test('success is never reported from the answer alone: a device still in the list is said and shown', async () => {
  await withDom(server, { role: 'member', handler: othersWorld((l) => l.filter((x) => x.id !== 's1')).handler }, async (d) => {
    await open(d);
    await confirmOthers(d);
    assert.equal(result(d), 'Some devices are still signed in. The list shows which ones.');
    assert.deepEqual(rows(d).map(rowName), ['Safari on Mac', 'Safari on iPhone']);
    assert.ok(othersButton(d), 'it can be tried again');
  });
});

test('the line about devices still signed in goes when another one is signed out by itself', async () => {
  for (const end of [(l) => l.filter((x) => x.id !== 's1'), () => { throw new Error('no'); }]) {
    await withDom(server, { role: 'member', handler: othersWorld(end).handler }, async (d) => {
      await open(d);
      await confirmOthers(d);
      assert.notEqual(result(d), '');
      await d.click(signOutOf(rows(d)[1]));
      await d.settle();
      assert.equal(result(d), '');
    });
  }
});

test('a refusal and a list that cannot be read again are said as such', async () => {
  await withDom(server, { role: 'member', handler: othersWorld(() => { throw new Error('no'); }).handler }, async (d) => {
    await open(d);
    await confirmOthers(d);
    assert.match(result(d), /^The other devices could not be signed out\./);
    assert.equal(rows(d).length, 3);
  });
  await withDom(server, { role: 'member', handler: othersWorld((l) => l.filter((x) => x.current), { listFails: true }).handler }, async (d) => {
    await open(d);
    await confirmOthers(d);
    assert.match(result(d), /^The list could not be loaded again, so it is not certain/);
  });
  // An answer without any list is not an empty list.
  let asked = false;
  const bare = othersWorld((l) => { asked = true; return l; });
  const handler = (rel, method) => {
    const out = bare.handler(rel, method);
    if (rel === '/api/profile' && asked) delete out.sessions;
    return out;
  };
  await withDom(server, { role: 'member', handler }, async (d) => {
    await open(d);
    await confirmOthers(d);
    assert.match(result(d), /not certain/);
  });
});

test('no button when this device is the only one, or when the server does not say which one it is', async () => {
  for (const list of [three().filter((x) => x.current), three().map(({ current, ...x }) => x)]) {
    await withDom(server, { role: 'member', handler: world(list).handler }, async (d) => {
      await open(d);
      assert.equal(othersButton(d), null);
    });
  }
});

test('every locale has the new strings, translated, with the same placeholders', async () => {
  const names = { 'en-GB': 'EN_GB', 'de-DE': 'DE_DE', 'es-ES': 'ES_ES', 'fr-FR': 'FR_FR', 'it-IT': 'IT_IT', 'nb-NO': 'NB_NO', 'nl-NL': 'NL_NL', 'pt-BR': 'PT_BR', 'sv-SE': 'SV_SE' };
  const keys = ['showMore', 'count', 'signOutNamed', 'appOn', 'noeviaApp', 'details', 'detailsNamed', 'says', 'mayBeIpad', 'others', 'othersBusy', 'othersAsk', 'othersBody',
    'othersKeeps', 'othersLost', 'othersConfirm', 'othersDone', 'othersSomeLeft', 'othersFailed', 'othersUnchecked', 'oneStillIn', 'oneGone', 'oneUnchecked'].map((k) => `settings.devices.${k}`);
  const en = (await server.ssrLoadModule('/src/v2/i18n/settings/en-GB.ts')).EN_GB_SETTINGS;
  for (const [loc, id] of Object.entries(names)) {
    const cat = (await server.ssrLoadModule(`/src/v2/i18n/settings/${loc}.ts`))[`${id}_SETTINGS`];
    for (const k of keys) {
      assert.equal(typeof cat[k], 'string', `${loc} ${k}`);
      assert.deepEqual((cat[k].match(/\{\w+\}/g) || []).sort(), (en[k].match(/\{\w+\}/g) || []).sort(), `${loc} ${k} placeholders`);
      if (loc !== 'en-GB' && !(loc === 'de-DE' && k === 'settings.devices.details')) assert.notEqual(cat[k], en[k], `${loc} ${k} is translated`);
    }
    assert.equal(cat['settings.devices.showAll'], undefined, `${loc}: the old key is gone`);
  }
});
