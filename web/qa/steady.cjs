'use strict';
// A press on an answer counts only after its button stood still for half a second (src/v2/lib/answer-guard.ts; the lasting answer: a second). A script presses faster
// than any hand: it brings the button into view first, waits, and only then presses.
exports.steady = async (button, ms = 700) => { await button.scrollIntoViewIfNeeded(); await button.page().waitForTimeout(ms); return button; };
