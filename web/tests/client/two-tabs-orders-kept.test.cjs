'use strict';
// One chat open in two tabs, every order of actions (two-tabs-play.cjs): a new chat, and the server keeps the replies. One start state a file: a whole file has 120 seconds, also on a busy machine.
const { everyOrder } = require('./two-tabs-play.cjs');

everyOrder([
  ['the server keeps the replies', { kept: true }],
]);
