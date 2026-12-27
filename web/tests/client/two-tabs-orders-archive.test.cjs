'use strict';
// One chat open in two tabs, every order of actions (two-tabs-play.cjs): a chat whose oldest messages are in the archive. One start state a file: a whole file has 120 seconds, also on a busy machine.
const { everyOrder } = require('./two-tabs-play.cjs');

everyOrder([
  ['the first question is archived meanwhile', { archived: 2, kept: true }],
]);
