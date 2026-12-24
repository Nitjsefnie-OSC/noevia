'use strict';
// The logo's styles (Appearance > Logo): every style has every file, the choice reaches the page, the tab, the home-screen icon, the manifest and the
// notices, before the first paint too, and a reset puts the default back. What a browser really draws is checked in qa/v2-logo-styles.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { JSDOM } = require('jsdom');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const ROOT = path.join(__dirname, '..', '..');
const read = (...p) => fs.readFileSync(path.join(ROOT, ...p), 'utf8');
const PUBLIC = path.join(ROOT, 'public', 'v2-assets', 'logo');
let server, STYLES;
test.before(async () => { server = await startServer(); ({ LOGO_STYLES: STYLES } = await server.ssrLoadModule('/src/v2/lib/logo-style.ts')); });
test.after(async () => { await server.close(); });

const svg = (text, name) => {
  const root = new JSDOM(text, { contentType: 'image/svg+xml' }).window.document.documentElement;
  assert.equal(root.localName, 'svg', `${name} is an SVG`);
  const [, , w, h] = root.getAttribute('viewBox').split(/\s+/).map(Number);
  assert.equal(w, h, `${name} is square`);
  assert.ok(!/<text|<image|<script|(?:href|src)=|https?:(?!\/\/www\.w3\.org)/.test(text), `${name} brings everything itself`);
  return root;
};
/** Width, height and colour type of a PNG (2 = no transparency). */
const png = (file) => { const b = fs.readFileSync(file); assert.equal(b.toString('latin1', 1, 4), 'PNG'); return [b.readUInt32BE(16), b.readUInt32BE(20), b[25]]; };

test('every style has all its drawings, see-through also in the gaps', () => {
  assert.deepEqual(fs.readdirSync(path.join(ROOT, 'src/v2/assets/logo')).filter((f) => !f.endsWith('.md')).sort(), [...STYLES].sort());
  for (const style of STYLES) for (const size of ['16', '24', '32', '48', 'large']) for (const mode of ['dark', 'light']) {
    const name = `${style}/${size}-${mode}.svg`;
    const root = svg(read('src/v2/assets/logo', name), name);
    root.querySelectorAll('mask, clipPath, linearGradient, radialGradient').forEach((el) => el.remove());
    const painted = [root, ...root.querySelectorAll('*')].flatMap((el) => [el.getAttribute('fill'), el.getAttribute('stroke')]).filter(Boolean).map((c) => c.toUpperCase());
    for (const page of ['#000', '#000000', '#FFF', '#FFFFFF', '#FBFAF8', '#FAF8F5', '#FAF9F5']) assert.ok(!painted.includes(page), `${name} paints ${page}: a gap must be see-through`);
  }
});

test('every style has its tab icon, its home-screen icons in the promised sizes, and a manifest that differs only in the folder', () => {
  const same = new Set();
  for (const style of STYLES) {
    const dir = path.join(PUBLIC, style);
    const tab = fs.readFileSync(path.join(dir, 'tab.svg'), 'utf8');
    assert.equal(svg(tab, 'tab.svg').getAttribute('aria-label'), 'noevia');
    assert.match(tab, /prefers-color-scheme:\s*dark/, 'the tab icon follows the device');
    for (const f of ['icon.svg']) svg(fs.readFileSync(path.join(dir, f), 'utf8'), `${style}/${f}`);
    assert.deepEqual(png(path.join(dir, 'tab-32.png')).slice(0, 2), [32, 32]);
    const text = fs.readFileSync(path.join(dir, 'manifest.webmanifest'), 'utf8');
    same.add(text.replaceAll(`/logo/${style}/`, '/logo/*/'));
    const manifest = JSON.parse(text);
    assert.equal(manifest.start_url, '/');
    assert.equal(manifest.display, 'standalone');
    assert.ok(manifest.icons.some((i) => i.purpose === 'maskable'));
    for (const icon of manifest.icons) {
      const file = path.join(ROOT, 'public', icon.src);
      assert.ok(icon.src.startsWith(`/v2-assets/logo/${style}/`) && fs.existsSync(file), icon.src);
      if (icon.type === 'image/png') assert.deepEqual(png(file), [...icon.sizes.split('x').map(Number), 2], `${icon.src}: ${icon.sizes}, nothing see-through`);
    }
  }
  assert.equal(same.size, 1, 'the manifests say the same');
});

test('the stylesheet has every style in light and dark and picks the drawing by the size it is shown at', () => {
  const css = read('src/v2/components/noevia-mark.css');
  for (const style of STYLES) for (const size of ['16', '24', '32', '48', 'large']) for (const mode of ['dark', 'light'])
    assert.ok(css.includes(`--logo-${size}: url("../assets/logo/${style}/${size}-${mode}.svg")`), `${style} ${size} ${mode}`);
  assert.deepEqual([...css.matchAll(/@container nv-logo \(min-width: (\d+)px\)[^\n]*var\(--logo-(\w+)\)/g)].map((m) => m.slice(1)), [['20', '24'], ['28', '32'], ['40', '48'], ['90', 'large']]);
  assert.doesNotMatch(css.slice(0, css.indexOf('.logo-choice')), /shadow|filter|glow/i, 'no light through the logo');
});

