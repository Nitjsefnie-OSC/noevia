'use strict';
// #187 (option A): the Settings page that holds the default assistant's answer style is called "Response style" on screen, in all nine languages,
// so it no longer reads like the sidebar's "Assistants" item. Only the visible label changed: the page id (`Assistant`), its address
// (`#/settings/assistant`), its string key (`settingsPage.assistant`) and its task words stay, so saved links and old searches keep working.
// Also #2620: two English "Task" strings say "Task mode" and "Code task" (the other languages already did).
// jsdom through Vite SSR for the screen checks (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const ROOT = path.join(__dirname, '..', '..');
const read = (...p) => fs.readFileSync(path.join(ROOT, ...p), 'utf8');

function loadTs(file) {
  const code = ts.transpileModule(fs.readFileSync(file, 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const exp = {}; vm.runInNewContext(code, { exports: exp, require: () => ({}) });
  return Object.values(exp).find((v) => v && typeof v === 'object') || {};
}
const shell = (locale) => loadTs(path.join(ROOT, 'src', 'v2', 'i18n', 'shell', `${locale}.ts`));

const LABELS = {
  'en-GB': 'Response style', 'de-DE': 'Antwortstil', 'es-ES': 'Estilo de respuesta', 'fr-FR': 'Style de réponse', 'it-IT': 'Stile di risposta',
  'nb-NO': 'Svarstil', 'nl-NL': 'Antwoordstijl', 'pt-BR': 'Estilo de resposta', 'sv-SE': 'Svarsstil',
};
const SIDEBAR = { 'en-GB': 'Assistants', 'de-DE': 'Assistenten', 'nb-NO': 'Assistenter', 'sv-SE': 'Assistenter' };

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const load = (p) => server.ssrLoadModule(p);

// ── The catalogues ──────────────────────────────────────────────────────────────────────────

test('the Settings page is named "Response style" in all nine languages, under the same key as before', () => {
  for (const [locale, label] of Object.entries(LABELS)) {
    const t = shell(locale);
    assert.equal(t['settingsPage.assistant'], label, `${locale}: the page label`);
    assert.ok(!('settingsPage.responseStyle' in t), `${locale}: no new key was added, the old key carries the new words`);
  }
  // American English has no spelling difference here, so it falls back to the British label and must not carry a copy.
  assert.ok(!('settingsPage.assistant' in shell('en-US')));
});

test('the sidebar item "Assistants" is untouched', () => {
  for (const [locale, word] of Object.entries(SIDEBAR)) assert.equal(shell(locale)['shell.nav.assistants'], word, locale);
  // And no Settings page label is the same word as the sidebar item any more.
  for (const locale of Object.keys(LABELS)) assert.notEqual(shell(locale)['settingsPage.assistant'], shell(locale)['shell.nav.assistants'], locale);
});

// ── Address, id and search keep working ─────────────────────────────────────────────────────

test('the page id and the address are unchanged, so a saved link still opens the page', async () => {
  const routes = await load('/src/v2/lib/entry-routes.ts');
  const search = await load('/src/v2/lib/settings-search.ts');
  assert.equal(routes.SETTINGS_PAGES.assistant, 'Assistant');
  // Settings is a routed page now (not a hash command): the address slug of a page is its name in lower case, so a saved link still names the same page.
  for (const [slug, name] of Object.entries(routes.SETTINGS_PAGES)) assert.equal(name.toLowerCase().replace(/ /g, '-'), slug, `${name} keeps its address`);
  assert.equal(routes.hashCommand('#/settings/assistant'), null, 'the address is a page, not a command');
  // The old classic address still lands on the same page.
  assert.deepEqual(routes.entryAction({ pathname: '/settings/personalization' }), { kind: 'replace', url: '/#/settings/assistant' });
  assert.ok(search.SETTINGS_PAGE_LIST.includes('Assistant'));
  assert.ok(!search.SETTINGS_PAGE_LIST.includes('Response style'));
  assert.ok(!Object.values(routes.SETTINGS_PAGES).includes('Response style'));
});

test('searching "assistant" still finds the page, and so do the new words', async () => {
  const { searchSettings, SETTINGS_PAGE_LIST, SETTINGS_KEYWORDS } = await load('/src/v2/lib/settings-search.ts');
  for (const q of ['assistant', 'Assistant', 'assist', 'response style', 'style', 'tone', 'personalization']) {
    assert.ok(searchSettings(SETTINGS_PAGE_LIST, q).some((m) => m.id === 'Assistant'), `"${q}" finds the page`);
  }
  assert.match(SETTINGS_KEYWORDS.Assistant, /\bassistant\b/, 'the old word stays a search word');
  assert.match(SETTINGS_KEYWORDS.Assistant, /response style/);
});

// ── The screen ──────────────────────────────────────────────────────────────────────────────

async function openSettings(d, category) {
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(Host));
  await d.settle();
}
const handler = (rel) => (rel === '/api/account/instructions' ? { text: '', style: 'default', advanced: { length: 'auto', tone: 'auto', formatting: 'auto', emoji: 'auto' }, language: '', maxChars: 200 } : undefined);

for (const [locale, label] of Object.entries(LABELS)) {
  test(`${locale}: the Settings list and the page heading say "${label}"`, async () => {
    await withDom(server, { role: 'member', language: locale, hash: '#/settings/assistant', handler }, async (d) => {
      await openSettings(d, 'Assistant');
      // Wait for the words to appear instead of a fixed pause: on a busy machine the language file and the lazy page arrive late (#160).
      await d.waitFor(() => d.qa('button').some((b) => b.textContent.trim() === label) && d.q('[data-settings-page] h1')?.textContent.trim() === label, { what: `the "${label}" list entry and heading` });
      const buttons = d.qa('button').map((b) => b.textContent.trim());
      assert.ok(buttons.includes(label), `${locale}: the list has a "${label}" entry (${buttons.slice(0, 12).join(' | ')})`);
      assert.equal(d.q('[data-settings-page] h1')?.textContent.trim(), label, `${locale}: the heading`);
      assert.equal(buttons.includes(locale === 'en-GB' ? 'Assistant' : shell(locale)['shell.nav.assistants']), false, 'the old word is not a Settings entry');
    });
  });
}

test('searching the old word in Settings still shows the page (by its id), and the new label by its own words', async () => {
  await withDom(server, { role: 'member', language: 'de-DE', hash: '#/settings/appearance', handler }, async (d) => {
    await openSettings(d, 'Appearance');
    const box = d.q('input[type=search]');
    assert.ok(box, 'the settings search box');
    const found = () => d.qa('button').some((b) => b.textContent.trim().startsWith('Antwortstil'));
    await d.setValue(box, 'assistant');
    await d.waitFor(found, { what: 'the old English word to find "Antwortstil"' });
    assert.ok(found(), 'the old English word still finds "Antwortstil"');
    await d.setValue(box, 'antwort');
    await d.waitFor(found, { what: 'the new word to find "Antwortstil"' });
    assert.ok(found(), 'the new word finds it');
  });
});

// ── #2620: two English strings ──────────────────────────────────────────────────────────────

test('the two English Task strings say "Task mode" and "Code task", and the other languages agree', () => {
  const load2 = (loc) => loadTs(path.join(ROOT, 'src', 'shared', 'i18n', `${loc}.ts`));
  const en = load2('en-GB');
  assert.equal(en['tools.reason.codeNeedsCowork'], 'Switch this session to Task mode to use the coding harness.');
  assert.equal(en['tools.reason.codeNeedsProject'], 'Open a project chat to run a Code task.');
  const expect = {
    'de-DE': [/Modus „Aufgabe“/, /Code-Aufgabe/], 'fr-FR': [/mode Tâche/, /tâche de code/], 'es-ES': [/modo Tarea/, /tarea de código/],
    'it-IT': [/modalità Attività/, /attività di codice/], 'nb-NO': [/modusen Oppgave/, /kodeoppgave/], 'nl-NL': [/modus Taak/, /codetaak/],
    'pt-BR': [/modo Tarefa/, /tarefa de código/], 'sv-SE': [/läget Uppgift/, /koduppgift/],
  };
  for (const [loc, [mode, task]] of Object.entries(expect)) {
    const t = load2(loc);
    assert.match(t['tools.reason.codeNeedsCowork'], mode, `${loc}: Task mode`);
    assert.match(t['tools.reason.codeNeedsProject'], task, `${loc}: Code task`);
  }
});
