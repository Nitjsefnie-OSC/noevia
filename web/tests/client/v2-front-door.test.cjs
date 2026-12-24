'use strict';
// The front door of UI v2 (docs/qa/v2-parity-matrix-2026-11-29.md A3 stale page guard, A4 install and no dark flash, A5 phone/desktop layout,
// A12 seasonal logo and tab icon, A16 settings search). jsdom through Vite SSR (not a real browser: real layout, a real installed app and a real
// first paint are checked in Chrome by scratch-v2-qa/sonnet-g10/).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const ROOT = path.join(__dirname, '..', '..');
const read = (...p) => fs.readFileSync(path.join(ROOT, ...p), 'utf8');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

// ── A4: the page head and what is served with it ────────────────────────────────────────────

test('ui-v2.html is installable: manifest, apple-touch icon, icon, theme colours for light and dark, an app name, all pointing at files that exist', () => {
  const html = read('ui-v2.html');
  assert.match(html, /<link rel="manifest" href="\/manifest\.webmanifest"/);
  assert.match(html, /<link rel="apple-touch-icon" href="\/apple-touch-icon\.png"/);
  assert.match(html, /<link rel="icon" [^>]*favicon\.svg/);
  assert.match(html, /<meta name="theme-color" content="#fff8f9" media="\(prefers-color-scheme: light\)"/);
  assert.match(html, /<meta name="theme-color" content="#000000" media="\(prefers-color-scheme: dark\)"/);
  assert.match(html, /<meta name="application-name" content="noevia"/);
  assert.match(html, /<meta name="apple-mobile-web-app-title" content="noevia"/);
  assert.match(html, /<title>noevia<\/title>/, 'the page is no longer called a preview');
  for (const f of ['manifest.webmanifest', 'apple-touch-icon.png', 'icon.svg', 'icon-192.png', 'icon-512.png', 'icon-maskable-512.png', 'favicon-32.png', 'v2-boot.js', 'layout-mode.js']) assert.ok(fs.existsSync(path.join(ROOT, 'public', f)), `public/${f}`);
  const manifest = JSON.parse(read('public', 'manifest.webmanifest'));
  assert.equal(manifest.start_url, '/');
  assert.equal(manifest.display, 'standalone');
});

