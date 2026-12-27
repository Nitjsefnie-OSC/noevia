'use strict';
// One chat open in two tabs, every order of actions (two-tabs-play.cjs): a new chat, with a server that knows a message by its text alone. One start state a file: a whole file has 120 seconds, also on a busy machine.
const { everyOrder } = require('./two-tabs-play.cjs');

everyOrder([
  ['the server keeps the replies and knows a message by its text alone', { kept: true, byText: true }],
]);
