'use strict';
// One chat open in two tabs, every order of actions (two-tabs-play.cjs): messages that share a mark, and the server keeps the replies. One start state a file: a whole file has 120 seconds, also on a busy machine.
const { everyOrder } = require('./two-tabs-play.cjs');

everyOrder([
  ['every message has the same mark, and the server keeps the replies', { twins: true, kept: true }],
]);
