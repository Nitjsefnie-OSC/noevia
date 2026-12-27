'use strict';
// One chat open in two tabs, every order of actions (two-tabs-play.cjs): messages without a time, and the server keeps the replies. One start state a file: a whole file has 120 seconds, also on a busy machine.
const { everyOrder } = require('./two-tabs-play.cjs');

everyOrder([
  ['messages from before they had a time, and the server keeps the replies', { dated: false, kept: true, byText: true }],
]);
