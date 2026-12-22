'use strict';
// noevia#3565: on the empty New chat screen (iPhone), a long message made the composer grow under the keyboard and hid Send. With the keyboard up the
// visible area is ~320 px, less than the greeting + composer. Fix: on a phone the composer is docked at the bottom from the first frame and grows
// upwards, so its Send row is always in view; the greeting scrolls above it and no longer hides on focus. noevia#3566: the "Jump to latest"
// pill covered the filing-suggestion text and the chat title; on a phone it is a small round button at the right edge (its words stay for screen readers).
// Source-level checks (jsdom cannot lay out or open a keyboard); real-device proof is in agents/gate/web-ios-empty-composer/.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const chat = fs.readFileSync(path.join(__dirname, '../../src/v2/surfaces/Chat.tsx'), 'utf8');

test('#3565: on a phone the empty-state message box is docked under the scrolling greeting, so nothing moves or hides when it takes focus', () => {
  const css = fs.readFileSync(path.join(__dirname, '../../src/v2/prototype.css'), 'utf8');
  const home = chat.slice(chat.indexOf('data-home-docked='), chat.indexOf("<h1 className=\"sr-only\">"));
  assert.match(home, /<div className="min-h-0 flex-1 overflow-y-auto">\s*<div className="chat-home">/, 'the greeting and starters scroll in what is left');
  assert.match(home, /\{isMobile && \(\s*<div className="dock print:hidden">[\s\S]*?\{homeComposer\}/, 'the phone draws the box in the dock, the same place a conversation has it');
  assert.match(home, /\{!isMobile && <>\{healthBanner\}\{homeComposer\}<\/>\}/, 'and only there: a wider screen keeps it under the greeting');
  assert.doesNotMatch(css + chat, /textarea:focus\)?\]?[^\n]*(display: none|hidden)/, 'no layout change hangs on the box having focus');
  assert.match(chat, /return <div className=\{className\} data-wake=/, 'Greet puts those classes on its own block');
});

test('#3566: the jump pill is a right-edge round button on a phone and keeps its words for screen readers', () => {
  const i = chat.indexOf('onClick={jump}');
  assert.ok(i > 0);
  const block = chat.slice(chat.lastIndexOf('<div className="pointer-events-none', i), i + 200);
  assert.match(block, /max-md:justify-end/, 'right edge on a phone');
  assert.match(block, /max-md:size-11/, 'a 44 px round button');
  assert.match(block, /aria-label=\{t\('chat\.jumpToLatest'\)\}/);
  assert.match(block, /max-md:sr-only/, 'the words are hidden visually only');
});
