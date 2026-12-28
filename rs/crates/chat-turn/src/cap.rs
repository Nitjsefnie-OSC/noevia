//! The local engine's thinking cap on a streamed reply: noevia-core `thinking-budget.cjs`
//! `capReasoning` (#1475, #1477, #1585), as a state machine the round driver feeds chunk by chunk.
//!
//! While the reply has written no answer and no tool call, its reasoning is counted (UTF-16 units of
//! `reasoning_content` / `reasoning`, at 2.5 per token, #3534). A chunk that takes it past the cap is not
//! passed on: the stream is cut and the answer is asked for (the driver sends the forced-answer
//! request). A reply that ends, or reaches its `[DONE]`, with reasoning and nothing else gets the same
//! one forced answer. After a cut every chunk passes as it is. Between the two streams the reader gets
//! [`CUT_MARK`], which closes a line left open and restarts the idle clock.

use std::ops::ControlFlow;

use js_json::{wtf16, JValue};

use crate::sse::{Lines, Utf8Stream};

/// Characters per token for the cap, in tenths (2.5). Measured on a live reasoning stream at about 2.9;
/// the estimate errs early so the cap cuts before the engine's own max_tokens does (#3534).
pub const CHARS_PER_TOKEN_TENTHS: u64 = 25;
/// #3570: [`remaining_cap`] still counts what earlier rounds spent at four characters a token, as before #3534 (Node
/// has no budget sharing, and the recorded turns pin the caps a later round is sent).
pub const SPENT_CHARS_PER_TOKEN: u64 = 4;
/// thinking-budget.cjs CUT_MARK.
pub const CUT_MARK: &[u8] = b"\n\n: thinking cap reached; answer requested\n\n";
pub const CUT_FOR_CAP: &str =
    "Thinking reached its budget, so the answer was written without further reasoning.";
pub const CUT_FOR_NO_ANSWER: &str =
    "The model stopped after thinking without an answer, so the answer was requested again.";

/// #3570: a later round never gets less than this many thinking tokens (thinking-budget.cjs
/// `MIN_ROUND_THINKING_TOKENS`), which also keeps it above 0 (a cap of 0 means "no room to think").
pub const MIN_ROUND_THINKING_TOKENS: u64 = 64;

/// #3570: the thinking cap is one budget for the whole reply, not one per model round. A round gets the
/// cap less what the reply's earlier rounds wrote (`spent_chars` of reasoning, UTF-16 units), at least
/// [`MIN_ROUND_THINKING_TOKENS`] but never more than the cap. `None` (no cap) and `Some(0)` stay as they
/// are, and the first round (nothing spent) has the whole cap, so a turn with no tools or one round is
/// unchanged. Twin of thinking-budget.cjs `remainingThinkingCap`.
pub fn remaining_cap(cap: Option<u64>, spent_chars: u64) -> Option<u64> {
    let cap = cap?;
    if cap == 0 {
        return Some(0);
    }
    let spent = spent_chars.div_ceil(SPENT_CHARS_PER_TOKEN);
    Some(cap.min(MIN_ROUND_THINKING_TOKENS.max(cap.saturating_sub(spent))))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    /// The reasoning passed the cap.
    Cap,
    /// The reply ended with reasoning only.
    NoAnswer,
}

impl Cut {
    /// The warning the turn shows at the cut.
    pub fn warning(self) -> &'static str {
        match self {
            Cut::Cap => CUT_FOR_CAP,
            Cut::NoAnswer => CUT_FOR_NO_ANSWER,
        }
    }
}

/// What the reader gets for one step of the upstream stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// These bytes, as they came (or the part of a chunk before a held-back `[DONE]`).
    Pass(Vec<u8>),
    /// The stream ends here.
    End,
    /// Pass `before` (if any), then stop reading this stream: the answer is requested.
    Cut { cut: Cut, before: Option<Vec<u8>> },
}

#[derive(Debug, Clone)]
pub struct Cap {
    cap_tokens: u64,
    limit_chars: u64,
    decoder: Utf8Stream,
    lines: Lines,
    reasoning_chars: u64,
    /// The engine's own count of the tokens written so far (`usage.completion_tokens` or `timings.predicted_n`
    /// on a frame), when the stream carries one: it is used in place of the character estimate (#3534).
    live_tokens: Option<u64>,
    answered: bool,
    forced: bool,
    ended: bool,
}

