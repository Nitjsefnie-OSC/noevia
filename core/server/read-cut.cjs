'use strict';
// noevia#2907, behind NOEVIA_INAPP_CLIP_SAFE=1 (off by default; the same switch as the in-app
// tools' clipProject, #2853/#2854, and the Rust front's reads, crates/document-read
// pair_safe_end): a read cut never ends on the first half of a surrogate pair, so a reply never
// holds a lone half and the offset it names starts at the pair. Read per call.
const clipSafe = () => process.env.NOEVIA_INAPP_CLIP_SAFE === '1';

// Where a cut of `s` from `from` ending at `to` ends: one unit earlier when the switch is on, the
// cut is before the end of the text, the piece keeps at least one unit and its last unit is a high
// surrogate (charCodeAt, whatever follows it). Otherwise `to`, today's cut.
function pairSafeEnd(s, from, to, safe = clipSafe()) {
  // A content that is not a string keeps today's path (and today's error), whatever the switch.
  if (!safe || typeof s !== 'string' || !(to < s.length) || to <= from + 1) return to;
  const last = s.charCodeAt(to - 1);
  return last >= 0xd800 && last <= 0xdbff ? to - 1 : to;
}

module.exports = { clipSafe, pairSafeEnd };
