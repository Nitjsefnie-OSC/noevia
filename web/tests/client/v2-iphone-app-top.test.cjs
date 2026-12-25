'use strict';
// Noevia on an iPhone's home screen: iOS 27 blurs the top of a page unless something fixed, with a colour of its own, stands there (tried in the iOS 27.2 simulator, with and
// without). jsdom has neither that blur nor a home screen: what is checked is the rule, and that the shell it is for has a colour and a height that don't come from its place.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const read = (p) => fs.readFileSync(path.join(__dirname, '../../src/v2', p), 'utf8');

test('the phone\'s shell is fixed in the app on the home screen, and only there', () => {
  const css = read('shell/phone-menu.css');
  assert.match(css, /@media screen and \(display-mode: standalone\) \{ \.phone-shell \{ position: fixed; top: 0; inset-inline: 0 \} \}/);
  assert.equal(css.match(/\.phone-shell[^{}]*\{[^{}]*position: fixed/g).length, 1);
  assert.ok(css.indexOf('.phone-shell { position: relative') < css.indexOf('.phone-shell { position: fixed'), 'after the rule it changes, or it would do nothing');
});

test('the shell has a colour of its own, which the clock gets, and the height of what is visible', () => {
  const shell = read('shell/AppShell.tsx').match(/data-shell=\{isMobile \? 'phone' : 'desktop'\} className=\{cn\('([^']+)', isMobile && 'phone-shell'\)\}/);
  assert.ok(shell); const words = shell[1].split(' ');
  for (const w of ['bg-bg', 'h-dvh-shell', 'w-full']) assert.ok(words.includes(w), w);
});
