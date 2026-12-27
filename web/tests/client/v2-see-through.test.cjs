'use strict';
// Transparency on the page itself: the bars, the menus, the foot and the message box (tokens.css "What stands around a page"), and True black. What a browser really
// draws is measured in qa/v2-settings-visible.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { JSDOM } = require('jsdom');
const { winner, rules } = require('./css-cascade.cjs');
const { filtered, rootVars, resolve, over, contrastOf } = require('./css-color-eval.cjs');
const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const src = fs.readFileSync(path.join(V2, 'shell', 'theme.ts'), 'utf8'); const from = src.indexOf('export const PRESETS');
const PRESETS = [...src.slice(from, src.indexOf('] as const;', from)).matchAll(/id: '([a-z]+)'/g)].map((m) => m[1]);
const hex = (c) => `#${c.rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('')}`;
const num = (re) => Number(css.match(re)[1]);
const STRENGTH = {
  little: { dark: num(/:root \{ --menu:[^}]*--see-strength: (\d+)%/), light: num(/:root\[data-theme="light"\]:not\(\[data-custom\]\) \{ --see-strength: (\d+)%/) },
  more: { dark: num(/\[data-transparency="more"\]\[data-theme="dark"\]:not\(\[data-custom\]\) \{ --see-strength: (\d+)%/), light: num(/\[data-transparency="more"\]\[data-theme="light"\]:not\(\[data-custom\]\) \{ --see-strength: (\d+)%/) },
};
const FLOAT = {
  little: { dark: num(/:root \{ --menu:[^}]*--see-float: (\d+)%/), light: num(/:root\[data-theme="light"\]:not\(\[data-custom\]\) \{ [^}]*--see-float: (\d+)%/) },
  more: { dark: num(/"more"\]\[data-theme="dark"\]:not\(\[data-custom\]\) \{ [^}]*--see-float: (\d+)%/), light: num(/"more"\]\[data-theme="light"\]:not\(\[data-custom\]\) \{ [^}]*--see-float: (\d+)%/) },
};
const BOX = { little: num(/--see-box: (\d+)%; --see-float: \d+%; --see-blur: 22px/), more: num(/\n:root\[data-transparency="more"\] \{ --see-box: (\d+)%/), black: { little: num(/\[data-oled\] \{ --bar-tame[^}]*--see-box: (\d+)%/), more: num(/more"\]\[data-theme="dark"\]\[data-oled\] \{[^}]*--see-box: (\d+)%/) } };
const BLACK = { little: num(/\[data-theme="dark"\]\[data-oled\] \{ --bar-tame[^}]*--see-strength: (\d+)%/), more: num(/more"\]\[data-theme="dark"\]\[data-oled\] \{ --see-strength: (\d+)%/) };
const BLACK_FLOAT = { little: num(/\[data-oled\] \{ --bar-tame[^}]*--see-float: (\d+)%/), more: num(/more"\]\[data-theme="dark"\]\[data-oled\] \{[^}]*--see-float: (\d+)%/) };
const TAME = { dark: css.match(/--see-tame: (brightness\([\d.]+\)); --bar-tame/)[1], light: css.match(/:root\[data-theme="light"\] \{ --see-tame: ([^;]+);/)[1], bar: css.match(/\[data-oled\] \{ --bar-tame: ([^;]+);/)[1] };
const decls = (body) => Object.fromEntries([...body.matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
const WORDS = { little: decls(css.match(/& :is\(\.top, [^{]*\{([^}]*)\}/)[1]), more: decls(css.match(/:root\[data-transparency="more"\]:is\([^{]*:is\(\.top, [^{]*\{([^}]*)\}/)[1]) };

test('bars, menus, foot and message box: every word is AA over white, black and the loudest pictures, in all ten themes, with A little and with More', () => {
  assert.equal(PRESETS.length, 10); let least = 99;
  for (const [mode, oled] of [['dark', false], ['dark', true], ['light', false]]) for (const preset of PRESETS) for (const choice of ['little', 'more']) {
    const vars = rootVars({ mode, oled, preset });
    for (const k of ['danger', 'warning', 'success']) vars[`--${k}-lift`] = hex(resolve(`var(--${k}-lift)`, vars));
    const slim = hex(resolve(oled ? '#000000' : 'color-mix(in oklab, var(--surface) 60%, var(--bg))', vars));
    for (const [what, see] of [['bar', hex(resolve('var(--bg)', vars))], ['menu', oled ? '#000000' : hex(resolve('var(--surface)', vars))], ['slim menu', slim], ['message box', hex(resolve('var(--elevated)', vars))], ['window or menu that floats', hex(resolve('var(--elevated)', vars))], ['side sheet', hex(resolve('var(--surface)', vars))]]) {
      const inside = { ...vars, '--see': see, ...WORDS[choice] };
      const through = (colour, share, behind) => over(resolve(`color-mix(in oklab, ${colour} ${share}%, transparent)`, {}), behind); const bar = oled ? BLACK[choice] : STRENGTH[choice][mode]; const floats = /floats|sheet/.test(what);
      // Over a white page, a black one and the loudest pictures there are; behind a window all of it is tamed first, behind a bar on True black only.
      for (const [picture, rgb] of Object.entries({ white: [255, 255, 255], black: [0, 0, 0], yellow: [255, 255, 0], cyan: [0, 255, 255], magenta: [255, 0, 255], red: [255, 0, 0], green: [0, 255, 0], blue: [0, 0, 255] })) {
      const behind = filtered({ rgb, alpha: 1 }, `saturate(${choice === 'more' ? 1.6 : 1.3}) ${floats ? TAME[mode] : oled ? TAME.bar : ''}`);
      // The message box lies on the ground of a bar.
      const ground = what === 'message box' ? through(see, oled ? BOX.black[choice] : BOX[choice], through(hex(resolve('var(--bg)', vars)), bar, behind)) : through(see, floats ? (oled ? BLACK_FLOAT[choice] : FLOAT[choice][mode]) : bar, behind);
      for (const role of ['--text', '--text-muted', '--text-subtle', '--danger', '--warning', '--success']) {
        const got = contrastOf(resolve(`var(${role})`, inside), ground); least = Math.min(least, got);
        assert.ok(got >= 4.5, `${oled ? 'true black' : mode}/${preset} ${choice}: ${role} on the ${what} over ${picture} is ${got.toFixed(2)}:1`);
      } }
    }
  }
  assert.ok(STRENGTH.little.dark - STRENGTH.more.dark >= 7 && STRENGTH.little.light - STRENGTH.more.light >= 12, 'A little and More are more than a name');
  for (const mode of ['dark', 'light']) assert.ok(FLOAT.little[mode] - FLOAT.more[mode] >= 18, `${mode}: far less fill with More`); assert.ok(BLACK.little - BLACK.more >= 18 && BLACK_FLOAT.little - BLACK_FLOAT.more >= 18);
  // What is light behind a light window stays apart from white: brightened too far, all of it is white and More looks like Off.
  const page = (v) => filtered({ rgb: [v, v, v], alpha: 1 }, TAME.light).rgb[0]; assert.ok(page(255) - page(215) > 20, `${page(255)} ${page(215)}`);
  // A shared rule once gave every window the bars' fill, and the numbers above were nobody's.
  assert.match(css, /\n\.nv-float \{ [^}]*--see-fill: var\(--see-float\); \}/); assert.match(css, /background-color: color-mix\(in oklab, var\(--see\) var\(--see-fill, var\(--see-strength\)\), transparent\)/);
  assert.ok(least < 5.5, `no more solid than it takes (${least.toFixed(2)})`);
});

test('no light of its own: none under a bar, a faint one behind the menus, none with True black; headings in the side list add no colour', () => {
  assert.doesNotMatch(css, /\.run::before/); assert.match(css, /:root\[data-oled\] \.phone-shell\[data-menu-out\], :root\[data-oled\] \.shell-row \{ --light: none; \}/);
  const shares = [...css.match(/--light: (radial[^;]*);/)[1].matchAll(/var\(--accent\) (\d+)%/g)].map((m) => Number(m[1])); assert.equal(shares.length, 2); assert.ok(shares.every((x) => x < 50), shares.join());
  assert.match(css, /& :is\(\.side-scroll \.side-label, \.side-archive\) \{ background-color: transparent; -webkit-backdrop-filter: blur\(var\(--see-blur\)\); backdrop-filter: blur\(var\(--see-blur\)\); \}/);
});

const lightness = (c) => { const l = c.rgb.map((v) => { const x = v / 255; return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4; }); return Math.cbrt(0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]); };
test('True black: page and menus are #000 and cards keep the theme\'s tint; without it every theme has a dark of its own, well away from black', () => {
  for (const preset of PRESETS) {
    const on = rootVars({ mode: 'dark', oled: true, preset }); const off = rootVars({ mode: 'dark', preset });
    assert.equal(hex(resolve('var(--bg)', on)), '#000000'); assert.equal(on['--menu'], '#000000'); assert.equal(on['--menu-slim'], '#000000');
    assert.notEqual(hex(resolve('var(--surface)', on)), '#000000', `${preset}: a card is still a card`);
    assert.ok(lightness(resolve('var(--bg)', off)) >= 0.2, `${preset}: ${off['--bg']} beside black`);
    assert.ok(lightness(resolve('var(--surface)', off)) > lightness(resolve('var(--bg)', off)) + 0.03, `${preset}: and its cards are above it`);
  }
});

test('Off is how the page is drawn; the choice never touches a place, a size, a shape or a shadow, and a page runs on beneath the bars whatever is chosen', () => {
  assert.match(src, /glass: 'off', radius/);
  // Every rule that depends on the choice, also the nested ones. The only shadow is the fine edge of what floats: it takes no room.
  const chosen = rules().filter((r) => /data-transparency/.test(r.sel)); assert.ok(chosen.length > 20, `${chosen.length} rules`);
  for (const { sel, decls } of chosen) for (const [k, v] of Object.entries(decls)) {
    assert.doesNotMatch(k, /^(?:margin|padding|(?:min-|max-)?(?:width|height|inline-size|block-size)|inset|top|bottom|left|right|border(?!-color)|display|position|font|line-height|transform|gap)/, `${sel} ${k}`);
    if (k === 'box-shadow') assert.match(`${sel.split(' ').pop()} ${v}`, /^\.nv-float inset 0 0 0 1px color-mix\([^;]*\), var\(--shadow-overlay\)$/);
  }
  for (const m of css.matchAll(/([^{}]*)\{[^{}]*--bar-(?:top|bottom):/g)) assert.doesNotMatch(m[1], /data-transparency|data-glass/, m[1].trim());
  assert.match(css, /prefers-reduced-transparency: reduce\) \{\s*:root:root:root:root:root :is\(\.top, [^{]*\{ background-color: var\(--see\); -webkit-backdrop-filter: none; backdrop-filter: none; \}/);
  assert.match(css, /forced-colors: active\) \{\s*:root:root:root:root:root :is\(\.top, [^{]*\{ background-color: Canvas;/);
});

const page = (marks, html) => new JSDOM(`<html ${marks}><body>${html}</body></html>`).window.document;
const clear = (v) => /transparent|#0000\b|rgba?\([^)]*[/,]\s*0?\.\d+\)/.test(v ?? '');
const LOOKS = ['data-theme="dark" data-oled="on"', 'data-theme="dark"', 'data-theme="light"', 'data-theme="dark" data-custom="on" data-own-glass="on"'].flatMap((l) => ['little', 'more'].map((c) => `${l} data-transparency="${c}"`));
const FLOAT_PARTS = '<h2 data-slot="sheet-title">a</h2><div data-slot="dialog-header">b</div><div data-slot="dialog-close-pin"><button data-slot="dialog-close">x</button></div>';
const PARTS = ['[data-slot="sheet-title"]', '[data-slot="dialog-header"]', '[data-slot="dialog-close-pin"] > *'];

test('less transparency and forced colours win over the choice, for the message box and every part of a window as well', () => {
  for (const look of LOOKS) {
    const d = page(look, `<div class="top"></div><div class="tabbar"></div><div class="run-foot"><div class="composer"></div></div><div class="nv-float">${FLOAT_PARTS}</div><div class="nv-drawer nv-glass"></div>`);
    for (const sel of ['.composer', '.nv-float', '.nv-glass']) assert.ok(clear(winner(d.querySelector(sel), 'background-color').value), `${look} ${sel}: see-through as chosen`);
    for (const media of ['(prefers-reduced-transparency: reduce)', '(forced-colors: active)']) for (const sel of ['.top', '.tabbar', '.run-foot', '.composer', '.nv-float', '.nv-glass', ...PARTS]) {
      const el = d.querySelector(sel); const bg = winner(el, 'background-color', [media]); const blur = winner(el, 'backdrop-filter', [media]);
      assert.ok(bg && !clear(bg.value), `${look} ${media} ${sel}: ${bg?.value}`); assert.ok(!blur || blur.value === 'none', `${look} ${media} ${sel}: ${blur?.value}`);
    }
  }
});

test('while something asks, the window it stands in is solid, its head and its close button too: a sheet from the bottom of a phone as well as one at the side', () => {
  for (const look of LOOKS) for (const asks of ['data-approval="open"', 'data-action-end=""', 'data-novie-ask="q"', 'data-asks="q"']) {
    const d = page(look, `<div class="nv-float">${FLOAT_PARTS}<p ${asks}></p></div><div class="nv-drawer nv-glass"><p ${asks}></p></div>`);
    for (const sel of ['.nv-float', '.nv-glass', ...PARTS]) {
      const el = d.querySelector(sel); const bg = winner(el, 'background-color'); const blur = winner(el, 'backdrop-filter');
      assert.ok(bg && !clear(bg.value), `${look} ${asks} ${sel}: ${bg?.value}`); assert.ok(!blur || blur.value === 'none', `${look} ${asks} ${sel}: ${blur?.value}`);
    }
  }
});

test('with a question to answer on the page nothing runs on beneath the bars: what has to be read before Allow is never under anything', () => {
  const rule = css.match(/\.run:has\(([^)]*)\), [^{]*\{([^}]*)\}/); assert.ok(rule);
  for (const s of ['[data-approval="open"]', '[data-action-end]', '[data-novie-ask]', '[data-asks]']) assert.ok(rule[1].includes(s), s);
  for (const v of ['--bar-top', '--bar-bottom', '--foot-h']) assert.match(rule[2], new RegExp(`${v}: 0px !important`));
  // "Jump to latest" is measured by the part of the talk that he sees, not by what runs on beneath the bars and the box.
  assert.match(css, /\n\.chat-jump \{ inset-block: var\(--bar-top, 0px\) calc\(var\(--bar-bottom, 0px\) \+ var\(--foot-h, 0px\)\); \}/);
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  for (const f of walk(V2).filter((x) => x.endsWith('.tsx'))) { const t = fs.readFileSync(f, 'utf8'); if (/useSeen\(/.test(t)) assert.match(t, /data-action-end=""|asks=|data-asks=|data-novie-ask=/, `${path.relative(V2, f)}: says that a question waits, in a way the rule above knows`); }
});

test('everything that floats has the one shared surface; only questions, approvals and the name of a button stay solid', () => {
  const ui = path.join(V2, 'components', 'ui'); const floats = fs.readdirSync(ui).filter((f) => /shadow-overlay|nv-glass/.test(fs.readFileSync(path.join(ui, f), 'utf8')));
  const without = floats.filter((f) => !/nv-float|nv-glass/.test(fs.readFileSync(path.join(ui, f), 'utf8'))).sort();
  assert.deepEqual(without, ['alert-dialog.tsx', 'tooltip.tsx']); assert.ok(floats.length >= 9, floats.join());
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  const own = walk(V2).filter((f) => f.endsWith('.tsx') && !f.startsWith(ui) && /shadow-overlay/.test(fs.readFileSync(f, 'utf8'))).map((f) => path.relative(V2, f));
  assert.deepEqual(own, ['surfaces/ProviderDetail.tsx'], 'a new floating surface goes through components/ui (this one is a line inside its page)');
});

test('every page that runs on beneath a foot has a scroller that keeps the foot\'s height free: the end of a talk is never under the message box', () => {
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  const feet = walk(path.join(V2, 'surfaces')).filter((f) => f.endsWith('.tsx') && /className="run-foot/.test(fs.readFileSync(f, 'utf8')));
  assert.deepEqual(feet.map((f) => path.basename(f)).sort(), ['Chat.tsx', 'Code.tsx', 'DiaryTalk.tsx', 'EverythingFeed.tsx', 'NovieChat.tsx']);
  for (const f of feet) assert.match(fs.readFileSync(f, 'utf8'), /className="(?:[^"]* )?run-(?:scroll|talk)\b/, path.basename(f));
  assert.match(css, /\.run-talk > \[data-slot="scroll-area-viewport"\], \.run-scroll \{\s*padding-block: var\(--bar-top, 0px\) calc\(var\(--bar-bottom, 0px\) \+ var\(--foot-h, 0px\)\)/);
});
