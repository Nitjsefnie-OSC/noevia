'use strict';
// #3567: detect when an answering model repeats the user's message word for word
// (observed on Auto after a decision-model timeout) instead of answering it.
// Mirrors rs/crates/chat-turn/src/echo.rs (verified by core/tests/fixtures/prompt-echo-3567.v1.json).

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
  'echo the',
  'say back',
  'copy verbatim',
  'quote back',
  'word for word',
]);

// Explicit shared Unicode whitespace classification matching rs/crates/chat-turn/src/echo.rs
// so Node and Rust agree on \u0085 (NEL), \uFEFF (BOM), and all other space/break characters.
function isLineBreak(cp) {
  return cp === 0x0a || cp === 0x0d || cp === 0x85 || cp === 0x2028 || cp === 0x2029;
}

function isHorizontalSpace(cp) {
  return cp === 0x20
    || cp === 0x09
    || cp === 0x0b
    || cp === 0x0c
    || cp === 0xa0
    || cp === 0x1680
    || (cp >= 0x2000 && cp <= 0x200a)
    || cp === 0x202f
    || cp === 0x205f
    || cp === 0x3000
    || cp === 0xfeff;
}

function isAnySpace(cp) {
  return isLineBreak(cp) || isHorizontalSpace(cp);
}

function trimWith(s, pred) {
  const chars = [...s];
  let start = 0;
  let end = chars.length;
  while (start < end && pred(chars[start].codePointAt(0))) start++;
  while (end > start && pred(chars[end - 1].codePointAt(0))) end--;
  return chars.slice(start, end).join('');
}

function normalizeLineBreaks(s) {
  let out = '';
  const chars = [...s];
  for (let i = 0; i < chars.length; i++) {
    const cp = chars[i].codePointAt(0);
    if (cp === 0x0d) {
      out += '\n';
      if (i + 1 < chars.length && chars[i + 1].codePointAt(0) === 0x0a) i++;
    } else if (isLineBreak(cp)) {
      out += '\n';
    } else {
      out += chars[i];
    }
  }
  return out;
}

function countLeadingBackticks(s) {
  let n = 0;
  while (n < s.length && s[n] === '`') n++;
  return n;
}

// Strip at most ONE outer fenced code block, and only when the entire string is a single
// fenced block (no interior fence delimiter line with >= opening backticks).
function stripOuterFence(s) {
  const lines = s.split('\n');
  if (lines.length < 2) return s;
  const open = lines[0];
  const fenceLen = countLeadingBackticks(open);
  if (fenceLen < 3) return s;
  if (open.slice(fenceLen).includes('`')) return s;

  const closeTrimmed = trimWith(lines[lines.length - 1], isHorizontalSpace);
  if (closeTrimmed.length < fenceLen || countLeadingBackticks(closeTrimmed) !== closeTrimmed.length) {
    return s;
  }

  for (let i = 1; i < lines.length - 1; i++) {
    const lineTrimmed = trimWith(lines[i], isHorizontalSpace);
    if (countLeadingBackticks(lineTrimmed) >= fenceLen) {
      return s;
    }
  }

  return trimWith(lines.slice(1, -1).join('\n'), isAnySpace);
}

function collapseHorizontalRunsPerLine(s) {
  const lines = s.split('\n');
  const outLines = [];
  for (const line of lines) {
    let out = '';
    let inSpace = false;
    for (const ch of line) {
      if (isHorizontalSpace(ch.codePointAt(0))) {
        if (!inSpace) {
          out += ' ';
          inSpace = true;
        }
      } else {
        out += ch;
        inSpace = false;
      }
    }
    // Strip trailing horizontal space on each line, while preserving leading indentation
    // (collapsed to a single space) so indented lines never equal unindented lines.
    if (out.endsWith(' ')) out = out.slice(0, -1);
    outLines.push(out);
  }
  return outLines.join('\n');
}

function normalize(text) {
  if (typeof text !== 'string') return '';
  const unified = normalizeLineBreaks(text);
  const trimmed = trimWith(unified, isAnySpace);
  if (!trimmed) return '';
  const unfenced = stripOuterFence(trimmed);
  if (!unfenced) return '';
  return collapseHorizontalRunsPerLine(unfenced);
}

function toAsciiLower(s) {
  return s.replace(/[A-Z]/g, (c) => String.fromCharCode(c.charCodeAt(0) + 32));
}

function requestsVerbatimRepeat(normUser) {
  const lower = toAsciiLower(normUser).replace(/\n+/g, ' ');
  return REPEAT_REQUEST_PHRASES.some((phrase) => lower.includes(phrase));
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
  stripOuterFence,
  normalize,
  requestsVerbatimRepeat,
  isUserMessageEcho,
};
