'use strict';
// #4745: the title request cut the message at 600 units and the reply at 1200, between the two halves of an emoji
// too, so the request held a lone high surrogate before the ellipsis. Synthetic text only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { titleMessages } = require('./chat-title.cjs');

const prompt = (message, reply) => titleMessages(message, reply)[1].content;

test('#4745: an emoji on the cut of the message or the reply is left out whole', () => {
  assert.equal(prompt(`${'m'.repeat(599)}😀 tail`, `${'r'.repeat(1199)}😀 tail`), prompt(`${'m'.repeat(599)}…`, `${'r'.repeat(1199)}…`));
});

test('#4745: well-formed text gives a well-formed request wherever the cut falls', () => {
  for (let before = 0; before <= 3; before += 1) {
    const text = `${'a'.repeat(before)}${'😀'.repeat(700)}`;
    assert.ok(prompt(text, text).isWellFormed(), `${before} letters before`);
  }
});