test('the before-paint scripts are same-origin files that load before the app, never inline script', () => {
  const html = read('ui-v2.html');
  const scripts = [...html.matchAll(/<script([^>]*)>([\s\S]*?)<\/script>/g)];
  assert.ok(scripts.length >= 3);
  for (const [, attrs, body] of scripts) { assert.match(attrs, /\bsrc="/, 'every script has a src'); assert.equal(body.trim(), '', 'and no inline body (the server\'s content-security policy is not known)'); }
  const order = scripts.map((m) => /src="([^"]+)"/.exec(m[1])[1]);
  assert.ok(order.indexOf('/v2-boot.js') < order.indexOf('/src/v2/main.tsx'));
  assert.ok(order.indexOf('/layout-mode.js') < order.indexOf('/src/v2/main.tsx'));
});

test('review B5: v2 loads the same viewport script classic does (keyboard-aware height, iOS scroll reset) and its shell height follows it', () => {
  const html = read('ui-v2.html');
  assert.match(html, /<script defer src="\/viewport\.js\?v=3"><\/script>/);
  assert.ok(fs.existsSync(path.join(ROOT, 'public', 'viewport.js')));
  const viewportJs = read('public', 'viewport.js');
  assert.match(viewportJs, /--visible-viewport-height/);
  assert.match(viewportJs, /window\.scrollTo\(0, 0\)/);
  const tokens = read('src', 'v2', 'tokens.css');
  assert.match(tokens, /@utility h-dvh-shell \{ height: var\(--visible-viewport-height, 100dvh\); \}/, 'with 100dvh where the script has not run');
  assert.match(tokens, /@utility max-h-sheet \{ max-height: calc\(var\(--visible-viewport-height, 100dvh\) \* 0\.85\); \}/);
});

test('stamp-icons stamps ui-v2.html as well as index.html and writes version.json', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'stamp-v2-'));
  try {
    fs.writeFileSync(path.join(dir, 'ui-v2.html'), read('ui-v2.html'));
    fs.writeFileSync(path.join(dir, 'manifest.webmanifest'), read('public', 'manifest.webmanifest'));
    const env = { ...process.env, STAMP_VERSION: 'v2-test-1' };
    const r = spawnSync(process.execPath, [path.join(ROOT, 'scripts', 'stamp-icons.cjs'), dir], { env, encoding: 'utf8' });
    assert.equal(r.status, 0, r.stderr);
    const html = fs.readFileSync(path.join(dir, 'ui-v2.html'), 'utf8');
    assert.match(html, /\/apple-touch-icon\.png\?v=v2-test-1/);
    assert.match(html, /\/manifest\.webmanifest"/, 'the manifest address itself is not stamped');
    assert.deepEqual(JSON.parse(fs.readFileSync(path.join(dir, 'version.json'), 'utf8')), { version: 'v2-test-1' });
    // Idempotent: a second run changes nothing.
    spawnSync(process.execPath, [path.join(ROOT, 'scripts', 'stamp-icons.cjs'), dir], { env, encoding: 'utf8' });
    assert.equal(fs.readFileSync(path.join(dir, 'ui-v2.html'), 'utf8'), html);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

// v2-boot.js runs before paint: a person's saved theme is on the page before React starts.
function runBoot({ theme, appearance, systemLight = false, brokenStorage = false }) {
  const { JSDOM } = require('jsdom');
  const dom = new JSDOM('<!doctype html><html lang="en" data-theme="dark"><head><meta name="theme-color" content="#faf9f5" media="(prefers-color-scheme: light)"><meta name="theme-color" content="#151515" media="(prefers-color-scheme: dark)"></head><body></body></html>', { runScripts: 'outside-only', url: 'http://localhost/ui-v2.html' });
  const w = dom.window;
  w.matchMedia = (q) => ({ matches: /light/.test(q) ? systemLight : false });
  if (brokenStorage) Object.defineProperty(w, 'localStorage', { get() { throw new Error('denied'); } });
  else { if (theme !== undefined) w.localStorage.setItem('noevia.v2.theme', JSON.stringify(theme)); if (appearance !== undefined) w.localStorage.setItem('noevia.v2.appearance', JSON.stringify(appearance)); }
  w.eval(read('public', 'v2-boot.js'));
  const root = w.document.documentElement;
  return { root, metas: [...w.document.querySelectorAll('meta[name="theme-color"]')].map((m) => m.getAttribute('content')), w };
}

test('before paint: a saved light theme is on the page at once, and the browser chrome colour follows it', () => {
  const light = runBoot({ theme: 'light' });
  assert.equal(light.root.dataset.theme, 'light');
  assert.deepEqual(light.metas, ['#fff8f9', '#fff8f9']);
  const dark = runBoot({ theme: 'dark', appearance: { trueBlack: false }, systemLight: true });
  assert.equal(dark.root.dataset.theme, 'dark', 'a saved choice beats the device');
  assert.deepEqual(dark.metas, ['#180609', '#180609'], 'dark with true black switched off has the theme\'s own dark page');
});

test('before paint: the browser bar has the page colour of the chosen theme, for all ten, as the stylesheet has it', () => {
  const { rootVars } = require('./css-color-eval.cjs');
  for (const preset of ['burgundy', 'cobalt', 'terracotta', 'pine', 'slate', 'violet', 'espresso', 'rose', 'graphite', 'matcha']) for (const theme of ['light', 'dark']) {
    const want = rootVars({ mode: theme, preset })['--bg'];
    assert.deepEqual(runBoot({ theme, appearance: { preset, trueBlack: false } }).metas, [want, want], `${preset} ${theme}`);
  }
  assert.equal(runBoot({ theme: 'light', appearance: { preset: 'gone' } }).metas[0], rootVars({ mode: 'light' })['--bg'], 'a theme nobody knows');
});

test('before paint: with no choice the page opens dark with true black; a saved System follows the device; unreadable storage and junk never throw', () => {
  const fresh = runBoot({ systemLight: true });
  assert.equal(fresh.root.dataset.theme, 'dark', 'owner default: dark, even on a light device');
  assert.equal(fresh.root.dataset.oled, 'on', 'owner default: true black');
  assert.deepEqual(fresh.metas, ['#000000', '#000000']);
  const system = runBoot({ theme: 'system', systemLight: true });
  assert.equal(system.root.dataset.theme, 'light', 'a saved System choice is kept and follows the device');
  assert.equal(system.root.dataset.oled, undefined);
  assert.equal(runBoot({ theme: 'system', systemLight: false }).root.dataset.oled, 'on');
  assert.equal(runBoot({ brokenStorage: true, systemLight: true }).root.dataset.theme, 'dark');
  assert.equal(runBoot({ theme: 'purple', appearance: 'nonsense', systemLight: true }).root.dataset.theme, 'dark');
});

test('before paint: true black (OLED) applies in dark only, overrides custom bg/surface and turns the browser chrome black', () => {
  const on = runBoot({ theme: 'dark', appearance: { trueBlack: true } });
  assert.equal(on.root.dataset.oled, 'on');
  assert.deepEqual(on.metas, ['#000000', '#000000']);
  const light = runBoot({ theme: 'light', appearance: { trueBlack: true } });
  assert.equal(light.root.dataset.oled, undefined, 'light mode ignores true black');
  assert.deepEqual(light.metas, ['#fff8f9', '#fff8f9']);
  const custom = runBoot({ theme: 'dark', appearance: { trueBlack: true, custom: { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' } } });
  assert.equal(custom.root.dataset.oled, 'on');
  assert.equal(custom.root.style.getPropertyValue('--bg'), '', 'the picked background gives way to black');
  assert.equal(custom.root.style.getPropertyValue('--text'), '#eeeeee', 'other picked colours stay');
  assert.equal(runBoot({ theme: 'dark', appearance: { trueBlack: false } }).root.dataset.oled, undefined, 'an explicit off is kept');
  assert.equal(runBoot({ theme: 'dark', appearance: { trueBlack: 'yes' } }).root.dataset.oled, 'on', 'a junk value falls back to the default');
  const legacy = runBoot({ theme: 'dark', appearance: { custom: { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' } } });
  assert.equal(legacy.root.dataset.oled, undefined, 'custom colours saved before the default keep their own background');
  assert.equal(legacy.root.style.getPropertyValue('--bg'), '#202030');
});

test('before paint: a preset, custom colours, fonts and reduced motion are applied the way the app applies them', () => {
  const a = runBoot({ theme: 'dark', appearance: { preset: 'cobalt', fontUi: 'system', radius: 'soft', reduceMotion: true } });
  assert.equal(a.root.dataset.preset, 'cobalt');
  assert.equal(a.root.dataset.fontUi, 'system');
  assert.equal(a.root.dataset.radius, 'soft');
  assert.equal(a.root.dataset.motion, 'reduce');
  assert.equal(runBoot({ appearance: { preset: 'burgundy' } }).root.dataset.preset, undefined, 'the default preset is the absence of one');
  assert.equal(runBoot({ appearance: { preset: '"><script>' } }).root.dataset.preset, undefined, 'a value that is not a plain id is ignored');
  const c = runBoot({ theme: 'dark', appearance: { custom: { bg: '#f5f0e8', surface: '#ffffff', text: '#222222', accent: '#aa3344' } } });
  assert.equal(c.root.dataset.theme, 'light', 'custom colours choose light or dark from the background');
  assert.equal(c.root.dataset.custom, 'on');
  assert.equal(c.root.style.getPropertyValue('--bg'), '#f5f0e8');
  assert.deepEqual(c.metas, ['#f5f0e8', '#f5f0e8']);
});

// ── A3: the stale page guard ────────────────────────────────────────────────────────────────

test('stale guard decision: reload only when the server reports a different build, once per exact mismatch, keeping the address', async () => {
  const m = await server.ssrLoadModule('/src/shared/stale-shell-guard.ts');
  const base = { build: '1.0+aaa', already: null, href: 'https://noevia.example/ui-v2.html#/chat/c9' };
  assert.equal(m.shellReloadTarget({ ...base, serverVersion: '1.0+aaa' }), null, 'same build: nothing');
  assert.equal(m.shellReloadTarget({ ...base, serverVersion: undefined }), null, 'no version reported: nothing');
  assert.equal(m.shellReloadTarget({ ...base, serverVersion: '' }), null);
  assert.equal(m.shellReloadTarget({ ...base, serverVersion: 42 }), null);
  assert.equal(m.shellReloadTarget({ ...base, build: '', serverVersion: '2.0' }), null, 'a build with no stamp (a dev server) never reloads');
  const hit = m.shellReloadTarget({ ...base, serverVersion: '2.0+bbb' });
  assert.equal(hit.guard, '1.0+aaa->2.0+bbb');
  assert.match(hit.url, /^https:\/\/noevia\.example\/ui-v2\.html\?_shell=2\.0%2Bbbb#\/chat\/c9$/, 'the chat the person was in survives the reload');
  assert.equal(m.shellReloadTarget({ ...base, serverVersion: '2.0+bbb', already: '1.0+aaa->2.0+bbb' }), null, 'the same mismatch already tried: no loop');
  assert.ok(m.shellReloadTarget({ ...base, serverVersion: '3.0', already: '1.0+aaa->2.0+bbb' }), 'a newer deploy reloads again');
});

test('stale guard: v2 passes the address it was opened with, so a one-time ?invite= taken off the visible address is not lost by the reload', async () => {
  const m = await server.ssrLoadModule('/src/shared/stale-shell-guard.ts');
  const hit = m.shellReloadTarget({ build: 'a', serverVersion: 'b', already: null, href: 'https://noevia.example/ui-v2.html?invite=tok123#/chat' });
  assert.match(hit.url, /\?invite=tok123&_shell=b#\/chat$/);
  const main = read('src', 'v2', 'main.tsx');
  assert.match(main, /const openedWith = window\.location\.href;/);
  assert.match(main, /checkStaleShell\(\{ href: openedWith \}\)/);
  assert.ok(main.indexOf('checkStaleShell') < main.indexOf('createRoot('), 'it starts before the page renders');
  assert.match(main, /startSeason\(\)/);
});

// ── A5: phone / desktop layout ──────────────────────────────────────────────────────────────

test('layout choice: with layout-mode.js it goes through that script; without it the choice is still saved under the Noevia key', async () => {
  await withDom(server, {}, async (d) => {
    const m = await d.ssr('/src/v2/lib/layout-mode.ts');
    assert.equal(m.readLayoutMode(), 'auto');
    assert.equal(m.currentDevice(), 'desktop');
    const seen = [];
    d.w.addEventListener('noevia-layout-change', (e) => seen.push(e.detail.mode));
    m.setLayoutMode('mobile');
    assert.equal(d.w.localStorage.getItem('noevia-layout-mode'), 'mobile', 'the Noevia key');
    assert.equal(m.readLayoutMode(), 'mobile');
    assert.deepEqual(seen, ['mobile']);
    m.setLayoutMode('banana');
    assert.equal(m.readLayoutMode(), 'auto', 'an unknown value is Automatic');
    const calls = [];
    d.w.noeviaLayout = { get: () => 'desktop', device: () => 'mobile', set: (v) => { calls.push(v); return v; } };
    assert.equal(m.readLayoutMode(), 'desktop');
    assert.equal(m.currentDevice(), 'mobile');
    m.setLayoutMode('auto');
    assert.deepEqual(calls, ['auto'], 'the script owns the saving and the viewport');
    assert.equal(m.phonePreview('mobile', 'desktop'), true);
    assert.equal(m.phonePreview('mobile', 'mobile'), false, 'on a phone the viewport itself changes');
    assert.equal(m.phonePreview('auto', 'desktop'), false);
  });
});

test('a layout choice saved under the old key still loads, ends up under the Noevia key, and the old key is removed (no layout-mode.js)', async () => {
  await withDom(server, {}, async (d) => {
    d.w.localStorage.setItem('cowork-layout-mode', 'desktop');
    const m = await d.ssr('/src/v2/lib/layout-mode.ts');
    assert.equal(m.readLayoutMode(), 'desktop', 'the old saved value loads');
    assert.equal(d.w.localStorage.getItem('noevia-layout-mode'), 'desktop', 'moved under the new key');
    assert.equal(d.w.localStorage.getItem('cowork-layout-mode'), null, 'the old key is gone');
    assert.equal(m.readLayoutMode(), 'desktop', 'and reads the same next time');
    // A newer choice under the new key wins over a stale old one, and the old one is still cleaned up.
    d.w.localStorage.setItem('noevia-layout-mode', 'mobile');
    d.w.localStorage.setItem('cowork-layout-mode', 'desktop');
    assert.equal(m.readLayoutMode(), 'mobile');
    assert.equal(d.w.localStorage.getItem('cowork-layout-mode'), null);
    // An unreadable old value is dropped, not moved.
    d.w.localStorage.removeItem('noevia-layout-mode');
    d.w.localStorage.setItem('cowork-layout-mode', 'banana');
    assert.equal(m.readLayoutMode(), 'auto');
    assert.equal(d.w.localStorage.getItem('noevia-layout-mode'), null);
    assert.equal(d.w.localStorage.getItem('cowork-layout-mode'), null);
  });
});

test('#173 review: when the browser refuses the move (storage full), the old key stays and the old choice still loads, now and on the next load', async () => {
  await withDom(server, {}, async (d) => {
    d.w.localStorage.setItem('cowork-layout-mode', 'desktop');
    const proto = Object.getPrototypeOf(d.w.localStorage);
    const realSet = proto.setItem;
    proto.setItem = function setItem(k, v) { if (k === 'noevia-layout-mode') throw new d.w.DOMException('full', 'QuotaExceededError'); return realSet.call(this, k, v); };
    try {
      const m = await d.ssr('/src/v2/lib/layout-mode.ts');
      assert.equal(m.readLayoutMode(), 'desktop', 'the old value still loads');
      assert.equal(d.w.localStorage.getItem('cowork-layout-mode'), 'desktop', 'the old key is kept, since nothing replaced it');
      assert.equal(d.w.localStorage.getItem('noevia-layout-mode'), null);
      assert.equal(m.readLayoutMode(), 'desktop', 'and the next read (the next load) still finds it');
    } finally { proto.setItem = realSet; }
    const m = await d.ssr('/src/v2/lib/layout-mode.ts');
    assert.equal(m.readLayoutMode(), 'desktop', 'once the write works, the move completes');
    assert.equal(d.w.localStorage.getItem('noevia-layout-mode'), 'desktop');
    assert.equal(d.w.localStorage.getItem('cowork-layout-mode'), null);
  });
});

test('public/layout-mode.js moves a choice saved under the old key to the Noevia key before the first paint', () => {
  const vm = require('node:vm');
  const run = (stored, { full = false } = {}) => {
    const store = new Map(Object.entries(stored));
    const attrs = {};
    const localStorage = { getItem: (k) => (store.has(k) ? store.get(k) : null), setItem: (k, v) => { if (full) throw new Error('QuotaExceededError'); store.set(k, String(v)); }, removeItem: (k) => store.delete(k) };
    const window = { dispatchEvent() {}, matchMedia: () => ({ matches: false }) };
    const document = { documentElement: { setAttribute: (k, v) => { attrs[k] = v; }, getAttribute: (k) => attrs[k] ?? null }, querySelector: () => null };
    vm.runInNewContext(read('public', 'layout-mode.js'), { window, document, localStorage, navigator: { userAgent: 'Mozilla/5.0 (X11; Linux x86_64)', maxTouchPoints: 0 }, screen: { width: 1920, height: 1080 }, CustomEvent: class { constructor(type, init) { this.type = type; this.detail = init && init.detail; } } });
    return { store, attrs, api: window.noeviaLayout };
  };
  const old = run({ 'cowork-layout-mode': 'mobile' });
  assert.equal(old.api.get(), 'mobile', 'the old saved value loads');
  assert.equal(old.attrs['data-layout-mode'], 'mobile');
  assert.equal(old.store.get('noevia-layout-mode'), 'mobile', 'moved under the new key');
  assert.equal(old.store.has('cowork-layout-mode'), false, 'the old key is removed');
  const both = run({ 'noevia-layout-mode': 'desktop', 'cowork-layout-mode': 'mobile' });
  assert.equal(both.api.get(), 'desktop', 'the new key wins');
  assert.equal(both.store.has('cowork-layout-mode'), false);
  const fresh = run({});
  assert.equal(fresh.api.get(), 'auto');
  fresh.api.set('desktop');
  assert.equal(fresh.store.get('noevia-layout-mode'), 'desktop', 'a new choice is written under the Noevia key');
  assert.equal(fresh.store.has('cowork-layout-mode'), false);
  // #173 review: a refused write keeps the old key and still loads its value.
  const full = run({ 'cowork-layout-mode': 'mobile' }, { full: true });
  assert.equal(full.api.get(), 'mobile', 'the old value still loads');
  assert.equal(full.attrs['data-layout-mode'], 'mobile');
  assert.equal(full.store.get('cowork-layout-mode'), 'mobile', 'the old key is kept');
  assert.equal(full.store.has('noevia-layout-mode'), false);
});

test('a computer showing the phone layout counts as a phone for the shell, and switches back live', async () => {
  await withDom(server, {}, async (d) => {
    const { useIsMobile, useIsTablet } = await d.ssr('/src/v2/lib/use-mobile.ts');
    const m = await d.ssr('/src/v2/lib/layout-mode.ts');
    const Probe = () => d.React.createElement('p', { id: 'probe' }, `${useIsMobile()}|${useIsTablet()}`);
    await d.mount(d.React.createElement(Probe));
    assert.equal(d.q('#probe').textContent, 'false|false');
    await d.act(async () => { m.setLayoutMode('mobile'); });
    assert.equal(d.q('#probe').textContent, 'true|false', 'phone chrome on a computer');
    await d.act(async () => { m.setLayoutMode('desktop'); });
    assert.equal(d.q('#probe').textContent, 'false|false');
  });
});

test('Settings > Layout offers Automatic, Phone layout and Desktop layout, says what it does here, and saves the choice', async () => {
  await withDom(server, { hash: '#/settings/layout',}, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(Host));
    await d.settle();
    const group = d.q('[role="radiogroup"][aria-label="Screen layout"]');
    assert.ok(group);
    assert.deepEqual([...group.querySelectorAll('[role="radio"]')].map((b) => b.textContent), ['Automatic', 'Phone layout', 'Desktop layout']);
    assert.match(d.text(), /Phone layout previews the compact screen on this computer/);
    assert.equal(group.querySelector('[aria-checked="true"]').textContent, 'Automatic');
    await d.click([...group.querySelectorAll('[role="radio"]')].find((b) => b.textContent === 'Phone layout'));
    assert.equal(d.w.localStorage.getItem('noevia-layout-mode'), 'mobile');
    assert.equal(d.q('[role="radiogroup"][aria-label="Screen layout"] [aria-checked="true"]').textContent, 'Phone layout');
    // The page header (shared by every surface) reads the model queue and the Engine pill reads the engine state, and the sidebar reads what each group is set to; the choice itself sends nothing.
    assert.deepEqual(d.requests.filter((r) => r.method !== 'GET').map((r) => r.method + ' ' + r.url), [], 'a per-browser choice sends nothing to the server');
  });
});

test('Settings > Appearance: the True black (OLED) switch saves per browser and turns the dark page black; light mode ignores it', async () => {
  await withDom(server, { hash: '#/settings/appearance',}, async (d) => {
    d.w.localStorage.setItem('noevia.v2.theme', JSON.stringify('dark'));
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(Host));
    await d.settle();
    const sw = () => d.q('[data-testid="settings-true-black"]');
    assert.ok(sw(), 'the switch is on the Appearance page');
    assert.equal(sw().getAttribute('aria-label'), 'True black (OLED)');
    assert.equal(sw().getAttribute('aria-checked'), 'true', 'true black is on by default');
    assert.equal(d.w.document.documentElement.dataset.oled, 'on');
    await d.click(sw());
    await d.settle();
    assert.equal(sw().getAttribute('aria-checked'), 'false');
    assert.equal(JSON.parse(d.w.localStorage.getItem('noevia.v2.appearance')).trueBlack, false, 'switching it off is saved');
    assert.equal(d.w.document.documentElement.dataset.oled, undefined, 'the dark page returns to the near-black ladder');
    await d.click(sw());
    await d.settle();
    assert.equal(d.w.document.documentElement.dataset.oled, 'on', 'and back to black');
    const sent = d.requests.filter((r) => r.method !== 'GET'); // reading the engine state and the groups' values is not sending
    assert.equal(sent.length, 0, `a per-browser choice sends nothing to the server (${JSON.stringify(sent.map((r) => r.method + ' ' + r.url))})`);
  });
});

// ── A12: seasonal logo and tab icon ─────────────────────────────────────────────────────────

test('the season: classic\'s calendar and hemisphere rules drive the spark colour and the tab icon, and a custom accent is left alone', async () => {
  const s = await server.ssrLoadModule('/src/v2/lib/season.ts');
  const { PALETTE_COLOURS } = await server.ssrLoadModule('/src/shared/logo-calendar.ts');
  assert.equal(s.sparkColour('summer', 'dark'), PALETTE_COLOURS.summer.mid);
  assert.equal(s.sparkColour('summer', 'light'), PALETTE_COLOURS.summer.dark, 'the darker shade on a light page');
  assert.equal(s.sparkColour('default', 'dark'), null);
  const template = read('src', 'v2', 'assets', 'favicon.svg');
  const autumn = s.seasonalFavicon(template, 'autumn');
  assert.ok(autumn.includes(PALETTE_COLOURS.autumn.dark) && autumn.includes(PALETTE_COLOURS.autumn.mid));
  assert.ok(!/#8a2a3b|#d97a8b/i.test(autumn), 'both theme accents are swapped');
  assert.ok(autumn.includes('#1f1e1b'), 'the vaults keep their own ink colour');
  assert.equal(s.seasonalFavicon(template, 'default'), template);
  await withDom(server, { hash: '#/settings/appearance',}, async (d) => {
    const doc = d.w.document;
    doc.head.innerHTML = '<link rel="icon" href="/favicon.svg" type="image/svg+xml">';
    const s2 = await d.ssr('/src/v2/lib/season.ts');
    const july = new Date(2026, 6, 15);
    assert.equal(s2.refreshSeason(july, doc, 'north'), 'summer');
    assert.equal(doc.documentElement.dataset.logoPalette, 'summer');
    assert.equal(doc.documentElement.style.getPropertyValue('--logo-spark'), PALETTE_COLOURS.summer.mid, 'a dark page');
    assert.match(decodeURIComponent(doc.querySelector('link[rel="icon"]').href), new RegExp(PALETTE_COLOURS.summer.dark.replace('#', '#')));
    doc.documentElement.dataset.theme = 'light';
    assert.equal(s2.refreshSeason(july, doc, 'south'), 'winter', 'July is winter in the southern hemisphere');
    assert.equal(doc.documentElement.style.getPropertyValue('--logo-spark'), PALETTE_COLOURS.winter.dark, 'and the light page takes the darker shade');
    doc.documentElement.dataset.custom = 'on';
    s2.refreshSeason(july, doc, 'north');
    assert.equal(doc.documentElement.style.getPropertyValue('--logo-spark'), '', 'the person\'s own accent wins');
  });
  const mark = read('src', 'v2', 'components', 'NoeviaMark.tsx');
  assert.match(mark, /'fill-spark'/);
  assert.match(read('src', 'v2', 'tokens.css'), /@utility fill-spark \{ fill: var\(--logo-spark, var\(--accent\)\); \}/);
});

// ── A16: settings search ────────────────────────────────────────────────────────────────────

const PAGES = ['Appearance', 'Layout', 'Account', 'Devices', 'Assistant', 'Memory', 'Integrations', 'Privacy', 'Your data', 'Engine', 'Members', 'Backups', 'Web address'];

test('search by task word: a name or a task word matches, and a word match says which word', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  assert.equal(m.searchSettings(PAGES, '').length, PAGES.length);
  assert.equal(m.searchSettings(PAGES, '   ').length, PAGES.length);
  assert.deepEqual(m.searchSettings(PAGES, 'memory').map((x) => x.id), ['Memory', 'Engine'], 'by name first, and the Engine page keeps its memory budget');
  assert.deepEqual(m.searchSettings(PAGES, 'MEMORY')[0], { id: 'Memory', via: null }, 'case ignored; a name match needs no hint');
  const exp = m.searchSettings(PAGES, 'export');
  assert.deepEqual(exp, [{ id: 'Your data', via: 'export' }]);
  assert.ok(m.searchSettings(PAGES, 'backup').some((x) => x.id === 'Backups'));
  assert.ok(m.searchSettings(PAGES, 'password').some((x) => x.id === 'Account'));
  assert.ok(m.searchSettings(PAGES, 'password').some((x) => x.id === 'Devices'), 'app passwords too');
  assert.ok(m.searchSettings(PAGES, 'forget').some((x) => x.id === 'Memory'));
  assert.ok(m.searchSettings(PAGES, 'dark').some((x) => x.id === 'Appearance'));
  assert.ok(m.searchSettings(PAGES, 'phone').some((x) => x.id === 'Layout'), 'the screen layout choice is findable');
  assert.deepEqual(m.searchSettings(PAGES, 'zzzz'), []);
  assert.deepEqual(m.searchSettings(['Account'], 'google drive'), [], 'a page not offered is never found');
  assert.ok(m.searchSettings(PAGES, 'google drive').some((x) => x.id === 'Integrations'), 'text that spans two words matches the phrase');
  for (const id of PAGES) assert.ok(m.SETTINGS_KEYWORDS[id], `${id} has task words`);
});

async function openDialog(d, over = {}) {
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {}, ...over });
  await d.mount(d.React.createElement(Host));
  await d.settle();
}
const navButtons = (d) => d.qa('nav[aria-label="Settings pages"] button').map((b) => b.textContent.trim());

test('the Settings dialog search narrows the page list by task word, shows why, selects the first match with Enter, and clears', async () => {
  await withDom(server, { role: 'admin', handler: () => undefined }, async (d) => {
    await openDialog(d);
    assert.equal(d.qa('[data-settings-group-btn]').length, 6, 'at rest: the six groups');
    const box = d.q('[data-settings-search]');
    await d.setValue(box, 'export');
    const hits = d.qa('[data-settings-page-btn]').map((b) => b.getAttribute('data-settings-page-btn'));
    assert.ok(hits.includes('your-data'), hits.join(','));
    assert.ok(hits.length < 4, `narrowed: ${hits.join(',')}`);
    assert.match(d.q('[data-settings-page-btn="your-data"]').textContent, /export/);
    await d.setValue(d.q('[data-settings-search]'), 'sign out');
    await d.act(async () => { d.q('[data-settings-search]').dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
    await d.settle();
    assert.equal(d.q('nav[aria-label="Settings pages"] [aria-current="page"]').getAttribute('data-settings-page-btn'), 'account', 'Enter opens the first match');
    await d.setValue(d.q('[data-settings-search]'), 'zzzz');
    assert.match(d.q('[data-testid="settings-no-match"][role="status"]').textContent, /No page matches that/);
    assert.equal(d.qa('[role="status"]').length, 1, 'exactly one status region announces the no-match state');
    await d.click(d.byText('[data-testid="settings-no-match"] button', 'Clear search'));
    assert.equal(d.qa('[data-settings-group-btn]').length, 6, 'the six groups are back');
  });
});

test('a member searches only the pages offered to a member: an administrator page is never found', async () => {
  await withDom(server, { role: 'member', handler: () => undefined }, async (d) => {
    await openDialog(d);
    const box = d.q('[data-settings-search]');
    await d.setValue(box, 'invite');
    assert.match(d.q('[data-testid="settings-no-match"][role="status"]').textContent, /No page matches that/);
    await d.setValue(d.q('[data-settings-search]'), 'backup');
    assert.deepEqual(d.qa('[data-settings-page-btn]'), [], 'Backups is an administrator page; no other page has that word for a member');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/admin/')).length, 0);
  });
});
