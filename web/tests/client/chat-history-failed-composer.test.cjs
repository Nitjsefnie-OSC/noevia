// A chat whose history failed to load cannot take a message. Composer clears its text on every send path, so the
// composer is made inert (nothing can be typed or sent) and the error above the composer says why.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = (p) => fs.readFileSync(path.join(__dirname, '../../', p), 'utf8');
const chat = read('src/v2/surfaces/Chat.tsx');
const hook = read('src/v2/data/use-chat.ts');

test('a failed history load makes the bottom composer inert, so a typed message cannot be lost', () => {
  // The context meter and the composer (with its attachments, tools and mode chips) sit together inside the inert wrapper.
  // #311: a chat too long to save more of is blocked the same way.
  assert.match(chat, /<div inert=\{chat\.historyFailed \|\| chat\.tooLong\}[^>]*>\s*<ContextMeter state=\{context\} \/><Composer onSend=\{send\} streaming=\{chat\.streaming\}[^\n]*\/>\s*<\/div>/);
});

test('the error that says why stays above the composer while the history has failed', () => {
  // #311: the too-long note takes this place when the server will not save more; otherwise the error line shows.
  assert.match(chat, /\{chat\.tooLong \? \([\s\S]*?\) : chat\.saveError && <p role="status"[^>]*>\{chat\.saveError\}<\/p>\}\s*\n\s*<div className="dock/);
});

test('a send refused for a failed history load is not silent: the hook sets the error', () => {
  assert.match(hook, /if \(historyFailedRef\.current\) \{ setSaveError\(t\('chat\.loadFailed'\)\); return; \}/);
});
