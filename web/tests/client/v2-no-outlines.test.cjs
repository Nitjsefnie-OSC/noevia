'use strict';
// UI v2 tells shapes apart by TONE, never by a lighter outline (owner, 2026-11-30: "the lighter outline around a shaped object" is the
// easiest tell of AI-made UI). This test keeps the look from coming back: no full-perimeter border or ring colour on a card, tile, chip,
// button, input, popover, dialog, badge or code block in src/v2. What stays, and is allowed here:
//   - dividers: border-t / border-b / border-l / border-r / border-x between stacked content (never wrapped around a shape);
//   - the keyboard focus ring and an input's focus ring (focus-visible:ring-* / focus-within:ring-*), and the global :focus-visible outline;
//   - a ring on the ONE selected tile or option (ring-2 ring-brand), never a permanent border on the unselected ones;
//   - status glyphs that mean "hollow" (a 6 to 8 px dot with `border border-fg-subtle` or the amber half dot): listed below by file.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
function walk(dir, out = []) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) walk(p, out); else if (p.endsWith('.tsx')) out.push(p);
  }
  return out;
}
// A class token that draws a box outline: bare `border`, a colour on the whole perimeter, dashed, a coloured ring other than the accent focus/selected ring.
const OUTLINE = /^(?:[a-z0-9-]+:)*(?:border|border-(?:border|border-strong|brand|danger|warning|success|dashed|fg-subtle|transparent|input)(?:\/\d+)?|ring-border|ring-border-strong|ring-1|outline-(?:border|border-strong))$/;
// Allow-list: file (relative to src/v2) -> exactly how many status-glyph outlines it may keep.
const ALLOWED_GLYPHS = {
  'components/StatusDot.tsx': 1, // the "disconnected" hollow dot
  'components/QuickToggles.tsx': 1, // the "off" hollow dot
  'genui/Renderer.tsx': 1, // the unpicked radio and checkbox mark on a question card (approved drawing, 2026-12-21)
  'surfaces/Agents.tsx': 3, // interrupted, needs-input half dot, queued
};

