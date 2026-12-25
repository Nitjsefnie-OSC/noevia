'use strict';
// A sheet from the bottom and an iPhone's keyboard. Measured in Safari (iPhone 17e, iOS 27.2 simulator), "Find a model" tapped: the page stays 699 high, 369 of it are in view, and
// the sheet stood from 385 to 699, all of it under the keyboard. jsdom can't lay this out: the rule is read, and its sum worked out with those numbers.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const css = fs.readFileSync(path.join(__dirname, '../../src/v2/tokens.css'), 'utf8');
const rules = [...css.matchAll(/^\[data-slot="drawer-content"\] \{ bottom: (.+?) !important \}$/gm)].map((m) => m[1]);
/** The rule's own sum, in px. */
const bottom = ({ page, height, top = 0 }) => {
  const sum = rules[0].replaceAll('var(--visible-viewport-top, 0px)', height === undefined ? '0px' : `${top}px`).replaceAll('var(--visible-viewport-height, 100%)', height === undefined ? '100%' : `${height}px`)
    .replaceAll('100%', `${page}px`).replaceAll('px', '').replaceAll('calc', '').replaceAll('max', 'Math.max');
  assert.match(sum, /^[\d\s.,()\-+]*Math\.max[\d\s.,()\-+]*$/);
  return Function(`return ${sum}`)();
};

test('every sheet stands on the bottom of what is visible', () => {
  assert.equal(rules.length, 1, 'one rule, for all sheets');
  assert.equal(bottom({ page: 699, height: 369 }), 330, 'the keyboard covers 330 of the page');
  assert.equal(bottom({ page: 699, height: 369, top: 330 }), 0, 'Safari has moved the page up by as much: its bottom is the one in view');
  assert.equal(bottom({ page: 699, height: 699 }), 0, 'no keyboard');
  assert.equal(bottom({ page: 369, height: 369 }), 0, 'Android: the page itself is shorter');
  assert.equal(bottom({ page: 698.6, height: 699 }), 0, 'a rounded height never pushes it out below');
  assert.equal(bottom({ page: 699 }), 0, 'before public/viewport.js has run');
});

test('nothing else in the styles puts a sheet back on the bottom of the page', () => {
  const others = [...css.matchAll(/([^{}]*\[data-slot="drawer-content"\][^{}]*)\{([^{}]*)\}/g)].filter(([, , body]) => /(^|[;\s])(bottom|inset|inset-block|inset-block-end)\s*:/.test(body));
  assert.equal(others.length, 1);
});
