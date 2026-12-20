'use strict';
// #230: at phone width every control has a 44 x 44 px hit area, and the desktop layout does not change. The DOM harness cannot measure layout,
// so this pins the mechanism at class and CSS level: (1) the enlargement lives only under the `phone` variant, which is the same layout the shell
// calls mobile (src/v2/lib/use-mobile.ts + public/layout-mode.js); (2) the shared primitives carry it; (3) the desktop class string of each
// primitive is byte-for-byte what it was before (phone: tokens stripped); (4) `phone:` is used for nothing but making hit areas bigger.
// The real measurement (390 x 844, every screen) is the Playwright walk kept on modelhost in agents/gate/web-touch-targets/.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const read = (rel) => fs.readFileSync(path.join(V2, rel), 'utf8');
const stripPhone = (s) => s.split(/\s+/).filter((t) => t && !t.startsWith('phone:')).join(' ');
const tokens = (s) => s.split(/\s+/).filter(Boolean);
function* walk(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) yield* walk(p); else if (/\.tsx$/.test(e.name)) yield p;
  }
}

test('the phone variant is the shell\'s mobile layout: under 768 px, or data-layout="mobile"', () => {
  const css = read('tokens.css');
  const m = css.match(/@custom-variant phone \{([\s\S]*?)\n\}/);
  assert.ok(m, 'tokens.css defines @custom-variant phone');
  assert.match(m[1], /@media \(max-width: 767px\) \{ @slot; \}/);
  assert.match(m[1], /:root\[data-layout="mobile"\]/);
  // The breakpoint is the one use-mobile.ts uses for the phone chrome.
  assert.match(read('lib/use-mobile.ts'), /const MOBILE = '\(max-width: 767px\)'/);
});

test('the baseline and the tap area exist only under the phone variant', () => {
  const css = read('tokens.css');
  const layer = css.slice(css.indexOf('/* #230 Phone baseline'));
  assert.ok(layer.includes('@layer base'), 'the baseline sits in the base layer so a utility on a control still wins');
  // Every min-height / min-width of 44px inside the baseline is inside an @variant phone block.
  const blocks = [...layer.matchAll(/@variant phone \{([^}]*)\}/g)].map((b) => b[1]);
  assert.equal(blocks.length, 2, 'two phone blocks: the controls and the text fields');
  assert.match(blocks[0], /min-height: 44px; min-width: 44px/);
  assert.match(blocks[1], /min-height: 44px/);
  const outside = layer.replace(/@variant phone \{[^}]*\}/g, '');
  assert.ok(!/min-(height|width):\s*\d/.test(outside), 'no size rule in the baseline outside @variant phone');
  // The baseline names the control kinds, and leaves the ones that grow their own hit area alone.
  for (const sel of ['button', '[role="tab"]', '[role="menuitem"]', 'summary', 'select', 'a[href]']) assert.ok(layer.includes(sel), `baseline covers ${sel}`);
  assert.ok(layer.includes('[data-tap="own"]') && layer.includes('[data-slot="switch"]') && layer.includes('[data-slot="radio-group-item"]'));
  // tap: an ::after at least 44 x 44 around the centre; min-w-touch beside min-h-touch.
  assert.match(css, /@utility tap \{[\s\S]*?&::after \{[^}]*width: max\(100%, 44px\); height: max\(100%, 44px\);[^}]*\}/);
  assert.match(css, /@utility min-w-touch \{ min-width: 44px; \}/);
  assert.match(css, /@utility min-h-touch \{ min-height: 44px; \}/);
});

test('Button: every size carries the phone enlargement and its desktop classes are unchanged', () => {
  const src = read('components/ui/button.tsx');
  const sizes = src.match(/size: \{([\s\S]*?)\n      \},\n    \},\n    defaultVariants/);
  assert.ok(sizes, 'the size map is found');
  const map = Object.fromEntries([...sizes[1].matchAll(/^\s*'?([a-z-]+)'?: '([^']*)',/gm)].map((m) => [m[1], m[2]]));
  const desktop = { default: 'h-control px-4', sm: 'h-8 px-3', lg: 'h-11 px-6', icon: 'size-control', 'icon-sm': 'size-8', round: 'size-8 rounded-full', chip: 'size-6 rounded-full' };
  assert.deepEqual(Object.keys(map).sort(), Object.keys(desktop).sort());
  for (const [name, cls] of Object.entries(map)) {
    // max-md: (under 768 px, L31's phone capsule shape) is not the desktop layout either.
    assert.equal(stripPhone(cls).replace(/\s*(phone|max-md):\S+/g, ''), desktop[name], `Button size ${name}: desktop classes unchanged`);
    if (name === 'chip') assert.ok(tokens(cls).includes('phone:tap'), 'the chip remove button grows its hit area with ::after');
    else if (name === 'lg') assert.ok(tokens(cls).includes('phone:min-w-touch'));
    else assert.ok(tokens(cls).includes('phone:min-h-touch') && tokens(cls).includes('phone:min-w-touch'), `Button size ${name} is 44 x 44 on the phone`);
  }
  // The shared base string matches desktop layout classes plus the PR 1 shared .nv-press motion primitive.
  const base = src.match(/cva\(\n\s*'([^']*)'/)[1];
  assert.equal(base, 'nv-press inline-flex shrink-0 items-center justify-center gap-2 whitespace-nowrap rounded-md text-sm font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg]:size-4 [&_svg]:shrink-0');
  assert.ok(src.includes("data-tap={size === 'chip' ? 'own' : undefined}"), 'the chip button opts out of the baseline');
});