const DIVIDER = /^(?:[a-z0-9-]+:)*border-(?:t|b|l|r|x|y|s|e)(?:-\d+)?$/;
function offenders() {
  const found = {};
  for (const file of walk(V2)) {
    const rel = path.relative(V2, file);
    const src = fs.readFileSync(file, 'utf8');
    src.split('\n').forEach((line, i) => {
      for (const m of line.matchAll(/(['"`])((?:\\.|(?!\1)[^\\\n])*)\1/g)) {
        const toks = m[2].split(/\s+/);
        const divider = toks.some((t) => DIVIDER.test(t)) && !toks.includes('border');
        const hits = toks.filter((t) => OUTLINE.test(t) && !(divider && /border-(?:border|border-strong)$/.test(t)));
        if (hits.length) (found[rel] ||= []).push(`${i + 1}: ${hits.join(' ')}`);
      }
    });
  }
  return found;
}

test('no card, tile, chip, button, input, popover, dialog or badge in src/v2 is wrapped in an outline (status glyphs listed)', () => {
  const found = offenders();
  const problems = [];
  for (const [rel, hits] of Object.entries(found)) {
    const allowed = ALLOWED_GLYPHS[rel] || 0;
    if (hits.length > allowed) problems.push(`${rel}: ${hits.length} outline token(s), ${allowed} allowed (${hits.join('; ')})`);
  }
  assert.deepEqual(problems, [], 'Use tone instead: bg-surface / bg-field / bg-selected, a bg-<state>/10 tint for warnings and errors, or ring-2 ring-brand on the selected item only. See the header of this test.');
  for (const rel of Object.keys(ALLOWED_GLYPHS)) assert.ok((found[rel] || []).length >= ALLOWED_GLYPHS[rel], `${rel}: the allow-list is stale, tighten it`);
});

test('the shared components are filled, not outlined: button outline is tonal, input and card and badge carry no border, floating layers use a shadow', () => {
  const ui = (f) => fs.readFileSync(path.join(V2, 'components', 'ui', f), 'utf8');
  assert.match(ui('button.tsx'), /outline: 'bg-field /, 'the outline variant is a tonal button');
  assert.doesNotMatch(ui('button.tsx'), /border-border-strong/);
  assert.match(ui('input.tsx'), /bg-field/);
  assert.match(ui('input.tsx'), /focus-visible:ring-2 focus-visible:ring-ring/, 'focus is a coloured ring');
  for (const f of ['input.tsx', 'card.tsx', 'badge.tsx', 'popover.tsx', 'dialog.tsx', 'alert-dialog.tsx', 'dropdown-menu.tsx', 'select.tsx', 'switch.tsx', 'radio-group.tsx']) {
    assert.deepEqual(ui(f).split(/[\s'"`]+/).filter((tok) => OUTLINE.test(tok)), [], `${f} has no border or outline ring`);
  }
  for (const f of ['popover.tsx', 'dialog.tsx', 'alert-dialog.tsx', 'dropdown-menu.tsx', 'select.tsx']) assert.match(ui(f), /shadow-overlay/, `${f} floats on a shadow`);
});

test('the tokens carry the tone ladder and no hairline: --field wash, derived --surface and --elevated, shadows without a 1px ring', () => {
  const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8');
  assert.match(css, /--field: color-mix\(in oklab, var\(--text\) 7%, transparent\)/);
  assert.match(css, /--color-field: var\(--field\);/);
  for (const m of css.matchAll(/--shadow-(?:raised|overlay): ([^;]+);/g)) assert.doesNotMatch(m[1], /0 0 0 (?:0\.5|1)px/, `the shadow token has no hairline ring: ${m[1]}`);
  const md = fs.readFileSync(path.join(V2, 'markdown.css'), 'utf8');
  assert.doesNotMatch(md, /box-shadow:\s*0 0 0 1px/, 'code blocks, inline code and tables have no hairline ring');
});

test('every theme still has distinguishable tones: a card is a step from the page, a floating layer one more, dark, true black and light', () => {
  const { rootVars, resolve } = require('./css-color-eval.cjs');
  const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8');
  const names = ['burgundy', ...[...css.matchAll(/^\[data-theme="dark"\]\[data-preset="([a-z]+)"\]/gm)].map((m) => m[1])];
  assert.equal(names.length, 10, 'nine named presets plus the default (burgundy)');
  const light = ({ rgb: [r, g, b] }) => 0.2126 * r + 0.7152 * g + 0.0722 * b;
  for (const preset of names) for (const [mode, oled] of [['dark', false], ['dark', true], ['light', false]]) {
    const v = rootVars({ mode, oled, preset }); const [bg, card, top] = ['bg', 'surface', 'elevated'].map((k) => light(resolve(`var(--${k})`, v)));
    if (mode === 'dark') assert.ok(card - bg >= 5 && top - card >= 2.5, `${preset} ${oled}: ${bg.toFixed(1)} ${card.toFixed(1)} ${top.toFixed(1)}`);
    else assert.ok(bg - card >= 6 && top > bg, `${preset} light: ${bg.toFixed(1)} ${card.toFixed(1)} ${top.toFixed(1)}`);
  }
});

test('forced-colors mode gives the border-less fields and buttons their edge back', () => {
  const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8');
  const block = css.match(/@media \(forced-colors: active\) \{([\s\S]*?)\n\}/);
  assert.ok(block, 'there is a forced-colors block');
  assert.match(block[1], /input, select, textarea, \[data-slot="button"\], \[role="radio"\] \{ border: 1px solid ButtonBorder; \}/);
});

test('hint text never sits on the field wash in the faint grey (text-fg-subtle on bg-field is below AA 4.5:1 in dark and true black): use text-fg-muted', () => {
  const bad = [];
  for (const file of walk(V2)) {
    fs.readFileSync(file, 'utf8').split('\n').forEach((line, i) => {
      for (const m of line.matchAll(/(['"`])((?:\\.|(?!\1)[^\\\n])*)\1/g)) {
        const toks = m[2].split(/\s+/);
        if (toks.includes('bg-field') && toks.includes('text-fg-subtle')) bad.push(`${path.relative(V2, file)}:${i + 1}`);
      }
    });
  }
  assert.deepEqual(bad, []);
  // The pipeline cards sit on the wash throughout (their labels and notes are nested a few elements down), so the whole file keeps to the readable grey.
  assert.doesNotMatch(fs.readFileSync(path.join(V2, 'components', 'PipelineCards.tsx'), 'utf8'), /text-fg-subtle/);
});
