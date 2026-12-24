'use strict';
// The app loads its fonts itself (src/v2/fonts.css + src/v2/fonts/). Four sets under Settings > Appearance > Fonts: Soft space (the default), Calm (Onest), Clear (SUSE) and Classic
// (the app as it was). Only the chosen set's files are asked for, before the page paints, and a stand-in with the same measurements holds their place.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const ROOT = path.join(__dirname, '..', '..');
const read = (p) => fs.readFileSync(path.join(ROOT, p), 'utf8');
const css = read('src/v2/fonts.css').replace(/\/\*[\s\S]*?\*\//g, '');
const tokens = read('src/v2/tokens.css');
const faces = (css.match(/@font-face\s*{[^}]*}/g) || []).map((body) => ({ body, family: /font-family: '([^']+)'/.exec(body)[1], file: /url\('\.\/(fonts\/[^']+)'\)/.exec(body)?.[1] }));

test('every face the sets name is declared with swap, its file is there, and no rule reaches out of the folder', () => {
  for (const f of faces.filter((x) => x.file)) { assert.match(f.body, /font-display:\s*swap/); assert.ok(fs.existsSync(path.join(ROOT, 'src/v2', f.file)), f.file); }
  const own = new Set(faces.filter((x) => x.file).map((f) => f.family));
  assert.deepEqual([...own].sort(), ['Inter Variable', 'Kodchasan', 'Onest', 'SUSE', 'SUSE Mono', 'Source Serif 4 Variable']);
  assert.doesNotMatch(css, /https?:|\.\.\//);
  assert.match(tokens, /--ui-font: Onest, "Onest Stand-in"/); assert.match(tokens, /--ui-font: SUSE, "SUSE Stand-in"/); assert.match(tokens, /--display-font: Kodchasan, "Kodchasan Stand-in"/);
  assert.match(read('src/v2/main.tsx'), /import '\.\/fonts\.css'/);
});

test('no jump: each new face has a stand-in from the device with its own measurements', () => {
  for (const family of ['Onest', 'Kodchasan', 'SUSE']) {
    const f = faces.find((x) => x.family === `${family} Stand-in`);
    assert.ok(f && !f.file, family);
    for (const k of ['size-adjust', 'ascent-override', 'descent-override', 'line-gap-override']) assert.match(f.body, new RegExp(`${k}: [\\d.]+%`), `${family} ${k}`);
    assert.match(f.body, /src: local\('Arial/);
  }
});

test('the licences came along', () => {
  const notices = read('../THIRD_PARTY_NOTICES.md');
  for (const [name, file] of [['Onest', 'onest'], ['Kodchasan', 'kodchasan'], ['SUSE', 'suse']]) {
    assert.match(read(`src/v2/fonts/OFL-${file}.txt`), /SIL OPEN FONT LICENSE Version 1\.1/i); assert.ok(notices.includes(`The ${name} Project Authors`), name); assert.match(read('src/v2/lib/licenses.ts'), new RegExp(`The ${name} Project Authors`));
  }
});

function boot(appearance) {
  const { JSDOM } = require('jsdom');
  const head = read('ui-v2.html').match(/<link rel="font-of-set"[^>]*>/g).join('');
  const w = new JSDOM(`<!doctype html><html><head>${head}</head></html>`, { runScripts: 'outside-only', url: 'http://localhost/' }).window;
  w.matchMedia = () => ({ matches: false });
  if (appearance) w.localStorage.setItem('noevia.v2.appearance', JSON.stringify(appearance));
  w.eval(read('public/v2-boot.js'));
  const d = w.document.documentElement.dataset;
  return { roles: [d.fontUi, d.fontDisplay, d.fontMono], files: [...w.document.querySelectorAll('link[rel="preload"]')].map((l) => /fonts\/([a-z-]+?)-latin/.exec(l.href)[1]) };
}
test('before paint only the chosen set is asked for, and somebody\'s own fonts from before are kept', () => {
  assert.doesNotMatch(read('ui-v2.html'), /rel="preload"[^>]*font/, 'the page itself asks for none');
  assert.deepEqual(boot(), { roles: ['onest', 'kodchasan', 'suse'], files: ['onest', 'kodchasan'] });
  assert.deepEqual(boot({ preset: 'pine' }).files, ['onest', 'kodchasan'], 'a theme alone is not a font of one\'s own');
  assert.deepEqual(boot({ font: 'onest' }), { roles: ['onest', 'plain', 'suse'], files: ['onest'] });
  assert.deepEqual(boot({ font: 'suse' }), { roles: ['suse', 'plain', 'suse'], files: ['suse'] });
  assert.deepEqual(boot({ font: 'classic' }), { roles: ['inter', 'fraunces', 'jetbrains'], files: ['inter'] });
  assert.deepEqual(boot({ fontUi: 'system' }), { roles: ['system', 'fraunces', 'jetbrains'], files: ['inter'] });
  assert.deepEqual(boot({ font: '"><x' }).roles, ['onest', 'kodchasan', 'suse'], 'junk is the default');
});

test('the Diary\'s entries keep their serif in every set', () => {
  for (const f of ['DiaryEditor.tsx', 'DiaryFileEditor.tsx']) { const s = read(`src/v2/surfaces/${f}`); assert.match(s, /font-diary font-display-/); assert.doesNotMatch(s, /font-display font-display-/); }
  assert.match(tokens, /--diary-font: "Fraunces Variable", Fraunces, "Source Serif 4 Variable"/);
  for (const m of tokens.matchAll(/\[data-font-display="(kodchasan|plain)"\] \{([^}]*)\}/g)) assert.doesNotMatch(m[2], /--diary-font/, m[1]);
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('Settings: one choice of a whole set; the page and the script before it agree; nine languages', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/appearance', handler: () => json({}, 404) }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme, resolveAppearance, FONT_SETS } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(Host)); await d.settle(80);
    const root = d.w.document.documentElement;
    const roles = () => [root.dataset.fontUi, root.dataset.fontDisplay, root.dataset.fontMono];
    const all = () => d.qa('[data-font-set]'); const pick = (id) => d.click(d.q(`[data-font-set="${id}"]`));
    assert.deepEqual(all().map((b) => b.getAttribute('aria-label')), ['Classic', 'Soft space', 'Calm', 'Clear']);
    assert.equal(d.q('[data-font-set][aria-checked="true"]').dataset.fontSet, 'soft');
    assert.deepEqual(roles(), ['onest', 'kodchasan', 'suse']);
    await pick('suse'); assert.deepEqual(roles(), ['suse', 'plain', 'suse']);
    await pick('classic'); assert.deepEqual(roles(), ['inter', 'fraunces', 'jetbrains']);
    for (const saved of [{}, { font: 'suse' }, { fontMono: 'system' }, { font: 'nope' }]) {
      const a = resolveAppearance(saved); const set = FONT_SETS[a.font];
      assert.deepEqual([set?.ui ?? a.fontUi, set?.display ?? a.fontDisplay, set?.mono ?? a.fontMono], boot(saved).roles, JSON.stringify(saved));
    }
  });
  const dir = path.join(ROOT, 'src/v2/i18n/settings');
  for (const f of fs.readdirSync(dir).filter((x) => /^[a-z]{2}-[A-Z]{2}\.ts$/.test(x) && x !== 'en-US.ts')) for (const k of ['soft', 'calm', 'clear', 'classic', 'mix', 'sample']) assert.match(fs.readFileSync(path.join(dir, f), 'utf8'), new RegExp(`"settings\\.type\\.${k}": "[^"]+"`), `${f} ${k}`);
});

test('what somebody had mixed by hand stays as "Your mix", also after they pick a set', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/appearance', handler: () => json({}, 404) }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.appearance', JSON.stringify({ fontUi: 'geometric', fontMono: 'system' }));
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx'); const { useTheme } = await d.ssr('/src/v2/shell/theme.ts'); const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    await d.mount(d.React.createElement(() => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} }))); await d.settle(80);
    const root = d.w.document.documentElement; const roles = () => [root.dataset.fontUi, root.dataset.fontDisplay, root.dataset.fontMono];
    assert.deepEqual(roles(), ['geometric', 'fraunces', 'system']); assert.equal(d.q('[data-ap-value="fonts"]').textContent, 'Your mix'); assert.equal(d.qa('[data-font-set]').length, 5);
    await d.click(d.q('[data-font-set="onest"]')); assert.deepEqual(roles(), ['onest', 'plain', 'suse']); assert.equal(d.qa('[data-font-set]').length, 5, 'the four sets and the mix, to go back to');
  });
});

test('the build emits the files under hashed names and keeps the list for the script', { skip: !fs.existsSync(path.join(ROOT, 'dist/ui-v2.html')) && 'run npm run build first' }, () => {
  const html = fs.readFileSync(path.join(ROOT, 'dist/ui-v2.html'), 'utf8');
  const links = html.match(/<link rel="font-of-set"[^>]*>/g) || [];
  assert.equal(links.length, 4);
  for (const l of links) assert.ok(fs.existsSync(path.join(ROOT, 'dist', /href="\/(v2-assets\/[a-z0-9-]+-[A-Za-z0-9_-]+\.woff2)"/.exec(l)[1])), l);
});
