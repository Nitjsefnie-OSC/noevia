'use strict';
// One chat open in two tabs, every order of actions (two-tabs-play.cjs): each save moves the oldest messages to the archive. One start state a file: a whole file has 120 seconds, also on a busy machine.
const { everyOrder } = require('./two-tabs-play.cjs');

everyOrder([
  ['each save moves the oldest messages to the archive', { limit: 5 }],
]);