test('NoeviaMark is hidden from screen readers unless it has a name, and can show one certain style', async () => {
  const React = require('react');
  const { renderToStaticMarkup } = require('react-dom/server');
  const { NoeviaMark } = await server.ssrLoadModule('/src/v2/components/NoeviaMark.tsx');
  const plain = renderToStaticMarkup(React.createElement(NoeviaMark, { className: 'size-9' }));
  assert.match(plain, /aria-hidden="true"/); assert.match(plain, /class="nv-logo[^"]*size-9/); assert.doesNotMatch(plain, /role=|data-logo/);
  const named = renderToStaticMarkup(React.createElement(NoeviaMark, { title: 'noevia', look: 'phases' }));
  assert.match(named, /role="img"/); assert.match(named, /aria-label="noevia"/); assert.match(named, /data-logo="phases"/); assert.doesNotMatch(named, /aria-hidden/);
});

/** The page's head as it is served, with v2-boot.js run in it. */
function booted(saved) {
  const dom = new JSDOM(read('ui-v2.html').replace(/<script[\s\S]*?<\/script>/g, ''), { url: 'http://localhost/', runScripts: 'outside-only' });
  if (saved !== undefined) dom.window.localStorage.setItem('noevia.v2.logo', saved);
  vm.runInContext(read('public/v2-boot.js'), dom.getInternalVMContext());
  return dom.window.document;
}
const folders = (doc) => [...doc.querySelectorAll('link[rel="icon"], link[rel="apple-touch-icon"], link[rel="manifest"]')].map((l) => /\/v2-assets\/logo\/([a-z]+)\//.exec(l.getAttribute('href'))?.[1]);

test('before the first paint the page, the tab, the home-screen icon and the manifest already have the saved style; nonsense gives the default', () => {
  for (const [saved, style] of [[undefined, 'planet'], ['"planet"', 'planet'], ['"phases"', 'phases'], ['"../x"', 'planet'], ['{broken', 'planet']]) {
    const doc = booted(saved);
    assert.equal(doc.documentElement.dataset.logo, style, String(saved));
    assert.deepEqual(folders(doc), [style, style, style, style], String(saved));
    for (const l of doc.querySelectorAll('link[href*="/logo/"]')) assert.ok(fs.existsSync(path.join(ROOT, 'public', l.getAttribute('href'))), l.getAttribute('href'));
  }
});

test('v2-boot.js knows every style', () => {
  for (const style of STYLES) assert.equal(booted(JSON.stringify(style)).documentElement.dataset.logo, style);
});

test('choosing a logo changes the page and its icons at once, keeps the version on the address, is remembered, and a reset takes it back', async () => {
  await withDom(server, { hash: '#/settings/appearance' }, async (d) => {
    const doc = d.w.document;
    doc.head.innerHTML = ['tab.svg', 'icon-180.png', 'manifest.webmanifest'].map((f, i) => `<link rel="${['icon', 'apple-touch-icon', 'manifest'][i]}" href="/v2-assets/logo/planet/${f}?v=7">`).join('');
    const { LogoPicker } = await d.ssr('/src/v2/shell/LogoPicker.tsx');
    const { applyLogo } = await d.ssr('/src/v2/lib/logo-style.ts');
    const { clearUiPrefs } = await d.ssr('/src/v2/shell/layout-model.ts');
    await d.mount(d.React.createElement(LogoPicker));
    const pressed = () => [...doc.querySelectorAll('[data-logo-choice]')].filter((b) => b.getAttribute('aria-pressed') === 'true').map((b) => b.dataset.logoChoice);
    assert.deepEqual(pressed(), ['planet']);
    assert.deepEqual([...doc.querySelectorAll('[data-logo-choice]')].map((b) => b.getAttribute('aria-label')), ['Planet', 'Two phases']);
    await d.click(doc.querySelector('[data-logo-choice="phases"]'));
    assert.deepEqual(pressed(), ['phases']);
    assert.equal(doc.documentElement.dataset.logo, 'phases');
    assert.deepEqual([...doc.querySelectorAll('link')].map((l) => l.getAttribute('href')), ['tab.svg', 'icon-180.png', 'manifest.webmanifest'].map((f) => `/v2-assets/logo/phases/${f}?v=7`));
    assert.equal(d.w.localStorage.getItem('noevia.v2.logo'), '"phases"');
    clearUiPrefs(d.w.localStorage);
    applyLogo();
    await d.settle(20);
    assert.deepEqual(pressed(), ['planet'], 'the reset shows in the open choice too');
    assert.deepEqual(folders(doc), ['planet', 'planet', 'planet']);
  });
});

test('"Restore defaults" applies the default logo after it cleared the saved one', () => {
  assert.match(read('src/v2/shell/AppShell.tsx'), /clearUiPrefs\(safeLocal\);\s*applyLogo\(\);/);
});
