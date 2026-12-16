'use strict';
// L47 slice 2: a phone never zooms the page when a field is tapped, never zooms on a double tap, and pinch-zoom stays on. The computed sizes are
// measured in a real browser by qa/v2-no-zoom-l47.cjs; these are the source rules it rests on.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const WEB = path.join(__dirname, '..', '..');
const css = fs.readFileSync(path.join(WEB, 'src', 'v2', 'tokens.css'), 'utf8');

test('on a touch screen every text field is at least 16px, over the class rules that set 15px', () => {
  assert.match(css, /@media \(pointer: coarse\) \{[\s\S]*?:where\(input, textarea, select\):not\(\[data-field-size="large"\]\) \{ font-size: max\(16px, 1em\) !important; \}/);
});

test('double-tap zoom is off and pull-to-refresh does not hijack a pane', () => {
  assert.match(css, /html \{ touch-action: manipulation; overscroll-behavior: none; \}/);
});

test('pinch-zoom is never disabled', () => {
  for (const file of [path.join(WEB, 'ui-v2.html'), path.join(WEB, 'public', 'layout-mode.js')]) {
    assert.doesNotMatch(fs.readFileSync(file, 'utf8'), /user-scalable\s*=\s*(no|0)|maximum-scale/i, file);
  }
  // No rule for the page itself may switch touch gestures off, or limit them to panning.
  for (const [rule, selectors, body] of css.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    if (!selectors.split(',').some((one) => /^\s*(\*|body\b[^\s>~+]*|(html|:root)\b[^\s>~+]*(\s+body\b[^\s>~+]*)?)\s*$/.test(one))) continue;
    assert.doesNotMatch(body, /touch-action:\s*(none|pan-)/, rule);
  }
});
