'use strict';
// #1475 / #1477: how long a local reply may think before it must answer.
//
// Thinking and the answer share one output budget (max_tokens). Left uncapped, a Standard reply to
// a counting prompt spent the whole 4,096 cap on reasoning and returned no answer (#1477), and a
// Low reply, sent only as a prompt hint on this route, thought for minutes (#1475). So on the local
// engine every effort level has a thinking cap, the output budget grows where the context allows,
// and the answer always keeps MIN_ANSWER_TOKENS of room. When a streamed reply passes its thinking
// cap before it has written any answer or tool call, the reasoning stream is cut and the same
// request is sent again, with a system note asking for the final answer (thinking switched off
// where the template has a native switch; see reasoning-effort.cjs forcedAnswerBody).
//
// Tokens are estimated at CHARS_PER_TOKEN characters. The cut lands before the SSE chunk that
// crosses the cap, so the cap is exact up to that estimate.

const THINKING_CAP_TOKENS = Object.freeze({ low: 512, default: 2048, high: 4096 });
const MIN_ANSWER_TOKENS = 1024;
const OUTPUT_CAP_MAX = 8192;
const OUTPUT_CONTEXT_SHARE = 0.25;
// 2.5 (#3534): a live reasoning stream measured about 2.9; erring early lets the cap cut before the engine's max_tokens.
const CHARS_PER_TOKEN = 2.5;
// Sent to the reader at the cut, before the forced-answer request runs (#1585). It starts with a newline,
// so a forwarded chunk that ended mid-line is closed off and the retry's first `data:` line is not glued
// onto it; and the idle limit (chat.cjs withIdleLimit) restarts its clock on it, because the new request may
// re-prefill the whole prompt before it sends a byte.
const CUT_MARK = new TextEncoder().encode('\n\n: thinking cap reached; answer requested\n\n');
function isCutMark(chunk) {
  return chunk instanceof Uint8Array && chunk.length === CUT_MARK.length && CUT_MARK.every((byte, i) => chunk[i] === byte);
}
const FORCED_ANSWER = 'Your thinking budget for this reply is used up. Write the final answer now, concisely and completely, without further reasoning. Do not call tools.';

// #3570: the cap is for the whole reply, not for each model round. A reply with tool rounds is several
// requests; each used to start again from the full cap, so three tool rounds could think three times
// (a news question thought ~800 tokens over 3 rounds before its first word, 64 s). A later round gets
// what the earlier rounds left, never less than this floor, which keeps it above 0 (a cap of 0 means "no
// room to think", and with tools that leaves the request uncapped, see reasoning-effort.cjs).
const MIN_ROUND_THINKING_TOKENS = 64;
// What earlier rounds spent is counted at 4 characters a token, as noevia-rs does (crates/chat-turn cap.rs
// SPENT_CHARS_PER_TOKEN): the executors give a later round the same number. The cap's own cut uses CHARS_PER_TOKEN.
const SPENT_CHARS_PER_TOKEN = 4;

/** Thinking tokens a later round may still use: `cap` less what the reply's earlier rounds wrote (`spentChars`
 *  of reasoning), at least MIN_ROUND_THINKING_TOKENS but never more than `cap`. null (no cap) and 0 stay as they are. */
function remainingThinkingCap(cap, spentChars) {
  if (cap === null || cap === undefined || cap === 0) return cap;
  const spent = Math.ceil(Math.max(0, Number(spentChars) || 0) / SPENT_CHARS_PER_TOKEN);
  return Math.min(cap, Math.max(MIN_ROUND_THINKING_TOKENS, cap - spent));
}

/** Output budget (max_tokens) for a context of `limit` tokens: a quarter of it, at most 8,192. */
function outputBudget(limit) {
  return Math.min(OUTPUT_CAP_MAX, Math.floor(limit * OUTPUT_CONTEXT_SHARE));
}

/** Thinking tokens allowed at `effort` in a reply with this output budget. The rest is the answer's. */
function thinkingCap(effort, budget) {
  const cap = Object.prototype.hasOwnProperty.call(THINKING_CAP_TOKENS, effort) ? THINKING_CAP_TOKENS[effort] : THINKING_CAP_TOKENS.default;
  return Math.max(0, Math.min(cap, budget - MIN_ANSWER_TOKENS));
}

// A reader over a fetch body, or over any async-iterable body (the chat tests and some hosted
// clients hand one over): read() resolves { done, value }, cancel() ends the source.
function readerOf(body) {
  if (typeof body.getReader === 'function') return body.getReader();
  const iterator = body[Symbol.asyncIterator]();
  return { read: () => iterator.next(), cancel: async (reason) => { await iterator.return?.(reason); } };
}