test('Switch, radio item, menu item, select and tab triggers: bigger hit area on the phone, same classes on desktop', () => {
  const cases = [
    ['components/ui/switch.tsx', /className=\{cn\('([^']*)'/, 'inline-flex h-6 w-11 shrink-0 items-center rounded-full bg-selected p-0.5 transition-colors duration-fast data-[state=checked]:bg-brand', 'phone:tap'],
    ['components/ui/radio-group.tsx', /data-slot="radio-group-item"\s*className=\{cn\('([^']*)'/, 'flex size-4 shrink-0 items-center justify-center rounded-full bg-selected outline-none focus-visible:ring-2 focus-visible:ring-ring data-[state=checked]:bg-selected', 'phone:tap'],
    ['components/ui/tabs.tsx', /data-slot="tabs-trigger"\s*className=\{cn\('([^']*)'/, 'inline-flex h-8 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full px-3 text-sm text-fg-muted transition-colors duration-fast hover:text-fg data-[state=active]:bg-selected data-[state=active]:font-medium data-[state=active]:text-fg [&_svg]:size-4', 'phone:min-h-touch'],
  ];
  for (const [file, re, desktop, must] of cases) {
    const m = read(file).match(re);
    assert.ok(m, `${file}: class string found`);
    assert.equal(stripPhone(m[1]), desktop, `${file}: desktop classes unchanged`);
    assert.ok(tokens(m[1]).includes(must), `${file} carries ${must}`);
  }
  const menu = read('components/ui/dropdown-menu.tsx').match(/data-slot="dropdown-menu-item"\s*className=\{cn\('([^']*)'/)[1];
  assert.ok(tokens(menu).includes('phone:min-h-touch') && tokens(menu).includes('min-h-row'), 'menu rows keep min-h-row on desktop and are 44 on the phone');
  const select = read('components/ui/select.tsx');
  assert.equal((select.match(/phone:min-h-touch/g) || []).length, 2, 'the select trigger and its items');
});

test('the Switch hit area is a 44 px tap row without a bigger track (the 44 x 24 track is kept)', () => {
  const sw = read('components/ui/switch.tsx');
  assert.ok(/h-6 w-11/.test(sw) && /size-5/.test(sw), 'the visible track and thumb sizes are unchanged');
  assert.ok(tokens(sw.match(/className=\{cn\('([^']*)'/)[1]).includes('phone:tap'));
});

test('the specific offenders go through the primitives or carry their own phone classes', () => {
  // Login: "Use a password instead" is a link-style Button of size sm.
  assert.match(read('shell/SignIn.tsx'), /<Button type="button" variant="link" size="sm"[^\n]*\{t\('auth\.usePasswordInstead'\)\}/);
  // Composer: attach, add, send and stop are Buttons; the web search toggle is a plain button that grows itself.
  const composer = read('components/Composer.tsx');
  // (prototype port: attach and add are .icon-btn, send is .send, the Tools button is a .chip-btn; prototype.css gives them all 44 px under 768 px)
  assert.match(composer, /className="icon-btn" aria-label=\{t\('chat\.composer\.attach'\)\}/);
  assert.match(composer, /className="send" aria-label=\{t\('common\.send'\)\}/);
  assert.match(read('components/ToolsSheet.tsx'), /data-control="tools"[^\n]*className=\{cn\('chip-btn', tools\.customised && 'on'\)\}/);
  const proto = read('prototype.css');
  assert.match(proto, /\.btn, \.chip-btn \{ min-height: var\(--tap\) \} \.icon-btn \{ width: var\(--tap\); height: var\(--tap\) \} \.send \{ width: var\(--tap\); height: var\(--tap\) \}/);
  // Message actions in the chat are Buttons too (copy, regenerate, edit).
  const chat = read('surfaces/Chat.tsx');
  assert.ok((chat.match(/<Button[^>]*size="icon-sm"/g) || []).length >= 4, 'the message action row uses the icon Button');
  // Chip remove buttons keep the chip compact and grow only the hit area; rows are spaced so the hit areas do not overlap.
  const chips = read('components/FrameChips.tsx');
  assert.match(chips, /const remove = 'phone:tap /);
  assert.equal((chips.match(/data-tap="own"/g) || []).length, 3);
  assert.match(chips, /phone:gap-y-5/);
  assert.match(chips, /phone:mb-1/);
  assert.match(read('components/AttachmentChips.tsx'), /size="chip"/);
  assert.match(read('components/AttachmentChips.tsx'), /phone:gap-y-5/);
});

test('phone: is used for nothing but bigger hit areas (and the spacing that keeps them apart)', () => {
  const ALLOWED = new Set(['phone:min-h-touch', 'phone:min-w-touch', 'phone:tap', 'phone:gap-y-5', 'phone:mb-1']);
  const bad = [];
  for (const file of walk(V2)) {
    const src = fs.readFileSync(file, 'utf8');
    for (const m of src.matchAll(/\bphone:[A-Za-z0-9:_\-./\[\]]+/g)) if (!ALLOWED.has(m[0])) bad.push(`${path.relative(V2, file)}: ${m[0]}`);
  }
  assert.deepEqual(bad, [], 'only enlargement utilities use the phone variant');
});

test('every explicit min-h-8 / min-h-10 on a control also has the 44 px phone height (a utility beats the baseline)', () => {
  const miss = [];
  for (const file of walk(V2)) {
    const src = fs.readFileSync(file, 'utf8');
    src.split('\n').forEach((line, i) => {
      for (const m of line.matchAll(/(['"`])((?:\\.|(?!\1)[^\\\n])*)\1/g)) {
        const t = tokens(m[2]);
        if ((t.includes('min-h-8') || t.includes('min-h-10')) && !t.includes('phone:min-h-touch') && /button|Trigger|<label|Button/i.test(line)) miss.push(`${path.relative(V2, file)}:${i + 1}`);
      }
    });
  }
  assert.deepEqual(miss, []);
});
