'use strict';
// #3567: detect when an answering model repeats the user's message word for word
// (observed on Auto after a decision-model timeout) instead of answering it.
// Mirrors rs/crates/chat-turn/src/echo.rs.

const MIN_USER_CHARS = 24;

const ECHO_RETRY_NOTE = "Your previous response repeated the user's message instead of answering it. Answer the user's request directly without repeating their message.";
const ECHO_FALLBACK_NOTE = 'The model repeated your message instead of answering. Please try again.';

const REPEAT_REQUEST_PHRASES = Object.freeze([
  'repeat back',
  'repeat this',
  'repeat after me',
  'repeat the following',
  'repeat my message',
  'repeat verbatim',
  'echo back',
  'echo this',
  'say back',
  'copy verbatim',
  'quote back',
  'word for word',
]);

const QUOTE_PAIRS = Object.freeze([
  ['"', '"'],
  ["'", "'"],
  ['\u201c', '\u201d'],
  ['\u2018', '\u2019'],
  ['`', '`'],
]);

function stripOuterFence(s) {
  if (!s.startsWith('```') || !s.endsWith('```')) return s;
  const nl = s.indexOf('\n');
  if (nl < 0 || nl >= s.length - 3) return s;
  return s.slice(nl + 1, s.length - 3).trim();
}

function stripOuterQuotes(s) {
  for (const [open, close] of QUOTE_PAIRS) {
    if (s.length >= open.length + close.length + 1 && s.startsWith(open) && s.endsWith(close)) {
      return s.slice(open.length, s.length - close.length).trim();
    }
  }
  return s;
}

function normalize(text) {
  if (typeof text !== 'string') return '';
  let s = text.trim();
  if (!s) return '';
  s = stripOuterFence(s);
  s = stripOuterQuotes(s);
  return s.replace(/\s+/g, ' ').toLowerCase();
}

function requestsVerbatimRepeat(normUser) {
  return REPEAT_REQUEST_PHRASES.some((phrase) => normUser.includes(phrase));
}

function isUserMessageEcho(reply, userMessage) {
  const normUser = normalize(userMessage);
  if ([...normUser].length < MIN_USER_CHARS) return false;
  if (requestsVerbatimRepeat(normUser)) return false;
  const normReply = normalize(reply);
  if (!normReply) return false;
  return normReply === normUser;
}

module.exports = {
  MIN_USER_CHARS,
  ECHO_RETRY_NOTE,
  ECHO_FALLBACK_NOTE,
  normalize,
  requestsVerbatimRepeat,
  isUserMessageEcho,
};
