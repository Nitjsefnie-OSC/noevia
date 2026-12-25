#!/usr/bin/env node
'use strict';
// A made-up listening service for the tests and the stub server: the format of the real one (integrations/dictation/README.md in
// the novie repository at 5a63f701475f), no model, no network. It takes one
// request on stdin, as the program behind `ssh` does, and answers one line.
//
//   node made-up-ear.cjs <folder>     <folder>/mode: ok | silence | busy | no_room | broken | new_code | early | cut | quiet | odd | update | slow
//                                     <folder>/heard: one line for each request, its first line and how many bytes of sound came
const fs = require('node:fs');
const path = require('node:path');

const LONGEST = 120 * 16000 * 2;
const WORDS = 'Novi, water the lemon tree.';

/** The answer to a whole request. Silence has no words, as with the real one. */
function answer(head, sound) {
  const say = (more) => ({ v: 1, id: head.id ?? null, ...more });
  if (head.v !== 1 || head.do !== 'hear' || !Number.isInteger(head.bytes) || head.bytes <= 0 || head.bytes % 2 || head.bytes !== sound.length) return say({ event: 'error', code: 'bad_request' });
  if (head.bytes > LONGEST) return say({ event: 'error', code: 'too_long' });
  return say({ event: 'text', text: sound.some((b) => b !== 0) ? WORDS : '', seconds: head.bytes / 32000 });
}

module.exports = { answer, LONGEST, WORDS };

if (require.main === module) {
  const dir = process.argv[2];
  const mode = (() => { try { return fs.readFileSync(path.join(dir, 'mode'), 'utf8').trim(); } catch { return 'ok'; } })();
  let all = Buffer.alloc(0), done = false;
  const out = (line, then = () => process.exit(0)) => { done = true; process.stdout.write(line, then); };
  const look = () => {
    const end = all.indexOf(10);
    if (done || end === -1) return;
    const head = JSON.parse(all.subarray(0, end)), sound = all.subarray(end + 1);
    const no = (code) => out(`${JSON.stringify({ v: 1, id: head.id, event: 'error', code })}\n`);
    if (mode === 'early') { no('busy'); return; }
    if (sound.length < head.bytes) return;
    fs.appendFileSync(path.join(dir, 'heard'), `${JSON.stringify({ ...head, came: sound.length })}\n`);
    const good = answer(head, sound);
    if (mode === 'busy' || mode === 'no_room' || mode === 'broken' || mode === 'new_code') no(mode);
    else if (mode === 'silence') out(`${JSON.stringify({ ...good, text: '' })}\n`);
    else if (mode === 'cut') out(JSON.stringify(good).slice(0, 20));
    else if (mode === 'odd') out('words without a form\n');
    else if (mode === 'update') out(`${JSON.stringify({ ...good, v: 2 })}\n`);
    else if (mode === 'quiet') { done = true; setTimeout(() => {}, 60000); }
    else if (mode === 'slow') { done = true; setTimeout(() => out(`${JSON.stringify(good)}\n`), 1500); }
    else out(`${JSON.stringify(good)}\n`);
  };
  process.stdin.on('data', (d) => { all = Buffer.concat([all, d]); look(); });
}