impl Cap {
    pub fn new(cap_tokens: u64) -> Self {
        Cap {
            cap_tokens,
            limit_chars: cap_tokens.saturating_mul(CHARS_PER_TOKEN_TENTHS) / 10,
            decoder: Utf8Stream::new(),
            lines: Lines::new(),
            reasoning_chars: 0,
            live_tokens: None,
            answered: false,
            forced: false,
            ended: false,
        }
    }

    /// Whether the cut has happened (the forced answer's stream passes untouched).
    pub fn forced(&self) -> bool {
        self.forced
    }

    fn reasoning_only(&self) -> bool {
        !self.forced && !self.answered && self.reasoning_chars > 0
    }

    fn release_buffers(&mut self) {
        self.lines.clear_and_shrink();
        let _ = self.decoder.finish();
    }

    fn exceeds_cap(&self) -> bool {
        if self.answered {
            return false;
        }
        // A live count of 0 (some providers send it on every chunk) is not a measurement: the estimate decides.
        match self.live_tokens {
            Some(n) if n > 0 => n > self.cap_tokens,
            _ => self.reasoning_chars > self.limit_chars,
        }
    }

    // `overCap(value)`: reads the complete lines of `chunk`; true when it takes the reasoning past the cap.
    // Reuses bounded O(N) `Lines::feed_bounded_raw_each` so thinking-capped streams never do quadratic
    // prefix recopying or unbounded line buffering before `Turn::feed` runs.
    fn over_cap(&mut self, chunk: &[u8]) -> bool {
        let _ = self
            .lines
            .feed_bounded_raw_each(&mut self.decoder, chunk, |payload| {
                if payload == "[DONE]" {
                    self.ended = true;
                    return ControlFlow::Continue(());
                }
                let Ok(frame) = wtf16::parse(payload) else {
                    return ControlFlow::Continue(());
                };
                if let Some(n) = live_count(frame.get("usage").get("completion_tokens"))
                    .or_else(|| live_count(frame.get("timings").get("predicted_n")))
                {
                    self.live_tokens = Some(self.live_tokens.map_or(n, |m| m.max(n)));
                }
                let delta = first_delta(&frame);
                if !delta.is_object() {
                    return ControlFlow::Continue(());
                }
                let tool_calls = matches!(delta.get("tool_calls"), JValue::Arr(t) if !t.is_empty());
                if delta.get("content").truthy() || tool_calls {
                    self.answered = true;
                    return ControlFlow::Break(());
                }
                let rc = delta
                    .get("reasoning_content")
                    .as_str()
                    .filter(|t| !t.is_empty());
                let r = delta.get("reasoning").as_str().filter(|t| !t.is_empty());
                let added: u64 = match (rc, r) {
                    (Some(a), Some(b)) if a == b => {
                        u64::try_from(wtf16::len(a)).unwrap_or(u64::MAX)
                    }
                    (Some(a), Some(b)) => u64::try_from(wtf16::len(a))
                        .unwrap_or(u64::MAX)
                        .saturating_add(u64::try_from(wtf16::len(b)).unwrap_or(u64::MAX)),
                    (Some(a), None) => u64::try_from(wtf16::len(a)).unwrap_or(u64::MAX),
                    (None, Some(b)) => u64::try_from(wtf16::len(b)).unwrap_or(u64::MAX),
                    (None, None) => 0,
                };
                if added > 0 {
                    self.reasoning_chars = self.reasoning_chars.saturating_add(added);
                }
                ControlFlow::Continue(())
            });
        if self.answered {
            self.release_buffers();
            return false;
        }
        self.exceeds_cap()
    }

    /// One read of the stream: `Some(chunk)`, or `None` at its end.
    pub fn step(&mut self, read: Option<&[u8]>) -> Step {
        let Some(chunk) = read else {
            if !self.reasoning_only() {
                return Step::End;
            }
            self.forced = true;
            self.release_buffers();
            return Step::Cut {
                cut: Cut::NoAnswer,
                before: None,
            };
        };
        if self.forced || self.answered {
            return Step::Pass(chunk.to_vec());
        }
        if self.over_cap(chunk) {
            self.forced = true;
            self.release_buffers();
            return Step::Cut {
                cut: Cut::Cap,
                before: None,
            };
        }
        if self.ended && self.reasoning_only() {
            // The [DONE] of a reasoning-only reply is held back; what came before it is passed on.
            let text = String::from_utf8_lossy(chunk);
            let before = done_line(&text)
                .filter(|at| *at > 0)
                .and_then(|at| text.as_bytes().get(..at).map(<[u8]>::to_vec));
            self.forced = true;
            self.release_buffers();
            return Step::Cut {
                cut: Cut::NoAnswer,
                before,
            };
        }
        Step::Pass(chunk.to_vec())
    }
}

