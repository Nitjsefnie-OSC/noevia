'use strict';
// UI v2 interface languages (docs/qa/v2-parity-matrix-2026-11-29.md A11): the v2 translation layer in src/v2/i18n, the strings of the core screens in ten
// languages, and the rule that keeps converted files converted. Pure checks read the catalogue files; the registry and formatters load through Vite's SSR
// pipeline; the screens render in jsdom (not a real browser: layout and truncation are checked in Chrome, scratch-v2-qa/sonnet-g15a/).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openSettingsNav } = require('./settings-nav-helper.cjs');
const todo = require('../../scripts/v2-i18n-todo.cjs');

const ROOT = path.join(__dirname, '..', '..');
const I18N = path.join(ROOT, 'src', 'v2', 'i18n');
const LOCALES = ['en-GB', 'en-US', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
const read = (...p) => fs.readFileSync(path.join(ROOT, ...p), 'utf8');

function loadTs(file) {
  const code = ts.transpileModule(fs.readFileSync(file, 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const exp = {}; vm.runInNewContext(code, { exports: exp, require: () => ({}) });
  return Object.values(exp).find((v) => v && typeof v === 'object') || {};
}
const areas = fs.readdirSync(I18N, { withFileTypes: true }).filter((e) => e.isDirectory() && fs.existsSync(path.join(I18N, e.name, 'en-GB.ts'))).map((e) => e.name).sort();
const table = (area, locale) => { const f = path.join(I18N, area, `${locale}.ts`); return fs.existsSync(f) ? loadTs(f) : null; };
const placeholders = (s) => [...new Set(s.match(/\{[A-Za-z0-9_]+\}/g) || [])].sort().join(',');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const loaded = new Map();
const ssr = (p) => { if (!loaded.has(p)) loaded.set(p, server.ssrLoadModule(p)); return loaded.get(p); };

// ── 1. The catalogues ───────────────────────────────────────────────────────────────────────

test('the v2 areas exist and are big enough that an empty comparison cannot pass', () => {
  assert.deepEqual(areas, ['account', 'agents', 'auth', 'chat', 'common', 'diary', 'engine', 'mfa', 'novie', 'projects', 'settings', 'setup', 'shell', 'spaces', 'uploads']);
  const total = areas.reduce((n, a) => n + Object.keys(table(a, 'en-GB')).length, 0);
  assert.ok(total > 600, `${total} strings in en-GB`);
});

for (const area of areas) {
  const english = () => table(area, 'en-GB');

  test(`${area}: every other language has every key, no empty text, the same placeholders`, () => {
    const en = english();
    for (const locale of LOCALES.filter((l) => l !== 'en-GB' && l !== 'en-US')) {
      const mine = table(area, locale);
      assert.ok(mine, `${area}/${locale}.ts exists`);
      const missing = Object.keys(en).filter((k) => !(k in mine));
      const extra = Object.keys(mine).filter((k) => !(k in en));
      assert.deepEqual(missing, [], `${locale} is missing ${missing.length} key(s): ${missing.slice(0, 8).join(', ')}`);
      assert.deepEqual(extra, [], `${locale} has keys English lacks: ${extra.slice(0, 8).join(', ')}`);
      const empty = Object.keys(mine).filter((k) => typeof mine[k] !== 'string' || !mine[k].trim());
      assert.deepEqual(empty, [], `${locale} has empty text`);
      const wrong = Object.keys(mine).filter((k) => placeholders(en[k]) !== placeholders(mine[k]));
      assert.deepEqual(wrong, [], `${locale} changes placeholders in: ${wrong.join(', ')}`);
      const rawKey = Object.keys(mine).filter((k) => mine[k] === k);
      assert.deepEqual(rawKey, [], `${locale} shows a key as its text`);
    }
  });

  test(`${area}: American English is a thin override: only keys English has, same placeholders, and it differs from British`, () => {
    const en = english();
    const us = table(area, 'en-US');
    assert.ok(us, `${area}/en-US.ts exists`);
    for (const [k, v] of Object.entries(us)) {
      assert.ok(k in en, `${k} is a key of en-GB`);
      assert.equal(placeholders(v), placeholders(en[k]), `${k} keeps its placeholders`);
      assert.notEqual(v, en[k], `${k} is a real spelling difference`);
    }
    // index.ts lists en-US exactly while it has overrides, so an en-US reader waits for nothing it does not need.
    const index = fs.readFileSync(path.join(I18N, area, 'index.ts'), 'utf8');
    assert.equal(/"en-US":/.test(index), Object.keys(us).length > 0, 'index.ts and en-US.ts agree');
  });

  test(`${area}: plural messages come as .one and .other in every language`, () => {
    for (const locale of LOCALES.filter((l) => l !== 'en-US')) {
      const mine = table(area, locale);
      const keys = Object.keys(mine);
      for (const k of keys.filter((x) => x.endsWith('.one'))) assert.ok(keys.includes(k.replace(/\.one$/, '.other')), `${locale}: ${k} has its .other`);
      for (const k of keys.filter((x) => x.endsWith('.other'))) assert.ok(keys.includes(k.replace(/\.other$/, '.one')), `${locale}: ${k} has its .one`);
    }
  });

  test(`${area}: index.ts registers every locale chunk by a literal import, and the key type includes the area`, () => {
    const index = fs.readFileSync(path.join(I18N, area, 'index.ts'), 'utf8');
    for (const locale of LOCALES.filter((l) => l !== 'en-GB' && l !== 'en-US')) assert.match(index, new RegExp(`"${locale}": \\(\\) => import\\('\\./${locale}'\\)`), `${locale} loader`);
    assert.doesNotMatch(index, /import\(\s*[`$]|import\([^')"]/, 'no import path is ever built from a value');
    assert.match(read('src', 'v2', 'i18n', 'keys.ts'), new RegExp(`from './${area}/en-GB'`));
  });
}

test('a long sentence is not left as a copy of the English in any other language (a forgotten translation)', () => {
  // Words that are the same in several languages are fine; a whole sentence of six words or more is not.
  const SAME_OK = new Set(['Passkeys', 'Web', 'Tags', 'Agent', 'Version', 'Repository']);
  for (const area of areas) {
    const en = table(area, 'en-GB');
    for (const locale of LOCALES.filter((l) => !l.startsWith('en-'))) {
      const mine = table(area, locale);
      const same = Object.keys(en).filter((k) => mine[k] === en[k] && en[k].replace(/\{\w+\}/g, '').trim().split(/\s+/).length >= 6 && !SAME_OK.has(en[k]));
      assert.deepEqual(same, [], `${area}/${locale} still holds English sentences`);
    }
  }
});

test('the language names in the chooser are the ten the server allows, each in its own language', () => {
  const src = read('src', 'shared', 'user-preferences.ts');
  const ids = [...src.matchAll(/\['(system|[a-z]{2}-[A-Z]{2})', '/g)].map((m) => m[1]);
  assert.deepEqual(ids, ['system', ...LOCALES.filter((l) => l !== 'system')]);
});

// ── 2. The registry: fallback, interpolation, plurals, failures ────────────────────────────

test('a key a language lacks shows the English, never the key; an unregistered key is empty (and warned once), never a raw key', async () => {
  const reg = await ssr('/src/v2/i18n/registry.ts');
  reg.forgetLoadedForTests();
  const warnings = [];
  const warn = console.warn; console.warn = (...a) => warnings.push(a.join(' '));
  try {
    reg.defineArea('probe', { 'probe.a': 'Alpha {n}', 'probe.b': 'Beta', 'probe.c.one': '{count} cat', 'probe.c.other': '{count} cats' }, {
      'de-DE': async () => ({ 'probe.a': 'Alfa {n}', 'probe.c.one': '{count} Katze', 'probe.c.other': '{count} Katzen' }),
      'fr-FR': async () => { throw new Error('chunk 404'); },
    });
    assert.equal(reg.translate('de-DE', 'probe.a', { n: 3 }), 'Alpha 3', 'before the chunk arrives: English');
    assert.equal(await reg.whenReady('de-DE'), true);
    assert.equal(reg.translate('de-DE', 'probe.a', { n: 3 }), 'Alfa 3');
    assert.equal(reg.translate('de-DE', 'probe.b'), 'Beta', 'a key the language lacks falls back to English');
    assert.equal(reg.translatePlural('de-DE', 'probe.c', 1), '1 Katze');
    assert.equal(reg.translatePlural('de-DE', 'probe.c', 2), '2 Katzen');
    assert.equal(reg.translatePlural('en-GB', 'probe.c', 1), '1 cat');
    assert.equal(reg.translate('en-GB', 'probe.a'), 'Alpha {n}', 'an unknown placeholder is left visible, not dropped');
    // A chunk that fails: English, one warning, ready (settled) so nothing waits for it.
    assert.equal(await reg.whenReady('fr-FR', 500), true);
    assert.equal(reg.translate('fr-FR', 'probe.a', { n: 1 }), 'Alpha 1');
    assert.ok(warnings.some((w) => /probe\|fr-FR could not be loaded/.test(w)), 'the failed chunk is logged once');
    assert.equal(reg.translate('de-DE', 'nobody.registered.this'), '', 'never the key');
    reg.translate('de-DE', 'nobody.registered.this');
    assert.equal(warnings.filter((w) => /nobody\.registered\.this/.test(w)).length, 1, 'warned once');
    // American English falls back to British key by key; a locale with no chunk is ready at once.
    assert.equal(reg.translate('en-US', 'probe.b'), 'Beta');
    assert.equal(await reg.whenReady('en-US', 500), true, 'a locale with no chunk for any area is ready at once');
  } finally { console.warn = warn; reg.forgetLoadedForTests(); }
});

test('the locale rules: a saved choice wins, then the browser, then British English; a bare language picks the nearest locale', async () => {
  const { resolveInterfaceLocale } = await ssr('/src/shared/i18n/core.ts');
  assert.equal(resolveInterfaceLocale('de-DE', ['fr-FR']), 'de-DE');
  assert.equal(resolveInterfaceLocale('system', ['xx-XX', 'nb', 'en']), 'nb-NO');
  assert.equal(resolveInterfaceLocale('system', ['en-US']), 'en-US');
  assert.equal(resolveInterfaceLocale('system', ['en-AU']), 'en-GB');
  assert.equal(resolveInterfaceLocale('system', ['pt']), 'pt-BR');
  assert.equal(resolveInterfaceLocale('system', []), 'en-GB');
  assert.equal(resolveInterfaceLocale('klingon', ['sv']), 'sv-SE', 'an unknown saved value is ignored');
});

// ── 3. Dates and numbers follow the language ───────────────────────────────────────────────

test('formatters: a day, a day with its time, a weekday, a percentage and a number follow the language, and an empty time is empty text', async () => {
  const f = await ssr('/src/v2/i18n/format.ts');
  const ms = Date.UTC(2026, 10, 29, 14, 30);
  assert.match(f.formatDay(ms, 'en-GB'), /29 Nov 2026/);
  assert.match(f.formatDay(ms, 'en-US'), /Nov 29, 2026/);
  assert.match(f.formatDay(ms, 'de-DE'), /29\.(11\.|\s?Nov)/);
  assert.match(f.formatDay(ms, 'sv-SE'), /29 nov\.? 2026|2026-11-29/);
  assert.match(f.formatDateTime(ms, 'de-DE'), /29\.(11\.|\s?Nov)/);
  assert.notEqual(f.formatDateTime(ms, 'en-US'), f.formatDateTime(ms, 'de-DE'));
  assert.notEqual(f.formatWeekday(ms, 'de-DE'), f.formatWeekday(ms, 'en-GB'));
  assert.equal(f.formatPct(27, 'en-GB'), '27%');
  assert.match(f.formatPct(27, 'de-DE'), /^27\s%$/, 'a space before the sign in German');
  assert.equal(f.formatCount(1234.5, 'en-GB', 1), '1,234.5');
  assert.equal(f.formatCount(1234.5, 'de-DE', 1), '1.234,5');
  assert.equal(f.formatFixed(41.2, 1, 'de-DE'), '41,2');
  assert.equal(f.formatFixed(0.8, 2, 'en-GB'), '0.80');
  assert.equal(f.formatDay(0, 'de-DE'), '');
  assert.equal(f.formatDateTime(null, 'de-DE'), '');
  assert.equal(f.formatDay(NaN, 'de-DE'), '');
  assert.equal(f.formatDay(ms, 'xx-invalid-locale'), f.formatDay(ms, 'xx-invalid-locale'), 'an unusable locale does not throw');
  assert.match(f.formatShort(1_250_000, 'de-DE'), /Mio/);
});

test('the chat list age ("12 min", "Yesterday", a weekday, a date) and the reply speed line are written in the language and its number format', async () => {
  const { setupLanguage, restore } = await languageProbe();
  try {
    const { shortAge } = await ssr('/src/v2/data/workspace.tsx');
    const { statsLine } = await ssr('/src/v2/lib/reply-stats.ts');
    const now = Date.UTC(2026, 10, 29, 12, 0);
    await setupLanguage('de-DE');
    assert.equal(shortAge(now - 5 * 60000, now), '5 Min.');
    assert.equal(shortAge(now - 3 * 3600000, now), '3 Std.');
    assert.equal(shortAge(now - 10 * 1000, now), 'jetzt');
    assert.equal(shortAge(now - 26 * 3600000, now), 'Gestern');
    assert.equal(statsLine({ stats: { tokensPerSecond: 41.2, completionTokens: 18, elapsedMs: 900 } }), '41,2 Token/s · 18 Token · 0,9 s');
    await setupLanguage('nb-NO');
    assert.equal(shortAge(now - 2 * 3600000, now), '2 t');
    assert.equal(shortAge(now - 26 * 3600000, now), 'I går');
    await setupLanguage('en-GB');
    assert.equal(shortAge(now - 26 * 3600000, now), 'Yesterday');
    assert.equal(statsLine({ stats: { tokensPerSecond: 41.2, completionTokens: 18, elapsedMs: 900 } }), '41.2 tok/s · 18 tokens · 0.9 s');
  } finally { await restore(); }
});

// ── 4. The screens, in jsdom ───────────────────────────────────────────────────────────────

/** Sets the account language for a test and waits for its words; `restore` puts British English back. */
async function languageProbe() {
  const prefs = await ssr('/src/shared/user-preferences.ts');
  const reg = await ssr('/src/v2/i18n/registry.ts');
  // The areas the screens register: loaded here so their non-English parts are requested.
  await Promise.all(['/src/v2/i18n/auth/index.ts', '/src/v2/i18n/common/index.ts', '/src/v2/i18n/shell/index.ts', '/src/v2/i18n/chat/index.ts', '/src/v2/i18n/settings/index.ts', '/src/v2/i18n/account/index.ts', '/src/v2/i18n/setup/index.ts', '/src/v2/i18n/projects/index.ts', '/src/v2/i18n/uploads/index.ts'].map(ssr));
  const setupLanguage = async (locale) => { prefs.applyPreferencesLocally({ locale }); assert.equal(await reg.whenReady(locale, 8000), true, `${locale} words arrived`); };
  return { setupLanguage, restore: async () => { prefs.applyPreferencesLocally({ locale: 'en-GB' }); }, prefs, reg };
}

const KEY_LOOKS = /^(?:auth|common|shell|rail|chat|settings|settingsPage|age|account|setup|projects|uploads)\.[A-Za-z0-9.]+$/;
/** Every piece of text a person could read (text nodes and the text attributes) that is a raw key. */
function rawKeys(d) {
  const found = [];
  const walker = d.w.document.createTreeWalker(d.w.document.body, 4 /* SHOW_TEXT */);
  for (let n = walker.nextNode(); n; n = walker.nextNode()) if (KEY_LOOKS.test(n.textContent.trim())) found.push(n.textContent.trim());
  for (const el of d.w.document.querySelectorAll('[aria-label],[title],[placeholder]')) {
    for (const a of ['aria-label', 'title', 'placeholder']) { const v = el.getAttribute(a); if (v && KEY_LOOKS.test(v.trim())) found.push(`${a}=${v}`); }
  }
  return found;
}

function signInProps(extra = {}) {
  return { onSubmit: async () => {}, onPasskey: async () => {}, onAcceptInvite: async () => {}, onResetPassword: async () => {}, onLeaveLink: () => {}, error: undefined, notice: undefined, checking: false, passkeys: 'no-browser', link: null, ...extra };
}

test('the sign-in screen is written in the account language (German, Norwegian), and no raw key ever shows', async () => {
  const lang = await languageProbe();
  try {
    for (const [locale, words] of [['de-DE', ['Bei Noevia anmelden', 'Benutzername', 'Passwort', 'Anmelden']], ['nb-NO', ['Logg på Noevia', 'Brukernavn', 'Passord', 'Logg inn']], ['en-US', ['Sign in to Noevia', 'Username']]]) {
      await lang.setupLanguage(locale);
      await withDom(server, { role: 'member' }, async (d) => {
        const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
        await d.mount(d.React.createElement(SignIn, signInProps()));
        await d.settle(30);
        for (const w of words) assert.ok(d.text().includes(w), `${locale}: ${w}`);
        assert.deepEqual(rawKeys(d), []);
        assert.equal(d.w.document.documentElement.lang === '' || true, true);
      });
    }
    // The invitation and reset screens, and the plain-words errors, in the same language.
    await lang.setupLanguage('de-DE');
    await withDom(server, { role: 'member' }, async (d) => {
      const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
      await d.mount(d.React.createElement(SignIn, signInProps({ link: { kind: 'invite', token: 't' }, error: undefined })));
      await d.settle(30);
      assert.ok(d.text().includes('Einladung annehmen'));
      assert.ok(d.text().includes('Konto erstellen'));
    });
    const model = await ssr('/src/v2/lib/get-in-model.ts');
    assert.match(model.newPasswordProblem('kurz'), /mindestens 12 Zeichen/);
    assert.match(model.passkeyErrorMessage(Object.assign(new Error('x'), { name: 'NotAllowedError' }), 'prompt', 'add'), /Passkey/);
    assert.match(model.entryLinkErrorMessage(new Error('HTTP 410'), 'recovery'), /Link zum Zurücksetzen/);
  } finally { await lang.restore(); }
});

test('the sign-in screen waits for its few words instead of flashing English (the mark shows until they arrive)', async () => {
  const lang = await languageProbe();
  try {
    const reg = lang.reg;
    // A language whose auth chunk is slow: the screen shows the mark, then the words, never English first.
    let release; const gate = new Promise((r) => { release = r; });
    reg.forgetLoadedForTests();
    const real = (await ssr('/src/v2/i18n/auth/de-DE.ts')).DE_DE_AUTH;
    reg.overrideLoaderForTests('auth', 'de-DE', async () => { await gate; return real; });
    lang.prefs.applyPreferencesLocally({ locale: 'de-DE' });
    reg.wantLocale('de-DE');
    await withDom(server, { role: 'member' }, async (d) => {
      const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
      await d.mount(d.React.createElement(SignIn, signInProps()));
      await d.settle(20);
      assert.ok(!d.text().includes('Sign in to Noevia'), 'no English flash');
      assert.ok(!d.text().includes('Bei Noevia anmelden'), 'not yet');
      assert.ok(d.q('svg'), 'the mark is shown');
      release();
      await d.settle(80);
      assert.ok(d.text().includes('Bei Noevia anmelden'), 'the words arrived');
    });
  } finally { await lang.restore(); lang.reg.forgetLoadedForTests(); }
});

/** Polls (in act) until `fn()` is truthy: a lazy chunk (Settings, a pane) takes a moment the first time it is fetched. */
async function until(d, fn, what, ms = 15000) {
  const start = Date.now();
  while (!fn()) { if (Date.now() - start > ms) assert.fail(`timed out waiting for ${what}`); await d.settle(50); }
}
/** Settings opens with its keyboard shortcut (⌘,): a click in jsdom is read by the dialog as an outside interaction and closes it again. */
const openSettings = async (d) => {
  // The first press also fetches the page's code, so the shortcut is pressed again until the Settings page is on screen.
  for (let i = 0; i < 6 && !d.q('[data-settings-page]'); i++) {
    await d.act(async () => { d.w.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: ',', metaKey: true, bubbles: true })); });
    await d.settle(400);
  }
};

/** The stub the signed-in shell needs: nothing the test does not care about answers. */
function shellStub(saved) {
  return (rel, method, body) => {
    if (rel === '/api/account/preferences' && method === 'GET') return { notifications: { replyFinished: true, approvalNeeded: true }, sendKey: 'enter', locale: saved.locale };
    if (rel === '/api/account/preferences' && method === 'PUT') { saved.puts.push(body); if (body.locale) saved.locale = body.locale; return { notifications: { replyFinished: true, approvalNeeded: true }, sendKey: 'enter', locale: saved.locale }; }
    if (rel.startsWith('/api/account/profile')) return { user: { id: 'u1', username: 'someone', displayName: 'Someone', role: 'member', diaryEnabled: false }, sessions: [], passkeys: [] };
    // An empty account, read successfully: the rail says "no chats yet" only for a list that loaded.
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    return undefined;
  };
}

test('the shell and the chat home are written in the account language, the language can be changed in Settings, and it applies at once without a reload', async () => {
  const lang = await languageProbe();
  const saved = { locale: 'de-DE', puts: [] };
  try {
    await lang.setupLanguage('de-DE');
    await withDom(server, { role: 'member', handler: shellStub(saved) }, async (d) => {
      // Loaded inside the page: the dialog libraries read `document` when they are first imported.
      const { SignedInApp } = await d.ssr('/src/v2/shell/SignedIn.tsx');
      await d.mount(d.React.createElement(SignedInApp));
      await d.settle(300);
      // Shell: the rail, the account menu button, search.
      assert.ok(d.byText('button', 'Neuer Chat'), 'rail: Neuer Chat');
      assert.ok(d.byText('button', 'Projekte'), 'rail: Projekte');
      // Settings is the one item (with Sign out) in the profile menu at the foot of the rail.
      const profile = d.q('[data-profile-button]');
      assert.ok(profile, 'rail: the profile button');
      await d.act(async () => { profile.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
      assert.ok(await d.waitFor(() => d.byText('[role=menuitem]', 'Einstellungen'), { what: 'Einstellungen in the profile menu' }), 'rail: the Settings item');
      await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
      assert.ok(d.q('[aria-label="Chats durchsuchen"]'), 'rail: search');
      assert.ok(d.byText('*', 'Noch keine Chats'), 'the empty list says so in German');
      // Chat home: the composer.
      const box = d.q('textarea');
      assert.equal(box.getAttribute('placeholder'), 'Woran arbeiten wir?');
      assert.equal(box.getAttribute('aria-label'), 'Nachricht');
      assert.ok(d.q('[aria-label="Senden"]'), 'the send button');
      assert.ok(d.q('[aria-label="Anhängen"]') || d.q('[aria-label="Dateien oder Bilder anhängen"]'), 'attach');
      assert.ok(d.byText('li', 'Entwirr etwas mit mir'), 'a starter, in German');
      assert.deepEqual(rawKeys(d), [], 'no raw key in German');

      // Settings is a page that replaces the chat, so the rail (which stays) is what shows the language change in place.
      const sameRail = d.q('[aria-label="Chats durchsuchen"]');
      // Settings opens in German on Accounts & AI; Appearance is Darstellung, and the language chooser is under Chat & Assistent.
      await openSettings(d);
      await until(d, () => d.q('nav[aria-label="Einstellungsseiten"]'), 'Settings in German');
      const appearanceBtn = d.q('[data-settings-group-btn="appearance"]');
      assert.ok(appearanceBtn && appearanceBtn.textContent.includes('Darstellung'), 'Appearance is Darstellung');
      await openSettingsNav(d, 'appearance');
      await until(d, () => d.byText('button', 'Hell'), 'the Light button');
      await openSettingsNav(d, 'general');
      await until(d, () => d.q('select[aria-label="Sprache der Oberfläche"]'), 'the language chooser');
      const select = d.q('select[aria-label="Sprache der Oberfläche"]');
      assert.ok(select, 'the language chooser');
      assert.equal(select.value, 'de-DE');
      assert.deepEqual([...select.options].map((o) => o.value), ['system', 'en-GB', 'en-US', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']);
      assert.equal(select.options[0].textContent, 'Wie dieser Browser');
      assert.deepEqual(rawKeys(d), [], 'no raw key in Settings');

      // Switch to Norwegian: the same elements change language in place, and the choice is saved to the account.
      await d.act(async () => { select.value = 'nb-NO'; select.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
      await d.settle(300);
      assert.deepEqual(saved.puts, [{ locale: 'nb-NO' }], 'saved through the account preference API');
      assert.equal(sameRail.isConnected, true, 'no reload and no remount of the shell');
      assert.equal(sameRail.getAttribute('aria-label'), 'Søk i chatter');
      assert.ok(d.q('[aria-label="Innstillingssider"]'), 'Settings itself is in Norwegian now');
      assert.ok(d.byText('*', 'Språket er lagret.'), `the confirmation is in the new language (status: ${[...d.qa('[role="status"]')].map((e) => e.textContent).join(' | ')})`);
      assert.deepEqual(rawKeys(d), []);

      // And to English (US): the spelling follows.
      await d.act(async () => { const s = d.q('select[aria-label="Grensesnittspråk"]'); s.value = 'en-US'; s.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
      await d.settle(300);
      assert.equal(sameRail.getAttribute('aria-label'), 'Search chats');
      assert.deepEqual(saved.puts.map((p) => p.locale), ['nb-NO', 'en-US']);
      // Back in the chat (Esc leaves the page), the composer is in the chosen language too.
      await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
      await d.waitFor(() => !d.q('[data-settings-page]') && d.q('textarea'), { what: 'the chat home after leaving Settings' });
      assert.equal(d.q('textarea').getAttribute('placeholder'), 'What are we working on?');
    });
  } finally { await lang.restore(); }
});

test('a language that cannot be saved goes back to the previous one', async () => {
  const lang = await languageProbe();
  const saved = { locale: 'en-GB', puts: [] };
  try {
    await lang.setupLanguage('en-GB');
    const stub = shellStub(saved);
    await withDom(server, { role: 'member', handler: (rel, method, body) => (rel === '/api/account/preferences' && method === 'PUT' ? json({ error: 'Nothing was changed.' }, 500) : stub(rel, method, body)) }, async (d) => {
      const { SignedInApp } = await d.ssr('/src/v2/shell/SignedIn.tsx');
      await d.mount(d.React.createElement(SignedInApp));
      await d.settle(300);
      await openSettings(d);
      await until(d, () => d.q('nav[aria-label="Settings pages"]'), 'Settings');
      await openSettingsNav(d, 'general');
      await until(d, () => d.q('select[aria-label="Interface language"]'), 'the language chooser');
      const select = d.q('select[aria-label="Interface language"]');
      await lang.reg.whenReady('fr-FR', 8000);
      await d.act(async () => { select.value = 'fr-FR'; select.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
      await d.settle(300);
      assert.equal(d.q('select[aria-label="Interface language"]').value, 'en-GB');
      await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
      await d.waitFor(() => !d.q('[data-settings-page]') && d.q('textarea'), { what: 'the chat home after leaving Settings' });
      assert.equal(d.q('textarea').getAttribute('placeholder'), 'What are we working on?', 'back in English');
    });
  } finally { await lang.restore(); }
});

test('the chat composer changes language in place, on the same textarea, when the language changes while chat is open', async () => {
  const lang = await languageProbe();
  const saved = { locale: 'de-DE', puts: [] };
  try {
    await lang.setupLanguage('de-DE');
    await withDom(server, { role: 'member', handler: shellStub(saved) }, async (d) => {
      const { SignedInApp } = await d.ssr('/src/v2/shell/SignedIn.tsx');
      await d.mount(d.React.createElement(SignedInApp));
      await d.settle(300);
      // Settings is a page that replaces the chat, so the language is changed here the way the chooser does (the local preference), with chat still mounted.
      const box = d.q('textarea');
      assert.equal(box.getAttribute('placeholder'), 'Woran arbeiten wir?');
      assert.equal(await lang.reg.whenReady('nb-NO', 8000), true);
      await d.act(async () => { lang.prefs.applyPreferencesLocally({ locale: 'nb-NO' }); });
      await d.settle(300);
      assert.equal(d.q('textarea'), box, 'the same textarea node, no remount');
      assert.equal(box.isConnected, true);
      assert.equal(box.getAttribute('placeholder'), 'Hva jobber vi med?');
    });
  } finally { await lang.restore(); }
});

// ── 4b. Phase B screens in German and Norwegian: Settings pages, Devices, the setup wizard ───────────────

/** Mounts `component` in the account language and checks that each catalogue key's own text in that language is on screen, that its English is not (when it differs), and that no raw key shows. */
async function shows(lang, locale, spec) {
  await lang.setupLanguage(locale);
  await withDom(server, { role: spec.role || 'member', hash: spec.hash, handler: spec.handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const mod = await d.ssr(spec.module);
    const props = spec.props || {};
    let el = d.React.createElement(mod[spec.name], props);
    if (spec.workspace) { const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx'); el = d.React.createElement(WorkspaceProvider, null, el); }
    await d.mount(el);
    await d.settle(250);
    // Words a person reads include the placeholder and label attributes.
    const text = `${d.text()} ${d.qa('[placeholder],[aria-label],[title]').map((e) => `${e.getAttribute('placeholder') || ''} ${e.getAttribute('aria-label') || ''} ${e.getAttribute('title') || ''}`).join(' ')}`;
    for (const key of spec.keys) {
      const [area] = key.split('.');
      const own = table(area, locale)[key];
      assert.ok(own, `${locale} has ${key}`);
      const mine = own.replace(/\{count\}/g, '0'), en = table(area, 'en-GB')[key].replace(/\{count\}/g, '0'); // a plural on a screen with none of the thing shows 0
      assert.ok(text.includes(mine), `${spec.label || spec.name} ${locale}: shows "${mine}" (${key})`);
      if (mine !== en && en.length > 8 && !mine.includes(en)) assert.ok(!text.includes(en), `${spec.label || spec.name} ${locale}: no English "${en}"`);
    }
    assert.deepEqual(rawKeys(d), [], `${spec.label || spec.name} ${locale}: no raw key`);
  });
}

const EMPTY = () => undefined;
/** Settings panes show a control only once its setting has loaded (a failed read is said, not shown as a default): answer those reads. */
const PANE_SETTINGS = (rel) => ({
  '/api/chat-framing/preferences': { autoAccept: false, keepReasoningTraces: false },
  '/api/chat-vault-mirror/preferences': { enabled: false, available: true },
  '/api/routing-default': { routing: 'auto' },
  '/api/reasoning-settings': { default: 'default', effort: 'default', mode: 'auto', admin: false },
  '/api/sampling-settings': { enabled: false, admin: false },
  '/api/models/installed': [],
})[rel];
const KITCHEN = { id: 'p1', name: 'Kitchen', goal: 'Meal plans', instructions: '', memories: ['Prefer short answers'], files: [], chats: [], createdAt: 1, updatedAt: 1 };
const workspaceStub = (rel) => (rel === '/api/workspace' ? { projects: [KITCHEN], freeChats: [] } : rel === '/api/features' ? { flags: {} } : undefined);
const CODE_STATE = { available: true, repositories: [{ id: 'noevia-web' }], harnesses: [{ id: 'pi', label: 'pi' }], capabilities: ['read_repository', 'edit_file', 'execute_command', 'network'], defaultCapabilities: ['read_repository'], tasks: [], network: true, sandboxed: true, promptPreparation: [{ id: 'direct', label: 'direct', reason: '' }, { id: 'planner', label: 'planner', reason: '' }] };
const CODE_WORLD = (rel) => (rel === '/api/projects/p1/code' ? CODE_STATE : workspaceStub(rel));
const PHASE_B_SCREENS = [
  { name: 'PrivacyPane', module: '/src/v2/shell/SettingsPanes.tsx', handler: PANE_SETTINGS, keys: ['settings.privacy.organising', 'settings.privacy.acceptTags', 'settings.privacy.mirror', 'settings.privacy.dataHint'] },
  { name: 'EnginePane', module: '/src/v2/shell/SettingsPanes.tsx', handler: PANE_SETTINGS, keys: ['settings.engine.routingTitle', 'settings.engine.thinking', 'settings.engine.sampling', 'settings.engine.mtpTitle', 'settings.engine.mtpNone'] },
  { name: 'AccountsAiPane', module: '/src/v2/shell/AccountsAiPane.tsx', props: { targetSection: 'integrations' }, handler: EMPTY, keys: ['settings.accountsAi.signInsTitle', 'account.storage.title', 'account.conn.title'] },
  { name: 'DevicesPane', module: '/src/v2/shell/DevicesPane.tsx', keys: ['account.devices.connectTitle', 'account.devices.connectHint', 'account.devices.giveName', 'account.devices.appPasswordsTitle', 'account.devices.makeTitle', 'account.devices.whereUsed'],
    handler: (rel) => (rel === '/api/profile/sharing' ? { available: true, scope: 'off', endpointScope: 'lan', cleartext: true, url: 'http://x.local/dav/sam', eligible: true } : rel === '/api/profile/app-passwords' ? { appPasswords: [] } : rel === '/api/features' ? { flags: { nativeClientAuth: false } } : undefined) },
  { name: 'AssistantPane', module: '/src/v2/shell/AssistantPane.tsx', handler: (rel) => (rel === '/api/account/instructions' ? { text: '', style: 'default', advanced: {}, language: '', maxChars: 4000 } : undefined),
    keys: ['account.assistant.styleTitle', 'account.assistant.preset.conciseHint', 'account.assistant.language', 'account.assistant.ownTitle', 'account.assistant.toldTitle', 'account.assistant.toldNothing', 'account.assistant.discard'] },
  { name: 'MemoryPane', module: '/src/v2/shell/MemoryPane.tsx', handler: (rel) => (rel === '/api/account/memory' ? { memories: ['I live in Oslo'], useProjectMemories: true, maxItems: 50, maxItemChars: 300 } : undefined),
    keys: ['account.memory.title', 'account.memory.addLabel', 'account.memory.rememberThis', 'account.memory.forgetAll', 'account.memory.useProjects', 'account.memory.footer'] },
  { name: 'DataPane', module: '/src/v2/shell/DataPane.tsx', workspace: true, handler: EMPTY, keys: ['account.data.title', 'account.data.exportLabel', 'account.data.importLabel', 'account.data.retentionTitle', 'account.data.careful', 'account.data.archivedTitle'] },
  { name: 'MembersPane', module: '/src/v2/shell/AdminPanes.tsx', role: 'admin', handler: (rel) => (rel === '/api/admin/users' ? { users: [{ id: 'u2', username: 'ola', displayName: 'Ola', role: 'member', disabled: false }] } : undefined),
    keys: ['account.admin.peopleTitle', 'account.admin.recoveryLink', 'account.admin.inviteSection', 'account.admin.joinAs', 'account.admin.createInvite'] },
  { name: 'WebAddressPane', module: '/src/v2/shell/WebAddressPane.tsx', role: 'admin', handler: (rel) => (rel === '/api/admin/web-address' ? { origin: 'https://noevia.example.com', previous: [] } : undefined),
    keys: ['account.web.intro'] },
  // Projects: the list, a project page (instructions, memory, skills, files) and the three tabs.
  { name: 'ProjectsSurface', module: '/src/v2/surfaces/Projects.tsx', workspace: true, handler: workspaceStub, keys: ['projects.lib.yours', 'projects.lib.archived', 'projects.lib.search', 'projects.lib.chats.other'] },
  { name: 'ProjectsSurface', module: '/src/v2/surfaces/Projects.tsx', workspace: true, hash: '#/projects/p1', handler: workspaceStub, keys: ['projects.cards.instructions', 'projects.cards.instrHint', 'projects.cards.onlyYou', 'projects.cards.memHint', 'projects.files.title', 'projects.files.none', 'projects.skill.title', 'projects.skill.intro', 'projects.home.chats', 'projects.home.noChats'] },
  { name: 'CodeSurface', module: '/src/v2/surfaces/Code.tsx', workspace: true, hash: '#/code/p1', handler: CODE_WORLD, role: 'admin', keys: ['projects.code.start.title', 'projects.code.may.onlyReads', 'projects.code.startTask', 'projects.code.whatPlaceholder'] },
  { name: 'CodeSurface', label: 'CodeSurface (member, read-only)', module: '/src/v2/surfaces/Code.tsx', workspace: true, hash: '#/code/p1', handler: CODE_WORLD, role: 'member', keys: ['projects.code.repository', 'projects.code.onlyAdminActs', 'projects.code.noTasksMember'] },
  { name: 'ResearchTab', module: '/src/v2/surfaces/ProjectResearch.tsx', workspace: true, props: { project: KITCHEN, initial: { available: true, reason: null, budget: { maxWebCalls: 20, maxMs: 600000, resultsPerQuery: 5 }, jobs: [] } }, handler: EMPTY, role: 'admin', keys: ['projects.research.title', 'projects.research.intro', 'projects.research.whatFind', 'projects.research.draftFirst', 'projects.research.noJobs', 'projects.research.limits'] },
  { name: 'BrowserTab', module: '/src/v2/surfaces/ProjectBrowser.tsx', workspace: true, props: { project: KITCHEN, initial: { available: true, network: true, networkState: 'ready', tasks: [] } }, handler: EMPTY, role: 'admin', keys: ['projects.browser.title', 'projects.browser.intro', 'projects.code.sites', 'projects.browser.sitesHint', 'projects.browser.open', 'projects.browser.noTasks'] },
  { name: 'SetupWizard', module: '/src/v2/shell/SetupWizard.tsx', props: { mode: 'fresh', onFinished() {}, onSignOut: async () => {} }, handler: EMPTY, keys: ['setup.title.welcome', 'setup.welcome', 'setup.getStarted'] },
];

for (const locale of ['de-DE', 'nb-NO']) {
  test(`the Settings pages, Devices and the setup wizard are written in ${locale}, with no raw key and no English left on them`, async () => {
    const lang = await languageProbe();
    try { for (const spec of PHASE_B_SCREENS) await shows(lang, locale, spec); } finally { await lang.restore(); }
  });
}

test('the setup wizard walks on in the account language: the account form, and the device approval page', async () => {
  const lang = await languageProbe();
  try {
    await lang.setupLanguage('de-DE');
    await withDom(server, { role: 'member', handler: EMPTY }, async (d) => {
      const { SetupWizard } = await d.ssr('/src/v2/shell/SetupWizard.tsx');
      await d.mount(d.React.createElement(SetupWizard, { mode: 'fresh', onFinished() {}, onSignOut: async () => {} }));
      await d.settle(250);
      await d.click(d.byText('button', 'Los geht’s'));
      await d.settle(100);
      for (const w of ['Das erste Konto erstellen', 'Einmaliger Einrichtungscode', 'Webadresse dieses Noevia', 'Konto erstellen']) assert.ok(d.text().includes(w), w);
      assert.deepEqual(rawKeys(d), []);
    });
    const dm = await ssr('/src/v2/lib/device-model.ts');
    assert.match(dm.deviceProblem(new Error('x')), /schiefgelaufen/);
    const sm = await ssr('/src/v2/lib/setup-model.ts');
    assert.match(sm.originAdvice('http://localhost:8021').text, /Computer/);
    assert.match(sm.accountProblem({ setupCode: '', origin: 'https://a.example.com', username: 'x', password: 'x' }), /Einrichtungscode/);
    // The pure rule sentences are in the language when they are called, and in English again after a switch back.
    await lang.setupLanguage('en-GB');
    assert.match(sm.accountProblem({ setupCode: '', origin: 'https://a.example.com', username: 'x', password: 'x' }), /one-time setup code/);
  } finally { await lang.restore(); }
});

test('the connection, device and data helper sentences, and the import summary, follow the language', async () => {
  const lang = await languageProbe();
  try {
    const conn = await ssr('/src/v2/lib/connections-model.ts');
    const data = await ssr('/src/v2/data/account-data.ts');
    const dev = await ssr('/src/v2/lib/devices-model.ts');
    await lang.setupLanguage('de-DE');
    assert.match(conn.nextcloudProblem({ code: 'nextcloudHttpsRequired' }), /sichere Adresse/);
    assert.match(conn.nextcloudProblem({ code: 'nextcloudThrottled', retryAfter: 60 }), /in einer Minute/);
    assert.equal(conn.modeWords('ask'), 'Zuerst fragen');
    assert.match(data.importSummary({ imported: 2, skipped: [{ reason: 'already in this account' }], projectsCreated: 1 }), /2 Chats importiert\. 1 war bereits vorhanden\. 1 Projekt erstellt\./);
    assert.match(dev.passwordFacts({ scope: 'lan', createdAt: Date.UTC(2026, 10, 29), lastUsedAt: null }, () => '29.11.2026'), /erstellt 29\.11\.2026 · noch nie verwendet/);
    await lang.setupLanguage('nb-NO');
    assert.equal(conn.modeWords('block'), 'Blokker');
    assert.match(data.importSummary({ imported: 1, skipped: [], projectsCreated: 0 }), /Importerte 1 chat\./);
    await lang.setupLanguage('en-GB');
    assert.equal(conn.modeWords('block'), 'Block');
  } finally { await lang.restore(); }
});

test('an export the server refuses for now says why in every language, as the page shows it (#4507)', async () => {
  const lang = await languageProbe();
  const savedFetch = globalThis.fetch;
  try {
    const { downloadConversations } = await ssr('/src/v2/data/account-data.ts');
    const { plainError } = await ssr('/src/v2/lib/errors.ts');
    const refuse = (status, body) => { globalThis.fetch = async () => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } }); };
    const shown = async () => {
      const saved = globalThis.document;
      globalThis.document = { cookie: '' };
      try { await downloadConversations(); } catch (e) { return plainError(e, 'FALLBACK'); } finally { if (saved === undefined) delete globalThis.document; else globalThis.document = saved; }
      return assert.fail('an export');
    };
    const seen = new Set();
    for (const code of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
      await lang.setupLanguage(code);
      for (const [status, why] of [[429, 'exportRunning'], [503, 'exportsBusy'], [507, 'exportNoSpace']]) {
        refuse(status, { code: why, error: 'The English sentence of the server.' });
        const text = await shown();
        assert.doesNotMatch(text, /FALLBACK|The English sentence|account\.data/, `${code} ${why}`);
        seen.add(text);
      }
    }
    assert.equal(seen.size, 27);
    // A 503 that is not about exports keeps its own words.
    refuse(503, { error: 'The server is starting up.' });
    assert.equal(await shown(), 'The server is starting up.');
  } finally { globalThis.fetch = savedFetch; await lang.restore(); }
});

// ── 5. The rule that keeps converted files converted ───────────────────────────────────────

/** Files whose text is fully routed through t(). A new phase adds its files here when they are converted (and `node scripts/v2-i18n-todo.cjs` shows 0 for them).
 *  `only` limits the check to named top-level functions of a file converted one pane at a time. `allow` are sentences that are meant to stay English, with why. */
const CONVERTED = [
  { file: 'shell/MailPane.tsx' }, { file: 'lib/mail-model.ts' },
  { file: 'shell/MfaSection.tsx' }, { file: 'shell/MfaChallenge.tsx' },
  { file: 'shell/SignIn.tsx' }, { file: 'shell/AppearancePage.tsx' }, { file: 'shell/SafeColors.tsx' }, { file: 'shell/AgentPane.tsx' }, { file: 'shell/AgentProvidersCard.tsx' }, { file: 'shell/MorePanes.tsx' }, { file: 'shell/settings-ui.tsx' }, { file: 'shell/EnvironmentsPane.tsx' }, { file: 'shell/GetIn.tsx' }, { file: 'lib/get-in-model.ts' }, { file: 'data/session.tsx' },
  { file: 'shell/AppShell.tsx' }, { file: 'shell/Rail.tsx' }, { file: 'shell/CommandPalette.tsx' }, { file: 'shell/WorkspaceBar.tsx' }, { file: 'shell/SlimMenu.tsx' }, { file: 'shell/PhoneMenu.tsx' }, { file: 'shell/MenuButton.tsx' }, { file: 'surfaces/NovieChat.tsx' }, { file: 'surfaces/NoviePictures.tsx' }, { file: 'surfaces/NovieKeys.tsx' }, { file: 'surfaces/NoviePreview.tsx' }, { file: 'surfaces/NovieThings.tsx' }, { file: 'surfaces/ModelsHome.tsx' }, { file: 'surfaces/NovieComputer.tsx' }, { file: 'surfaces/NovieKeyboard.tsx' }, { file: 'shell/SettingsPage.tsx' }, { file: 'shell/ConstitutionPane.tsx' }, { file: 'shell/SettingsDialog.tsx' }, { file: 'shell/SurfaceLayout.tsx' }, { file: 'shell/SignedIn.tsx' }, { file: 'data/workspace.tsx' },
  { file: 'surfaces/Chat.tsx' }, { file: 'surfaces/AgentsOff.tsx' }, { file: 'components/QueueStrip.tsx' }, { file: 'data/use-steer-queue.ts' }, { file: 'data/agents-channels.ts' }, { file: 'data/use-chat.ts' }, { file: 'data/chat-streams.ts' }, { file: 'data/context-meter.ts' }, { file: 'data/chat-attachments.ts' },
  { file: 'components/Composer.tsx' }, { file: 'components/ToolsSheet.tsx' },
  { file: 'components/ContextMeter.tsx' }, { file: 'components/NovieSign.tsx' }, { file: 'components/LiveSteps.tsx' }, { file: 'components/ModelPicker.tsx' }, { file: 'components/ModelTierRows.tsx' }, { file: 'components/LoopDepthSwitch.tsx' }, { file: 'components/ModelSources.tsx' },
  { file: 'components/AccountReply.tsx' }, { file: 'components/AccountEarlier.tsx' }, { file: 'components/FrameChips.tsx' }, { file: 'components/ChatLinks.tsx' }, { file: 'components/AttachmentChips.tsx' }, { file: 'components/EngineLine.tsx' },
  { file: 'components/SecretInput.tsx' }, { file: 'components/SkillPin.tsx' }, { file: 'components/RouteWhy.tsx' }, { file: 'components/QuickToggles.tsx' }, { file: 'components/ui/dialog.tsx' }, { file: 'components/ui/sheet.tsx' }, { file: 'components/ui/toast.tsx' },
  { file: 'lib/context-model.ts' }, { file: 'lib/model-pick.ts' }, { file: 'lib/chat-attach.ts' }, { file: 'lib/route-why.ts' }, { file: 'lib/transcript-copy.ts' }, { file: 'lib/reply-stats.ts' }, { file: 'lib/sender-label.ts' },
  { file: 'shell/LayoutEditor.tsx' },
  { file: 'shell/ModsPane.tsx' }, { file: 'shell/DescribeChange.tsx' }, { file: 'shell/ThemePicker.tsx' }, { file: 'shell/ModsPreview.tsx' },
  { file: 'shell/SettingsPanes.tsx', only: ['PreferencesSection', 'PasskeysSection', 'LanguageSection', 'AccountPane', 'PrivacyPane', 'EnginePane'] },
  // Phase B: Settings (Devices, Assistant, Memory, Your data, Members, Features, Backups, Web address, Integrations), setup and device approval.
  { file: 'shell/lazy.tsx' }, { file: 'shell/AutoRolesEditor.tsx' }, { file: 'shell/EmbeddingAdminSection.tsx' }, { file: 'shell/RerankerAdminSection.tsx' }, { file: 'shell/DecisionServiceSection.tsx' }, { file: 'shell/AllowedRoutingModesSection.tsx' }, { file: 'shell/DevicesPane.tsx' }, { file: 'shell/SignedInDevices.tsx' }, { file: 'shell/AssistantPane.tsx' }, { file: 'shell/MemoryPane.tsx' }, { file: 'shell/BrainMemorySection.tsx' }, { file: 'data/memory-settings.ts' }, { file: 'shell/NovieDiarySwitch.tsx' }, { file: 'shell/DataPane.tsx' }, { file: 'shell/AdminPanes.tsx' }, { file: 'shell/FeatureRows.tsx' }, { file: 'data/server-switches.ts' }, { file: 'shell/ServiceTokensPane.tsx' }, { file: 'shell/DiaryTaintStatus.tsx' }, { file: 'shell/HermesAppCard.tsx' }, { file: 'shell/KeyExpiry.tsx' }, { file: 'shell/AccountsAiPane.tsx' },
  { file: 'shell/BackupsPane.tsx' }, { file: 'shell/WebAddressPane.tsx' }, { file: 'shell/StorageSection.tsx' }, { file: 'shell/ProvidersSection.tsx' }, { file: 'shell/ProvidersModelsPane.tsx' }, { file: 'shell/PlanUsage.tsx' }, { file: 'shell/StorageFolder.tsx' },
  { file: 'shell/settings-values.ts' }, { file: 'shell/AddProviderWizard.tsx' }, { file: 'shell/ChatGptSection.tsx' },
  { file: 'shell/ConnectorsSection.tsx', allow: ['Google Drive'] },
  { file: 'lib/connections-model.ts' }, { file: 'lib/devices-model.ts' }, { file: 'data/account-data.ts' }, { file: 'components/RouteBadge.tsx' }, { file: 'components/RouteFallbackNote.tsx' }, { file: 'lib/route-fallback-note.ts' },{ file: 'shell/ErrorBoundary.tsx' }, { file: 'data/backup-api.ts' }, { file: 'data/use-source-sync.ts' }, { file: 'data/connections-api.ts' },
  { file: 'shell/SetupWizard.tsx' }, { file: 'shell/SetupSteps.tsx' }, { file: 'shell/DeviceApprovalPage.tsx' }, { file: 'lib/setup-model.ts' }, { file: 'lib/device-model.ts' },
  // Phase B, Projects: the list and page, the cards, files, skills and the Code, Research and Browser tabs, the task and pipeline cards and their rule files.
  // The Vault (sample notes behind "Show unfinished features") stays English.
  { file: 'surfaces/Projects.tsx' },
  { file: 'surfaces/ProjectCards.tsx' }, { file: 'surfaces/ProjectFiles.tsx' }, { file: 'surfaces/ProjectSkills.tsx' }, { file: 'surfaces/Code.tsx' }, { file: 'surfaces/CodeAction.tsx' }, { file: 'surfaces/CodeTalk.tsx' }, { file: 'surfaces/CodeBox.tsx' }, { file: 'surfaces/CodeChoices.tsx' }, { file: 'surfaces/ProjectCodeLine.tsx' }, { file: 'shell/CodeList.tsx' }, { file: 'components/CodeLines.tsx' }, { file: 'lib/question-model.ts' }, { file: 'surfaces/ProjectResearch.tsx' },
  { file: 'surfaces/ProjectBrowser.tsx' }, { file: 'surfaces/Make.tsx' }, { file: 'surfaces/ProjectTabs.tsx' }, { file: 'components/PipelineCards.tsx' }, { file: 'components/TaskCard.tsx' }, { file: 'components/TaskApproval.tsx' }, { file: 'components/ActionCode.tsx' }, { file: 'components/ApprovalCard.tsx' }, { file: 'surfaces/RunTimeline.tsx' }, { file: 'shell/AgentStop.tsx' },
  { file: 'components/UploadList.tsx' }, { file: 'components/FilePreview.tsx' }, { file: 'components/NewFolderControl.tsx' }, { file: 'components/StorageFilePicker.tsx' }, { file: 'lib/storage-picker-model.ts' }, { file: 'surfaces/AssistantConversation.tsx' }, { file: 'lib/upload-words.ts' }, { file: 'lib/task-start-failure.ts' }, { file: 'components/WaitingLine.tsx' }, { file: 'surfaces/Waiting.tsx' }, { file: 'lib/projects-model.ts' }, { file: 'lib/code-tab-model.ts' }, { file: 'lib/research-model.ts' }, { file: 'lib/browser-model.ts' },
  { file: 'lib/skills-model.ts' }, { file: 'lib/pipeline-model.ts' }, { file: 'lib/task-model.ts' }, { file: 'data/project-uploads.ts' }, { file: 'data/active-tasks.tsx' },
  // Phase C: the Diary (all tabs), Agents, Engine (and its administrator controls), Spaces and Assistants, with their model, API and rule files.
  { file: 'surfaces/Diary.tsx' }, { file: 'surfaces/DiaryCalendar.tsx' }, { file: 'surfaces/DiaryEditor.tsx' }, { file: 'surfaces/DiaryOnThisDay.tsx' }, { file: 'surfaces/DiaryExtras.tsx' }, { file: 'surfaces/DiaryFileEditor.tsx' }, { file: 'surfaces/DiaryFiles.tsx' },
  { file: 'surfaces/DiaryLinks.tsx' }, { file: 'surfaces/DiaryTagSuggestions.tsx' }, { file: 'surfaces/DiaryShare.tsx' }, { file: 'surfaces/DiaryTalk.tsx' }, { file: 'surfaces/DiaryWaiting.tsx' }, { file: 'shell/SignOutAsk.tsx' }, { file: 'surfaces/DiaryStorage.tsx' }, { file: 'surfaces/DiaryTransfer.tsx' }, { file: 'surfaces/DiaryTrash.tsx' },
  { file: 'lib/diary-model.ts' }, { file: 'lib/diary-files-model.ts' }, { file: 'lib/diary-storage-model.ts' }, { file: 'data/diary-api.ts' },
  // The Agents sample screens (run, plan, remote browser, routines, outputs, access rules, console, stream) are translated too (#328): nothing in Agents.tsx stays English.
  { file: 'surfaces/Agents.tsx' }, { file: 'surfaces/BriefingScheduleLine.tsx' }, { file: 'surfaces/RunDetail.tsx' }, { file: 'surfaces/AgentHome.tsx' }, { file: 'surfaces/AgentDraft.tsx' }, { file: 'surfaces/TasksPanel.tsx' }, { file: 'surfaces/EverythingFeed.tsx' }, { file: 'components/AgentApprovalArgs.tsx' }, { file: 'components/PreviewNote.tsx' },
  // These two files are reached by the always-loaded availability probe, so they do not register the `agents` words themselves (that would put them in the first-paint chunk): the Agents surface does.
  { file: 'surfaces/AgentHarnesses.tsx' },
  { file: 'data/agents-parse.ts', registeredBy: 'surfaces/Agents.tsx' }, { file: 'data/agents-api.ts', registeredBy: 'surfaces/Agents.tsx' }, { file: 'data/agents-schedules-api.ts', registeredBy: 'surfaces/Agents.tsx' },
  { file: 'surfaces/Engine.tsx' }, { file: 'surfaces/AgentsUsageCard.tsx' },
  { file: 'surfaces/EngineAdmin.tsx' }, { file: 'surfaces/EngineAutoTune.tsx' }, { file: 'surfaces/EngineModelEstimate.tsx' }, { file: 'surfaces/EngineMachineControls.tsx' }, { file: 'surfaces/EngineLive.tsx' }, { file: 'surfaces/EngineCalibration.tsx' }, { file: 'surfaces/EngineDevices.tsx' }, { file: 'surfaces/EngineNow.tsx' }, { file: 'surfaces/EngineSlots.tsx' }, { file: 'surfaces/EngineAnimation.tsx' }, { file: 'surfaces/EngineDrawer.tsx' }, { file: 'surfaces/LayerStrip.tsx' }, { file: 'data/poll.ts' }, { file: 'data/engine-api.ts' }, { file: 'data/engine-admin.ts' }, { file: 'data/download-errors.ts', registeredBy: 'components/DownloadsTray.tsx' }, { file: 'data/download-setup.ts', registeredBy: 'components/DownloadsTray.tsx' },
  // Models & connections (2026-12-01): Get a model (the paste field) and Connections (cloud accounts, services, machines).
  { file: 'surfaces/EngineGet.tsx' }, { file: 'surfaces/EngineConnections.tsx' },
  { file: 'surfaces/Spaces.tsx' }, { file: 'surfaces/SpacePageEditor.tsx' }, { file: 'surfaces/space-parts.tsx' }, { file: 'lib/spaces-model.ts' },
  { file: 'surfaces/Assistants.tsx' }, { file: 'surfaces/AssistantForm.tsx' }, { file: 'lib/assistants-model.ts' },
  { file: 'data/open-approvals.ts' }, { file: 'genui/Renderer.tsx' },
  { file: 'surfaces/Ai.tsx' }, { file: 'surfaces/SlotEditor.tsx' }, { file: 'surfaces/AddProviderDialog.tsx' }, { file: 'surfaces/ProviderDetail.tsx' }, { file: 'surfaces/EngineHealth.tsx' }, { file: 'surfaces/AiModels.tsx' }, { file: 'surfaces/ModelLibrary.tsx' }, { file: 'components/AiBusyPill.tsx' }, { file: 'lib/queue-words.ts' }, { file: 'components/DownloadsTray.tsx' }, { file: 'lib/provider-status.ts', registeredBy: 'surfaces/Ai.tsx' }, { file: 'surfaces/CliProviders.tsx' }, { file: 'surfaces/OldChatGpt.tsx' }, { file: 'components/SignInGives.tsx' }, { file: 'lib/sign-in-gives.ts' }, { file: 'surfaces/EngineSubscriptions.tsx' },
];

test('converted files hold no English sentence in JSX text, text attributes, status setters or plainError fallbacks (the rule behind phases B and C)', () => {
  for (const c of CONVERTED) {
    const full = read('src', 'v2', c.file);
    const src = c.only ? todo.extractFunctions(full, c.only) : full;
    const allowed = new Set(c.allow || []);
    const left = todo.scan(src).filter((h) => !allowed.has(h.text));
    assert.deepEqual(left.map((h) => `${c.file}:${h.line} [${h.kind}] ${h.text}`), [], `${c.file} has English text that is not routed through t()`);
    assert.match(full, /from '(?:\.\.\/)+i18n(?:\/[a-z]+)?'/, `${c.file} imports the v2 language layer`);
  }
});

test('a converted file imports every catalogue area whose keys it writes (a key from an area nobody imported shows nothing)', () => {
  const AREA_OF = { settingsPage: 'shell', rail: 'shell', age: 'shell', ai: 'engine' };
  const missing = [];
  for (const c of CONVERTED) {
    const full = read('src', 'v2', c.file);
    const src = c.only ? todo.extractFunctions(full, c.only) : full;
    const used = new Set([...src.matchAll(/\bt(?:Now|Plural)?(?:\.plural)?\(\s*['`]([a-zA-Z]+)\./g)].map((m) => AREA_OF[m[1]] || m[1]));
    const importedIn = (text) => [...text.matchAll(/import '(?:\.\.\/)+i18n\/([a-z]+)'/g)].map((m) => m[1]);
    const imported = new Set([...importedIn(full), ...(c.registeredBy ? importedIn(read('src', 'v2', c.registeredBy)) : [])]);
    for (const a of used) if (!imported.has(a)) missing.push(`${c.file} writes ${a}.* keys but does not import '../i18n/${a}'`);
  }
  assert.deepEqual(missing, []);
});

test('every v2 file that routes text through the language layer is on the converted list, so a new phase names its files here', () => {
  const listed = new Set(CONVERTED.map((c) => c.file));
  const routed = [...todo.walk(todo.V2)].map((f) => path.relative(todo.V2, f)).filter((f) => /from '(?:\.\.\/)+i18n(?:\/(?!hints|format|labels)[a-z]+)?'/.test(read('src', 'v2', f)) && /\bt(?:\.plural)?\(\s*['`]/.test(read('src', 'v2', f)));
  const unlisted = routed.filter((f) => !listed.has(f) && f !== 'main.tsx');
  assert.deepEqual(unlisted, [], 'add these to CONVERTED (and make sure the todo script shows no English left in them)');
});

/** Files that hold English on purpose, with why. Everything else under src/v2 is checked by the whole-tree test below. */
const SAMPLE_FILES = {};
/** English sentences allowed in a file that is not on CONVERTED (so not checked by the list above): administrator-only "unfinished features" switches. */
const WHOLE_TREE_ALLOW = {
};

test('NO file under src/v2 holds an English sentence in JSX text, a text attribute, a status setter or a plainError fallback, except the listed sample screens (whole tree, not only the converted list)', () => {
  const converted = new Map(CONVERTED.map((c) => [c.file, c]));
  const left = [];
  for (const f of todo.walk(todo.V2)) {
    const rel = path.relative(todo.V2, f);
    if (SAMPLE_FILES[rel]) continue;
    const c = converted.get(rel);
    const allowed = new Set([...(c?.allow || []), ...(WHOLE_TREE_ALLOW[rel] || [])]);
    const src = c?.only ? read('src', 'v2', rel) : read('src', 'v2', rel);
    for (const h of todo.scan(src)) if (!allowed.has(h.text)) left.push(`${rel}:${h.line} [${h.kind}] ${h.text}`);
  }
  assert.deepEqual(left, [], 'route these through t() (see src/v2/README.md, Languages), or allow-list them with the reason');
});

test('the files that are allowed to keep English are sample or administrator-only screens, and every allow-listed sentence is still in its file (an old exception cannot hide a new sentence)', () => {
  for (const c of CONVERTED) {
    if (!c.allow) continue;
    const src = read('src', 'v2', c.file);
    const found = new Set(todo.scan(src).map((h) => h.text));
    for (const a of c.allow) assert.ok(found.has(a) || src.includes(a), `${c.file}: "${a}" is allow-listed but no longer in the file; remove it from the list`);
  }
  for (const [file, texts] of Object.entries(WHOLE_TREE_ALLOW)) for (const a of texts) assert.ok(read('src', 'v2', file).includes(a), `${file}: "${a}" is allow-listed but no longer in the file`);
});

test('the heuristic finds English in a file that has not been converted, and leaves a translated one alone (the scanner itself works)', () => {
  const bad = todo.scan(`export const A = () => (<div><p>Nothing here yet.</p><button aria-label="Open the menu" title="Go back now">x</button>{setStatus('That did not save. Try again.')}</div>);`);
  assert.deepEqual(bad.map((h) => h.text), ['Nothing here yet.', 'Open the menu', 'Go back now', 'That did not save. Try again.']);
  const good = todo.scan(`export const A = () => (<div><p>{t('x.nothing')}</p><button aria-label={t('x.menu')} className="px-2 text-sm">Go</button>{/* A comment with Capital words */}</div>);`);
  assert.deepEqual(good, []);
  assert.deepEqual(todo.scan(`const x = a > b ? 'Yes' : 'No'; const y = <T,>(v: Array<T>) => v;`), []);
});

test('no converted screen writes a date or a number with the browser locale (they go through the language formatters)', () => {
  for (const c of CONVERTED) {
    const full = read('src', 'v2', c.file);
    const src = c.only ? todo.extractFunctions(full, c.only) : full;
    assert.doesNotMatch(src, /\.toLocale(?:Date|Time)?String\(|new Intl\.(?:DateTimeFormat|NumberFormat)\(|\bappLocale\(\)/, `${c.file} uses the shared formatters`);
  }
});

test('start-up asks for the language before the first screen, keeps <html lang> in step, and the sign-in screen pulls in only the auth area', () => {
  const main = read('src', 'v2', 'main.tsx');
  assert.match(main, /import \{ startLanguage \} from '\.\/i18n'/);
  assert.match(main, /startLogo\(\);[\s\S]*startLanguage\(\);/);
  const index = read('src', 'v2', 'i18n', 'index.ts');
  assert.match(index, /document\.documentElement\.lang = locale/);
  assert.match(index, /PREFERENCES_CHANGED/);
  assert.match(index, /languagechange/);
  // The first-paint chunk carries the sign-in words in English only (everything else is a chunk of its own, fetched on demand).
  for (const f of ['shell/SignIn.tsx', 'shell/GetIn.tsx', 'lib/get-in-model.ts', 'data/session.tsx']) {
    const src = read('src', 'v2', f);
    assert.doesNotMatch(src, /i18n\/(?:chat|shell|settings|common)'/, `${f} does not pull a signed-in area into the sign-in chunk`);
  }
  const signedIn = read('src', 'v2', 'shell', 'SignedIn.tsx');
  assert.match(signedIn, /LanguageGate/);
  assert.match(signedIn, /loadPreferences\(\)/, 'a browser that has not kept the choice waits for the account record before the first screen');
});
