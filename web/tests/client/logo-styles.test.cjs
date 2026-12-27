'use strict';
// The planet logo: every file is there and follows the drawing rules, its colours follow the theme (in the page and tab icon), an old saved "phases"
// choice is ignored and removed while the planet shows everywhere (before the first paint too, app, sign-in page, tab icon, manifest), and nothing of
// the second logo is left in src or public. What a browser really draws is checked in qa/v2-logo-styles.cjs.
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
const STYLE = 'planet';
let server;
test.before(async () => { server = await startServer(); });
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

test('only the planet folder exists, with all its drawings in the page\'s two colours only, see-through also in the gaps', async () => {
  const { LOGO_SIZES } = await server.ssrLoadModule('/src/v2/lib/logo-style.ts');
  assert.deepEqual(fs.readdirSync(path.join(ROOT, 'src/v2/assets/logo')).filter((f) => !f.endsWith('.md')).sort(), [STYLE]);
  assert.deepEqual(fs.readdirSync(PUBLIC).sort(), [STYLE]);
  for (const [size] of LOGO_SIZES) {
    const name = `${STYLE}/${size}.svg`;
    const root = svg(read('src/v2/assets/logo', name), name);
    assert.ok(!root.querySelector('[id]'), `${name}: an id would be on the page once for every logo`);
    for (const el of root.querySelectorAll('path, circle, ellipse, rect')) {
      const from = (what) => el.closest(`[${what}]`)?.getAttribute(what);
      const paint = [from('fill'), from('stroke')].filter((c) => c && c !== 'none');
      assert.ok(paint.length && from('fill'), `${name}: a shape without a colour of its own is painted black`);
      for (const c of paint) { assert.match(c, /var\(--logo-(body|ring)/, `${name}: ${c}`); assert.doesNotMatch(c.replace(/var\(--logo-(body|ring),\s*#\w+\)/g, ''), /#|rgb/, `${name}: a fixed colour, ${c}`); }
    }
    for (const part of ['body', 'ring']) assert.ok(root.outerHTML.includes(`--logo-${part}`), `${name} has a ${part}`);
  }
});

test('the planet\'s ring has the same tilt and the same axis ratio in every file', () => {
  const files = [...fs.readdirSync(path.join(ROOT, 'src/v2/assets/logo/planet')).map((f) => path.join(ROOT, 'src/v2/assets/logo/planet', f)), path.join(PUBLIC, 'planet/icon.svg'), path.join(PUBLIC, 'planet/tab.svg')];
  assert.equal(files.length, 6);
  for (const file of files) {
    // Arcs of an ellipse: the ring. A grain or the body would be a circle.
    const rings = [...fs.readFileSync(file, 'utf8').matchAll(/A([\d.]+) ([\d.]+) (-?[\d.]+)/g)].map((m) => m.slice(1).map(Number)).filter(([x, y]) => x !== y);
    assert.ok(rings.length > 0, `${file} has a ring`);
    for (const [x, y, tilt] of rings) { assert.equal(tilt, -20, `${file}: tilt`); assert.ok(Math.abs(y / x - 0.27) < 0.001, `${file}: axis ratio ${y / x}`); }
  }
});

test('the planet has its tab icon, its home-screen icons in the promised sizes, and its manifest', () => {
  const dir = path.join(PUBLIC, STYLE);
  const tab = fs.readFileSync(path.join(dir, 'tab.svg'), 'utf8');
  assert.equal(svg(tab, 'tab.svg').getAttribute('aria-label'), 'noevia');
  assert.match(tab, /prefers-color-scheme:\s*dark/, 'the tab icon follows the device');
  svg(fs.readFileSync(path.join(dir, 'icon.svg'), 'utf8'), `${STYLE}/icon.svg`);
  assert.deepEqual(png(path.join(dir, 'tab-32.png')).slice(0, 2), [32, 32]);
  const manifest = JSON.parse(fs.readFileSync(path.join(dir, 'manifest.webmanifest'), 'utf8'));
  assert.equal(manifest.start_url, '/');
  assert.equal(manifest.id, undefined);
  assert.equal(manifest.scope, undefined);
  assert.equal(manifest.display, 'standalone');
  assert.ok(manifest.icons.some((i) => i.purpose === 'maskable'));
  for (const icon of manifest.icons) {
    const file = path.join(ROOT, 'public', icon.src);
    assert.ok(icon.src.startsWith(`/v2-assets/logo/${STYLE}/`) && fs.existsSync(file), icon.src);
    if (icon.type === 'image/png') assert.deepEqual(png(file), [...icon.sizes.split('x').map(Number), 2], `${icon.src}: ${icon.sizes}, nothing see-through`);
  }
});

test('the drawing is the one for the size it is shown at', async () => {
  const { logoDrawing } = await server.ssrLoadModule('/src/v2/lib/logo-style.ts');
  for (const [width, size] of [[14, '16'], [19, '16'], [20, '24'], [27, '24'], [28, '32'], [36, '32'], [40, '48'], [96, '48']])
    assert.equal(logoDrawing(width), read('src/v2/assets/logo', STYLE, `${size}.svg`), `${STYLE} at ${width} px`);
  assert.doesNotMatch(read('src/v2/components/noevia-mark.css'), /shadow|filter|glow|logo-choice/i, 'no light through the logo, no picker styles');
});

test('a ring too weak on the page gets the nearest tone of the same colour, and one that is strong enough stays', async () => {
  const { visibleTone } = await server.ssrLoadModule('/src/v2/lib/logo-style.ts');
  const { contrast, parseHex, rgbToOklab } = await server.ssrLoadModule('/src/v2/shell/theme.ts');
  const hue = (hex) => { const [, a, b] = rgbToOklab(parseHex(hex)); return Math.atan2(b, a); };
  assert.equal(visibleTone('#d97a8b', ['#000000', '#1c1c1c']), '#d97a8b', 'untouched');
  for (const [accent, ...grounds] of [['#3b3fa8', '#10141c', '#1a1f29'], ['#203040', '#101820', '#182430'], ['#ffe9a0', '#fffdf5', '#f4f0e4'], ['#707070', '#808080']]) {
    const tone = visibleTone(accent, grounds);
    const least = Math.min(...grounds.map((g) => contrast(tone, g)));
    assert.ok(least >= 3 && least < 3.3, `${accent}: ${tone} is ${least.toFixed(2)}:1, no further than it must`);
    if (accent !== '#707070') assert.ok(Math.abs(hue(tone) - hue(accent)) < 0.25, `${accent}: ${tone} is still the same colour`);
  }
});

test('the ring in the ten themes: the accent, or a tone of its own, 3:1 on the page and well away from the body', async () => {
  const { PRESETS, contrast } = await server.ssrLoadModule('/src/v2/shell/theme.ts');
  const css = read('src/v2/tokens.css');
  const tokens = (sel) => Object.assign({}, ...[...css.matchAll(/^([^\n{}]*)\{([^}]*)\}/gm)].filter((m) => m[1].split(',').some((x) => x.trim() === sel)).map((m) => Object.fromEntries([...m[2].matchAll(/(--[\w-]+):\s*(#\w{6})\s*;/g)].map((v) => [v[1], v[2]]))));
  for (const { id } of PRESETS) for (const mode of ['dark', 'light']) {
    const t = { ...tokens(`[data-theme="${mode}"]`), ...(id === 'burgundy' ? {} : tokens(`[data-theme="${mode}"][data-preset="${id}"]`)), ...tokens(`:root[data-theme="${mode}"][data-preset="${id}"]`) };
    const ring = t['--logo-ring'] ?? t['--accent'];
    assert.ok(contrast(ring, t['--bg']) >= 3, `${id} ${mode}: ring ${ring} on ${t['--bg']}`);
    assert.notEqual(ring.toLowerCase(), t['--text'].toLowerCase(), `${id} ${mode}: ring and body differ`);
  }
});

test('the tab icon has the page\'s colours, readable on a dark and on a light tab', async () => {
  const { tabIcon } = await server.ssrLoadModule('/src/v2/lib/logo-style.ts');
  const { contrast } = await server.ssrLoadModule('/src/v2/shell/theme.ts');
  for (const c of [{ bg: '#000000', text: '#f0efec', ring: '#5b8cff' }, { bg: '#faf9f5', text: '#1f1e1b', ring: '#ffe08a' }]) {
    const text = tabIcon(c);
    svg(text, 'tab icon');
    const found = [...text.matchAll(/--logo-body:(#\w+);--logo-ring:(#\w+)/g)].map((m) => [m[1], m[2]]);
    assert.equal(found.length, 2);
    found.forEach(([body, ring], i) => { const tab = ['#ffffff', '#35363a'][i]; for (const colour of [body, ring]) assert.ok(contrast(colour, tab) >= 3, `${colour} on ${tab}`); });
  }
  assert.match(tabIcon({ bg: '#000000', text: '#f0efec', ring: '#5b8cff' }), /--logo-ring:#5b8cff/, 'the accent itself where it is strong enough');
});

test('NoeviaMark is hidden from screen readers unless it has a name, and renders the planet with no data-logo', async () => {
  const React = require('react');
  const { renderToStaticMarkup } = require('react-dom/server');
  const { NoeviaMark } = await server.ssrLoadModule('/src/v2/components/NoeviaMark.tsx');
  const plain = renderToStaticMarkup(React.createElement(NoeviaMark, { className: 'size-9' }));
  assert.match(plain, /aria-hidden="true"/); assert.match(plain, /class="nv-logo[^"]*size-9/); assert.doesNotMatch(plain, /role=/); assert.doesNotMatch(plain, /data-logo/);
  assert.ok(plain.includes(read('src/v2/assets/logo/planet/24.svg')));
  const named = renderToStaticMarkup(React.createElement(NoeviaMark, { title: 'noevia' }));
  assert.match(named, /role="img"/); assert.match(named, /aria-label="noevia"/); assert.doesNotMatch(named, /data-logo/); assert.doesNotMatch(named, /aria-hidden/);
});

/** The page's head as it is served, with v2-boot.js run in it. */
function booted(saved) {
  const dom = new JSDOM(read('ui-v2.html').replace(/<script[\s\S]*?<\/script>/g, ''), { url: 'http://localhost/', runScripts: 'outside-only' });
  if (saved !== undefined) dom.window.localStorage.setItem('noevia.v2.logo', saved);
  vm.runInContext(read('public/v2-boot.js'), dom.getInternalVMContext());
  return dom.window;
}
const folders = (doc) => [...doc.querySelectorAll('link[rel="icon"], link[rel="apple-touch-icon"], link[rel="manifest"]')].map((l) => /\/v2-assets\/logo\/([a-z]+)\//.exec(l.getAttribute('href'))?.[1]);

test('before the first paint an old saved phases choice is ignored and removed, and every icon and manifest stays on planet', () => {
  for (const saved of [undefined, '"planet"', '"phases"', '"../x"', '{broken']) {
    const win = booted(saved);
    const doc = win.document;
    assert.equal(doc.documentElement.dataset.logo, undefined, String(saved));
    assert.equal(win.localStorage.getItem('noevia.v2.logo'), null, `removed for ${String(saved)}`);
    assert.deepEqual(folders(doc), [STYLE, STYLE, STYLE, STYLE], String(saved));
    for (const l of doc.querySelectorAll('link[href*="/logo/"]')) assert.ok(fs.existsSync(path.join(ROOT, 'public', l.getAttribute('href'))), l.getAttribute('href'));
  }
});

test('a browser with the old stored value "phases" shows the planet in app, sign-in page, tab icon and manifest link, and removes the value', async () => {
  await withDom(server, { hash: '#/chat' }, async (d) => {
    const doc = d.w.document;
    doc.head.innerHTML = ['tab.svg', 'icon-180.png', 'manifest.webmanifest'].map((f, i) => `<link rel="${['icon', 'apple-touch-icon', 'manifest'][i]}"${i === 0 ? ' type="image/svg+xml"' : ''} href="/v2-assets/logo/planet/${f}?v=7">`).join('');
    doc.documentElement.style.setProperty('--bg', '#000000');
    doc.documentElement.style.setProperty('--surface', '#181818');
    doc.documentElement.style.setProperty('--text', '#f0efec');
    doc.documentElement.style.setProperty('--accent', '#5b8cff');
    d.w.localStorage.setItem('noevia.v2.logo', '"phases"');

    const { startLogo } = await d.ssr('/src/v2/lib/logo-style.ts');
    const stop = startLogo();
    try {
      assert.equal(d.w.localStorage.getItem('noevia.v2.logo'), null, 'startLogo removes the retired preference');
      assert.equal(doc.documentElement.dataset.logo, undefined, 'no data-logo attribute');

      const tabHref = doc.querySelector('link[rel="icon"][type="image/svg+xml"]').getAttribute('href');
      assert.ok(tabHref.startsWith('data:image/svg+xml,'), 'tab icon is rewritten with theme colours');
      const tabSvg = decodeURIComponent(tabHref.slice('data:image/svg+xml,'.length));
      assert.ok(tabSvg.includes('A') && tabSvg.includes('-20'), 'tab icon uses the planet ring geometry');
      assert.equal(doc.querySelector('link[rel="apple-touch-icon"]').getAttribute('href'), '/v2-assets/logo/planet/icon-180.png?v=7');
      assert.equal(doc.querySelector('link[rel="manifest"]').getAttribute('href'), '/v2-assets/logo/planet/manifest.webmanifest?v=7');

      const normSvg = (markup) => { const div = doc.createElement('div'); div.innerHTML = markup; return div.innerHTML; };
      const planet24 = normSvg(read('src/v2/assets/logo/planet/24.svg'));
      // App logo mark
      const { NoeviaMark } = await d.ssr('/src/v2/components/NoeviaMark.tsx');
      await d.mount(d.React.createElement(NoeviaMark, { className: 'size-6' }));
      const appMark = doc.querySelector('.nv-logo');
      assert.ok(appMark, 'app renders NoeviaMark');
      assert.equal(appMark.dataset.logo, undefined);
      assert.equal(appMark.innerHTML, planet24, 'app shows the exact planet SVG');

      // Sign-in page
      const { SignIn } = await d.ssr('/src/v2/shell/SignIn.tsx');
      await d.mount(d.React.createElement(SignIn, {
        onSubmit: async () => {},
        onPasskey: async () => {},
        onAcceptInvite: async () => {},
        onResetPassword: async () => {},
        onLeaveLink: () => {},
        passkeys: 'no',
        checking: false,
      }));
      const signInMark = doc.querySelector('.nv-logo');
      assert.ok(signInMark, 'sign-in page renders NoeviaMark');
      assert.equal(signInMark.dataset.logo, undefined);
      assert.equal(signInMark.innerHTML, planet24, 'sign-in shows the exact planet SVG');
      assert.equal(d.w.localStorage.getItem('noevia.v2.logo'), null);
    } finally {
      stop();
    }
  });
});

test('the retired logo preference is out of RESET_PREF_KEYS and AppShell reset code, and removed from Settings search', async () => {
  const { RESET_PREF_KEYS } = await server.ssrLoadModule('/src/v2/shell/layout-model.ts');
  assert.ok(!RESET_PREF_KEYS.includes('logo'), 'logo removed from RESET_PREF_KEYS');
  assert.doesNotMatch(read('src/v2/shell/AppShell.tsx'), /applyLogo/);
  const { appearanceGroupFor, APPEARANCE_WORDS } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  assert.equal(appearanceGroupFor('logo'), null, 'Settings search has no logo entry');
  assert.doesNotMatch(APPEARANCE_WORDS.themes, /\b(logo|planet|phases)\b/i);
});

test('no file, text or code of the second logo is left under src or public', () => {
  for (const gone of ['src/v2/assets/logo/phases', 'public/v2-assets/logo/phases', 'src/v2/shell/LogoPicker.tsx']) {
    assert.ok(!fs.existsSync(path.join(ROOT, gone)), `${gone} must be gone`);
  }
  const FORBIDDEN = [
    /logo\/phases/,
    /\bLOGO_STYLES\b/,
    /\buseLogoStyle\b/,
    /\bLogoPicker\b/,
    /\blogo-choice\b/,
    /\bdata-logo\b/,
    /settings\.logo\./,
    /\b(Two phases|Dos fases|Två faser|Zwei Phasen|Due fasi|Deux phases|To faser|Twee fasen|Duas fases)\b/,
  ];
  const files = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (/\.(ts|tsx|js|cjs|mjs|css|html|svg|json|webmanifest|md)$/.test(entry.name)) files.push(full);
    }
  };
  walk(path.join(ROOT, 'src'));
  walk(path.join(ROOT, 'public'));
  assert.ok(files.length > 0);
  for (const file of files) {
    const text = fs.readFileSync(file, 'utf8');
    const rel = path.relative(ROOT, file);
    for (const pattern of FORBIDDEN) {
      assert.doesNotMatch(text, pattern, `${rel} matches ${pattern}`);
    }
  }
});

test('the addresses from before there were styles all still answer, for apps installed back then', { skip: !fs.existsSync(path.join(ROOT, 'dist/ui-v2.html')) && 'run npm run build first' }, () => {
  for (const f of ['icon.svg', 'icon-maskable.svg', 'icon-192.png', 'icon-512.png', 'icon-maskable-512.png', 'apple-touch-icon.png', 'favicon-32.png', 'manifest.webmanifest']) assert.ok(fs.statSync(path.join(ROOT, 'dist', f)).size > 100, f);
});