/// A token count a frame reports, as Node reads it: a JSON number that is a whole, safe integer, zero or more.
/// Strings (`""`, `"5000"`), booleans and the rest are ignored, not coerced.
fn live_count(v: &JValue) -> Option<u64> {
    let JValue::Num(x) = v else {
        return None;
    };
    // An f64 that is a whole, safe, non-negative number: the cast is exact.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (x.is_finite() && x.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(x))
        .then_some(*x as u64)
}

/// `evt?.choices?.[0]?.delta`: an array's first item, or an object's `"0"` key, as JS reads `[0]`.
pub fn first_delta(frame: &JValue) -> &JValue {
    match frame.get("choices") {
        JValue::Arr(c) => c.first().map_or(&JValue::Undefined, |c| c.get("delta")),
        o @ JValue::Obj(_) => o.get("0").get("delta"),
        _ => &JValue::Undefined,
    }
}

/// `text.search(/^data:\s*\[DONE\]/m)`: the byte offset of the first line that starts with it. (JS `\s*`
/// may also cross a line break between `data:` and `[DONE]`; no engine writes that, and this does
/// not match it: a named difference with no recorded case.)
fn done_line(text: &str) -> Option<usize> {
    let mut at = 0;
    for line in text.split_inclusive(['\n', '\r', '\u{2028}', '\u{2029}']) {
        if let Some(rest) = line.strip_prefix("data:") {
            if rest
                .trim_start_matches(crate::js::is_js_space)
                .starts_with("[DONE]")
            {
                return Some(at);
            }
        }
        at += line.len();
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn frame(delta: &str) -> Vec<u8> {
        format!("data: {{\"choices\":[{{\"delta\":{delta}}}]}}\n\n").into_bytes()
    }

    #[test]
    fn a_later_round_gets_what_the_earlier_rounds_left_with_a_floor_never_above_the_cap() {
        let chars = |tokens: u64| tokens * SPENT_CHARS_PER_TOKEN;
        assert_eq!(
            remaining_cap(Some(512), 0),
            Some(512),
            "the first round has the whole cap"
        );
        assert_eq!(remaining_cap(Some(512), chars(252)), Some(260));
        assert_eq!(
            remaining_cap(Some(512), chars(504)),
            Some(MIN_ROUND_THINKING_TOKENS),
            "nearly spent: the floor"
        );
        assert_eq!(
            remaining_cap(Some(512), chars(5000)),
            Some(MIN_ROUND_THINKING_TOKENS),
            "overspent: the floor, never 0"
        );
        assert_eq!(
            remaining_cap(Some(40), chars(30)),
            Some(40),
            "a cap below the floor stays at the cap"
        );
        assert_eq!(
            remaining_cap(Some(0), chars(10)),
            Some(0),
            "0 (no room to think) stays 0"
        );
        assert_eq!(remaining_cap(None, chars(10)), None, "no cap stays no cap");
        assert_eq!(
            remaining_cap(Some(512), 1),
            Some(511),
            "a started token counts"
        );
    }

    /// #3570: three rounds that each want to think for ever, every one handed what the earlier ones left, write no
    /// more than the one budget in total (plus the floor the two later rounds keep), where each with the whole cap
    /// wrote three times as much.
    #[test]
    fn three_rounds_never_think_more_than_one_budget_in_total() {
        let budget = 512u64;
        let line = "x".repeat(100);
        let delta = format!(r#"{{"reasoning_content":"{line}"}}"#);
        let write = |round_cap: Option<u64>| -> u64 {
            let mut cap = Cap::new(round_cap.unwrap());
            let mut written = 0u64;
            for _ in 0..200 {
                match cap.step(Some(&frame(&delta))) {
                    Step::Pass(_) => written += 100,
                    _ => break,
                }
            }
            written
        };
        let (mut spent, mut each) = (0u64, 0u64);
        for _ in 0..3 {
            spent += write(remaining_cap(Some(budget), spent));
            each += write(Some(budget));
        }
        let allowed = (budget + 2 * MIN_ROUND_THINKING_TOKENS) * SPENT_CHARS_PER_TOKEN;
        assert!(
            spent <= allowed,
            "one budget across the rounds: {spent} chars, at most {allowed}"
        );
        assert!(each > allowed, "per-round caps write three budgets: {each}");
    }

    #[test]
    fn reasoning_past_the_cap_is_cut_before_the_chunk_that_crosses_it() {
        let mut cap = Cap::new(2);
        assert_eq!(
            cap.step(Some(&frame(r#"{"reasoning_content":"1234"}"#))),
            Step::Pass(frame(r#"{"reasoning_content":"1234"}"#))
        );
        assert_eq!(
            cap.step(Some(&frame(r#"{"reasoning":"56789"}"#))),
            Step::Cut {
                cut: Cut::Cap,
                before: None
            }
        );
        assert!(cap.forced());
        assert_eq!(cap.step(Some(b"x")), Step::Pass(b"x".to_vec()));
        assert_eq!(cap.step(None), Step::End);
    }

    #[test]
    fn an_answer_lifts_the_cap_and_reasoning_only_asks_once() {
        let mut cap = Cap::new(1);
        cap.step(Some(&frame(r#"{"content":"a"}"#)));
        assert!(matches!(
            cap.step(Some(&frame(r#"{"reasoning":"long reasoning"}"#))),
            Step::Pass(_)
        ));
        assert_eq!(cap.step(None), Step::End);
        let mut only = Cap::new(100);
        only.step(Some(&frame(r#"{"reasoning":"x"}"#)));
        assert_eq!(
            only.step(None),
            Step::Cut {
                cut: Cut::NoAnswer,
                before: None
            }
        );
    }

    #[test]
    fn choices_as_an_object_are_read_as_js_reads_index_zero() {
        let frame = js_json::parse(r#"{"choices":{"0":{"delta":{"content":"a"}}}}"#).unwrap();
        assert_eq!(first_delta(&frame).get("content").as_str(), Some("a"));
        let none = js_json::parse(r#"{"choices":"x"}"#).unwrap();
        assert!(matches!(first_delta(&none), JValue::Undefined));
    }

    #[test]
    fn a_reasoning_only_done_is_held_back() {
        let mut cap = Cap::new(100);
        cap.step(Some(&frame(r#"{"reasoning":"x"}"#)));
        let tail = b"data: {\"choices\":[]}\n\ndata: [DONE]\n\n";
        assert_eq!(
            cap.step(Some(tail)),
            Step::Cut {
                cut: Cut::NoAnswer,
                before: Some(b"data: {\"choices\":[]}\n\n".to_vec())
            }
        );
        let mut first = Cap::new(100);
        first.step(Some(&frame(r#"{"reasoning":"x"}"#)));
        assert_eq!(
            first.step(Some(b"data: [DONE]\n\n")),
            Step::Cut {
                cut: Cut::NoAnswer,
                before: None
            }
        );
    }

    #[test]
    fn cap_over_cap_is_linear_on_tiny_no_newline_chunks_and_bounded_on_overflow() {
        let mut cap = Cap::new(512);
        // 16,384 x 256 B = 4 MiB without `\n` (~34 GiB of copies under O(N^2), <50ms under O(N)).
        let piece = vec![b'a'; 256];
        let started = std::time::Instant::now();
        for _ in 0..(crate::sse::MAX_SSE_LINE_BYTES / piece.len()) {
            assert!(matches!(cap.step(Some(&piece)), Step::Pass(_)));
        }
        assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
        assert_eq!(cap.lines.buffered_len(), crate::sse::MAX_SSE_LINE_BYTES);
        // One more byte trips MAX_SSE_LINE_BYTES inside Cap's Lines and frees Cap's buffer.
        assert!(matches!(cap.step(Some(b"x")), Step::Pass(_)));
        assert_eq!(cap.lines.buffered_len(), 0);
        assert_eq!(cap.lines.buffered_capacity(), 0);
    }

    #[test]
    fn cap_releases_buffers_and_short_circuits_once_answered() {
        let mut cap = Cap::new(512);
        assert!(matches!(
            cap.step(Some(&frame(r#"{"reasoning_content":"thinking..."}"#))),
            Step::Pass(_)
        ));
        assert!(matches!(
            cap.step(Some(&frame(r#"{"content":"final answer"}"#))),
            Step::Pass(_)
        ));
        assert_eq!(cap.lines.buffered_len(), 0);
        assert_eq!(cap.lines.buffered_capacity(), 0);
        // After answered == true, even a multi-MiB newline-free chunk passes straight through with 0 buffering.
        let huge = vec![b'z'; 5 * 1024 * 1024];
        assert!(matches!(cap.step(Some(&huge)), Step::Pass(_)));
        assert_eq!(cap.lines.buffered_len(), 0);
        assert_eq!(cap.lines.buffered_capacity(), 0);
        assert_eq!(cap.step(None), Step::End);
    }
}
