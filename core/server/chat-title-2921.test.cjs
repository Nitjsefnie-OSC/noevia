'use strict';
// #2921: a generated title over the 60-unit limit was cut between the two halves of an astral letter, so it ended
// in a lone high surrogate before the ellipsis. Synthetic answers only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { cleanTitle, TITLE_MAX } = require('./chat-title.cjs');

const ASTRAL = '\u{20000}'; // a letter of two UTF-16 units

test('#2921: a title of astral letters is cut between two of them', () => {
  assert.equal(cleanTitle(ASTRAL.repeat(31)), `${ASTRAL.repeat(29)}…`);
});

test('#2921: a well-formed answer gives a well-formed title wherever the cut falls', () => {
  for (let at = 0; at <= TITLE_MAX + 2; at += 1) {
    for (const before of ['a'.repeat(at), `${'a'.repeat(at)},;`, `${'a'.repeat(20)} ${'b'.repeat(at)}`]) {
      const answer = `${before}${ASTRAL}${'c'.repeat(TITLE_MAX)}`;
      const title = cleanTitle(answer);
      assert.ok(title.isWellFormed(), `${JSON.stringify(title)} from ${JSON.stringify(answer)}`);
      assert.ok(title.length <= TITLE_MAX, `${title.length} units from ${JSON.stringify(answer)}`);
    }
  }
});