/**
 * Wraps a streamed chat response. It passes through until the reasoning in it passes `cap` tokens
 * while it has no answer or tool text yet; then the upstream is cancelled, `onCut` runs, `retry()`
 * (a Promise<Response> for the forced-answer request) is streamed in its place, and a failed retry
 * errors the stream rather than ending it quietly. A stream that ends (or sends [DONE]) with
 * reasoning only is treated the same way once (#1477); `onCut(reason)` gets 'cap' or 'no-answer'.
 */
function capReasoning(response, { cap, retry, onCut = () => {} }) {
  const limitChars = Math.floor(cap * CHARS_PER_TOKEN);
  const decoder = new TextDecoder();
  let reader = readerOf(response.body);
  let buffer = '', reasoningChars = 0, liveTokens = null, answered = false, forced = false, ended = false;

  // Reads the complete SSE lines in `value`; true when this chunk takes the reasoning past the cap.
  function overCap(value) {
    buffer += decoder.decode(value, { stream: true });
    let at;
    while ((at = buffer.indexOf('\n')) !== -1) {
      const line = buffer.slice(0, at).trim();
      buffer = buffer.slice(at + 1);
      if (!line.startsWith('data:')) continue;
      if (line.slice(5).trim() === '[DONE]') { ended = true; continue; }
      let frame, delta;
      try { frame = JSON.parse(line.slice(5).trim()); delta = frame?.choices?.[0]?.delta; } catch { continue; }
      // The engine's own token count, when the stream carries one, stands in for the character estimate (#3534).
      for (const n of [frame?.usage?.completion_tokens, frame?.timings?.predicted_n]) {
        if (Number.isSafeInteger(n) && n >= 0) { liveTokens = liveTokens === null ? n : Math.max(liveTokens, n); break; }
      }
      if (!delta) continue;
      if (delta.content || (Array.isArray(delta.tool_calls) && delta.tool_calls.length)) answered = true;
      const rc = typeof delta.reasoning_content === 'string' && delta.reasoning_content.length ? delta.reasoning_content : '';
      const r = typeof delta.reasoning === 'string' && delta.reasoning.length ? delta.reasoning : '';
      if (rc && r) reasoningChars += rc === r ? rc.length : rc.length + r.length;
      else if (rc) reasoningChars += rc.length;
      else if (r) reasoningChars += r.length;
    }
    if (answered) return false;
    // A live count of 0 (some providers send it on every chunk) is not a measurement: the estimate decides then.
    return liveTokens > 0 ? liveTokens > cap : reasoningChars > limitChars;
  }

  let retryDue = false;
  const body = new ReadableStream({
    async pull(controller) {
      for (;;) {
        if (retryDue) {
          retryDue = false;
          try {
            const next = await retry();
            if (!next.ok || !next.body) throw Error(`The forced answer request failed (HTTP ${next.status}). Try again.`);
            reader = readerOf(next.body);
          } catch (error) { controller.error(error); return; }
        }
        let read;
        try { read = await reader.read(); } catch (error) { controller.error(error); return; }
        // #1477: a stream that ends with reasoning and no answer or tool call (a small model can
        // stop after a few seconds of thought, far under its cap) gets the same one forced answer.
        const reasoningOnly = () => !forced && !answered && reasoningChars > 0;
        if (read.done) {
          if (!reasoningOnly()) { controller.close(); return; }
          forced = true; onCut('no-answer'); retryDue = true; controller.enqueue(CUT_MARK); return;
        }
        if (forced) { controller.enqueue(read.value); return; }
        if (overCap(read.value)) {
          forced = true;
          await reader.cancel().catch(() => {});
          onCut('cap');
          retryDue = true;
          controller.enqueue(CUT_MARK);
          return;
        }
        if (ended && reasoningOnly()) {
          // The [DONE] of a reasoning-only reply is held back, so the reader does not stop before
          // the answer: everything before it is passed on, then the answer is requested.
          const text = decoder.decode(read.value);
          const at = text.search(/^data:\s*\[DONE\]/m);
          if (at > 0) controller.enqueue(new TextEncoder().encode(text.slice(0, at)));
          forced = true;
          await reader.cancel().catch(() => {});
          onCut('no-answer');
          retryDue = true;
          controller.enqueue(CUT_MARK);
          return;
        }
        controller.enqueue(read.value);
        return;
      }
    },
    cancel(reason) { return reader.cancel(reason); },
  });
  return new Response(body, { status: response.status, headers: response.headers });
}

module.exports = { CUT_MARK, isCutMark, THINKING_CAP_TOKENS, MIN_ANSWER_TOKENS, OUTPUT_CAP_MAX, OUTPUT_CONTEXT_SHARE, CHARS_PER_TOKEN, FORCED_ANSWER, outputBudget, thinkingCap, MIN_ROUND_THINKING_TOKENS, SPENT_CHARS_PER_TOKEN, remainingThinkingCap, capReasoning };
