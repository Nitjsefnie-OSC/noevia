//! Reading a model's event stream as chat.cjs reads it (lines 2072-2153): the bytes decoded as a
//! streaming `TextDecoder` decodes them, split into lines on `\n`, each line trimmed, and only
//! `data:` lines with a payload other than `[DONE]` kept. A line split across chunks keeps its
//! leading fragment until the rest arrives.

use std::ops::ControlFlow;

/// Hard single-line safety cap (bytes of raw decoded UTF-8 text before `\n`, including any
/// trailing `\r` prior to `\r\n` trimming — the only chunk-boundary-invariant definition under
/// `\n` splitting) for [`Lines::feed_bounded`] and [`Lines::feed_bounded_each`].
/// Prevents a pathological newline-free upstream response (for example a minified HTML/JSON error
/// body) from growing the line buffer without bound.
pub const MAX_SSE_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum buffer capacity retained across completed lines before reclaiming excess heap memory.
const BUFFER_RETAIN_CAP: usize = 64 * 1024;

/// Bounded decode window size used by bounded feed methods so a giant single chunk (for example
/// 16 MiB of invalid `0xFF` bytes that expand 3x into `U+FFFD`) only allocates O(64 KiB) per
/// window before hitting `max_line_bytes`.
const DECODE_WINDOW_BYTES: usize = 64 * 1024;

/// Returned by [`Lines::feed_bounded`] / [`Lines::feed_bounded_each`] (and their `*_with`
/// variants) when an incoming SSE line — either completed or still buffered without `\n` —
/// exceeds the configured byte cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SseLineTooLong {
    pub limit_bytes: usize,
    pub line_bytes: usize,
}

impl std::fmt::Display for SseLineTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "SSE line exceeded the {} byte limit ({} bytes)",
            self.limit_bytes, self.line_bytes
        )
    }
}

impl std::error::Error for SseLineTooLong {}

/// A streaming UTF-8 decoder with the WHATWG replacement rules (`new TextDecoder()` with
/// `{ stream: true }`): an incomplete sequence at a chunk's end waits for the next chunk, every
/// maximal invalid subsequence becomes one U+FFFD, and a leading byte-order mark is dropped.
#[derive(Debug, Default, Clone)]
pub struct Utf8Stream {
    pending: Vec<u8>,
    started: bool,
}

impl Utf8Stream {
    pub fn new() -> Self {
        Self::default()
    }

    /// Decodes `chunk`, keeping an unfinished trailing sequence for the next call.
    pub fn decode(&mut self, chunk: &[u8]) -> String {
        let owned;
        let bytes: &[u8] = if self.pending.is_empty() {
            chunk
        } else {
            let mut joined = std::mem::take(&mut self.pending);
            joined.extend_from_slice(chunk);
            owned = joined;
            &owned
        };
        let mut out = String::with_capacity(bytes.len());
        let mut rest: &[u8] = bytes;
        loop {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    break;
                }
                Err(e) => {
                    let (good, after) = rest.split_at(e.valid_up_to());
                    // valid_up_to marks a char boundary of valid UTF-8.
                    out.push_str(std::str::from_utf8(good).unwrap_or_default());
                    match e.error_len() {
                        Some(bad) => {
                            out.push('\u{FFFD}');
                            rest = after.get(bad..).unwrap_or_default();
                        }
                        None => {
                            // The input ends inside a sequence that may still complete.
                            self.pending = after.to_vec();
                            break;
                        }
                    }
                }
            }
        }
        if !self.started && !out.is_empty() {
            self.started = true;
            if let Some(stripped) = out.strip_prefix('\u{FEFF}') {
                return stripped.to_string();
            }
        }
        out
    }

    /// Flushes any unfinished trailing UTF-8 sequence at end-of-stream per WHATWG rules
    /// (`TextDecoder::decode()` without `{ stream: true }`): emits a single `U+FFFD` if
    /// incomplete bytes remain, and resets the decoder so a subsequent stream starts clean.
    pub fn finish(&mut self) -> String {
        let had_pending = !self.pending.is_empty();
        self.pending.clear();
        self.started = false;
        if had_pending {
            "\u{FFFD}".to_string()
        } else {
            String::new()
        }
    }
}

fn extract_payload(line: &str, include_done: bool) -> Option<&str> {
    let line = crate::js::trim(line);
    let payload = line.strip_prefix("data:")?;
    let payload = crate::js::trim(payload);
    (include_done || payload != "[DONE]").then_some(payload)
}

/// The SSE line reader of one model round. The decoder is the exchange's (chat.cjs makes one
/// `TextDecoder` per turn): bytes a round left unfinished, and whether a byte-order mark was seen,
/// carry over into the next round, as there.
#[derive(Debug, Default, Clone)]
pub struct Lines {
    buffer: String,
    poisoned: Option<SseLineTooLong>,
}

impl Lines {
    pub fn new() -> Self {
        Self::default()
    }

    /// Current byte length of the buffered unterminated line fragment.
    #[must_use]
    pub fn buffered_len(&self) -> usize {
        self.buffer.len()
    }

    /// Current allocated capacity in bytes of the internal line buffer.
    #[must_use]
    pub fn buffered_capacity(&self) -> usize {
        self.buffer.capacity()
    }

    /// Releases the internal line buffer back to zero capacity (used when a stream reader
    /// transitions to pass-through or terminates).
    pub(crate) fn clear_and_shrink(&mut self) {
        self.buffer = String::new();
    }

    fn clear_buffer_bounded(&mut self) {
        if self.buffer.capacity() > BUFFER_RETAIN_CAP {
            self.buffer = String::new();
        } else {
            self.buffer.clear();
        }
    }

    fn reject_line(
        &mut self,
        decoder: &mut Utf8Stream,
        limit_bytes: usize,
        line_bytes: usize,
    ) -> SseLineTooLong {
        let err = SseLineTooLong {
            limit_bytes,
            line_bytes,
        };
        self.buffer = String::new();
        let _ = decoder.finish();
        self.poisoned = Some(err);
        err
    }

    /// Single-pass line framing over `chunk`: scans only newly arrived bytes (never rescanning
    /// `self.buffer` when no `\n` arrives) and avoids reallocating the buffered prefix on every
    /// chunk.
    ///
    /// When `max_line_bytes` is `Some(limit)`:
    /// - `chunk` is decoded in bounded `DECODE_WINDOW_BYTES` (64 KiB) slices to cap transient
    ///   memory even on multi-MiB invalid UTF-8 inputs.
    /// - Valid payloads completed before an oversized line or trailing fragment are delivered to
    ///   `on_payload` in order before returning `Err(SseLineTooLong)`.
    /// - Returning `ControlFlow::Break(b)` stops immediately without inspecting later bytes in
    ///   `chunk`.
    /// - On `Err(SseLineTooLong)`, `self.buffer` is freed (`capacity == 0`), `decoder` pending
    ///   state is reset, and `self` is poisoned against further bounded reads.
    fn feed_each_internal<B, F>(
        &mut self,
        decoder: &mut Utf8Stream,
        chunk: &[u8],
        max_line_bytes: Option<usize>,
        include_done: bool,
        mut on_payload: F,
    ) -> Result<ControlFlow<B>, SseLineTooLong>
    where
        F: FnMut(&str) -> ControlFlow<B>,
    {
        if let Some(err) = self.poisoned {
            return Err(err);
        }

        let window_size = if max_line_bytes.is_some() {
            DECODE_WINDOW_BYTES
        } else {
            chunk.len().max(1)
        };
        let mut offset = 0usize;

        loop {
            let end = offset.saturating_add(window_size).min(chunk.len());
            let slice = chunk.get(offset..end).unwrap_or_default();
            offset = end;

            let text = decoder.decode(slice);
            if let Some(first_nl) = text.find('\n') {
                let first_line_len = self.buffer.len().saturating_add(first_nl);
                if let Some(limit) = max_line_bytes {
                    if first_line_len > limit {
                        return Err(self.reject_line(decoder, limit, first_line_len));
                    }
                }

                let first_head = text.get(..first_nl).unwrap_or("");
                if self.buffer.is_empty() {
                    if let Some(payload) = extract_payload(first_head, include_done) {
                        if let ControlFlow::Break(b) = on_payload(payload) {
                            return Ok(ControlFlow::Break(b));
                        }
                    }
                } else {
                    self.buffer.push_str(first_head);
                    let flow = match extract_payload(&self.buffer, include_done) {
                        Some(payload) => on_payload(payload),
                        None => ControlFlow::Continue(()),
                    };
                    self.clear_buffer_bounded();
                    if let ControlFlow::Break(b) = flow {
                        return Ok(ControlFlow::Break(b));
                    }
                }

                let mut rest = text.get(first_nl.saturating_add(1)..).unwrap_or("");
                while let Some(nl) = rest.find('\n') {
                    if let Some(limit) = max_line_bytes {
                        if nl > limit {
                            return Err(self.reject_line(decoder, limit, nl));
                        }
                    }
                    let line = rest.get(..nl).unwrap_or("");
                    if let Some(payload) = extract_payload(line, include_done) {
                        if let ControlFlow::Break(b) = on_payload(payload) {
                            return Ok(ControlFlow::Break(b));
                        }
                    }
                    rest = rest.get(nl.saturating_add(1)..).unwrap_or("");
                }

                if let Some(limit) = max_line_bytes {
                    if rest.len() > limit {
                        return Err(self.reject_line(decoder, limit, rest.len()));
                    }
                }
                if !rest.is_empty() {
                    self.buffer.push_str(rest);
                }
            } else {
                let new_len = self.buffer.len().saturating_add(text.len());
                if let Some(limit) = max_line_bytes {
                    if new_len > limit {
                        return Err(self.reject_line(decoder, limit, new_len));
                    }
                }
                if !text.is_empty() {
                    self.buffer.push_str(&text);
                }
            }

            if offset >= chunk.len() {
                break;
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// The `data:` payloads (trimmed, `[DONE]` left out) completed by `chunk`, in order.
    pub fn feed(&mut self, decoder: &mut Utf8Stream, chunk: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let _ = self.feed_each_internal(decoder, chunk, None, false, |payload| {
            out.push(payload.to_string());
            ControlFlow::<()>::Continue(())
        });
        out
    }

    /// Streams each completed `data:` payload (trimmed, `[DONE]` left out) from `chunk` to
    /// `on_payload` in order while enforcing [`MAX_SSE_LINE_BYTES`].
    ///
    /// Payloads completed before an oversized line or trailing fragment in the same coalesced
    /// chunk are delivered before returning `Err(SseLineTooLong)`. Returning
    /// [`ControlFlow::Break`] stops processing `chunk` immediately (remaining bytes in `chunk`
    /// are not buffered).
    ///
    /// Returning `Err(SseLineTooLong)` is a fatal stream error: the internal buffer is freed
    /// (`capacity == 0`), `decoder` pending bytes are cleared, and this `Lines` instance is
    /// poisoned so subsequent bounded calls return the same error.
    pub fn feed_bounded_each<B, F>(
        &mut self,
        decoder: &mut Utf8Stream,
        chunk: &[u8],
        on_payload: F,
    ) -> Result<ControlFlow<B>, SseLineTooLong>
    where
        F: FnMut(&str) -> ControlFlow<B>,
    {
        self.feed_bounded_each_with(decoder, chunk, MAX_SSE_LINE_BYTES, on_payload)
    }

    /// Like [`Lines::feed_bounded_each`], with a caller-specified single-line byte cap.
    pub fn feed_bounded_each_with<B, F>(
        &mut self,
        decoder: &mut Utf8Stream,
        chunk: &[u8],
        max_line_bytes: usize,
        on_payload: F,
    ) -> Result<ControlFlow<B>, SseLineTooLong>
    where
        F: FnMut(&str) -> ControlFlow<B>,
    {
        self.feed_each_internal(decoder, chunk, Some(max_line_bytes), false, on_payload)
    }

    /// Like [`Lines::feed_bounded_each`], also yielding `[DONE]` payloads for internal callers
    /// such as [`crate::cap::Cap`] that must observe `[DONE]` frames.
    pub(crate) fn feed_bounded_raw_each<B, F>(
        &mut self,
        decoder: &mut Utf8Stream,
        chunk: &[u8],
        on_payload: F,
    ) -> Result<ControlFlow<B>, SseLineTooLong>
    where
        F: FnMut(&str) -> ControlFlow<B>,
    {
        self.feed_each_internal(decoder, chunk, Some(MAX_SSE_LINE_BYTES), true, on_payload)
    }

    /// Like [`Lines::feed`], enforcing [`MAX_SSE_LINE_BYTES`] on every completed and buffered
    /// line so a pathological newline-free upstream response fails cleanly instead of growing
    /// without bound.
    ///
    /// Returning `Err(SseLineTooLong)` is a fatal stream error: `self.buffer` is freed, `decoder`
    /// pending bytes are cleared, and this `Lines` instance is poisoned. Callers that must
    /// observe valid frames preceding an overflow inside the same coalesced chunk should use
    /// [`Lines::feed_bounded_each`].
    pub fn feed_bounded(
        &mut self,
        decoder: &mut Utf8Stream,
        chunk: &[u8],
    ) -> Result<Vec<String>, SseLineTooLong> {
        self.feed_bounded_with(decoder, chunk, MAX_SSE_LINE_BYTES)
    }

    /// Like [`Lines::feed_bounded`], with a caller-specified single-line byte cap.
    pub fn feed_bounded_with(
        &mut self,
        decoder: &mut Utf8Stream,
        chunk: &[u8],
        max_line_bytes: usize,
    ) -> Result<Vec<String>, SseLineTooLong> {
        let mut out = Vec::new();
        let _ = self.feed_bounded_each_with(decoder, chunk, max_line_bytes, |payload| {
            out.push(payload.to_string());
            ControlFlow::<()>::Continue(())
        })?;
        Ok(out)
    }

    /// Flushes any incomplete UTF-8 sequence in `decoder` and any buffered unterminated line at
    /// stream EOF, returning its trimmed `data:` payload (excluding `[DONE]`), if any, and
    /// resetting `decoder` so no trailing bytes bleed into a subsequent round.
    ///
    /// Note: `chat.cjs` drops an unterminated trailing line and reuses one `TextDecoder` across
    /// rounds; callers requiring byte-for-byte `chat.cjs` parity should leave EOF handling as
    /// `chat.cjs` does rather than calling `flush_eof`.
    pub fn flush_eof(&mut self, decoder: &mut Utf8Stream) -> Option<String> {
        let tail = decoder.finish();
        if self.poisoned.is_some() {
            self.clear_and_shrink();
            return None;
        }
        if !tail.is_empty() {
            self.buffer.push_str(&tail);
        }
        if self.buffer.is_empty() {
            self.clear_buffer_bounded();
            return None;
        }
        let payload = extract_payload(&self.buffer, false).map(str::to_string);
        self.clear_buffer_bounded();
        payload
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_character_split_between_chunks_is_carried_over() {
        let bytes = "a\u{1F600}b".as_bytes();
        let mut d = Utf8Stream::new();
        assert_eq!(d.decode(&bytes[..3]), "a");
        assert_eq!(d.decode(&bytes[3..]), "\u{1F600}b");
    }

    #[test]
    fn invalid_bytes_become_one_replacement_each_as_whatwg_says() {
        let mut d = Utf8Stream::new();
        assert_eq!(d.decode(b"a\xffb\xe2\x82c"), "a\u{FFFD}b\u{FFFD}c");
        let mut bom = Utf8Stream::new();
        assert_eq!(bom.decode(b"\xef\xbb\xbfx"), "x");
        assert_eq!(bom.decode("\u{FEFF}y".as_bytes()), "\u{FEFF}y");
    }

    #[test]
    fn many_lines_in_one_chunk_are_read_in_one_pass() {
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        let chunk = "data: x\n".repeat(200_000);
        let started = std::time::Instant::now();
        assert_eq!(l.feed(&mut d, chunk.as_bytes()).len(), 200_000);
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    #[test]
    fn lines_keep_their_fragment_and_skip_what_is_not_data() {
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        assert!(l.feed(&mut d, b": ping\n\ndata: {\"a\"").is_empty());
        assert_eq!(
            l.feed(&mut d, b":1}\n\ndata: [DONE]\n\n  data:x \r\nevent: y\n"),
            vec!["{\"a\":1}", "x"]
        );
    }

    #[test]
    fn no_newline_chunks_accumulate_linearly_and_emit_once_terminated() {
        // 20,000 x 64 B = 1.28 MiB without `\n` (~12.8 GiB of copies under O(N^2), <20ms under O(N)).
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        assert!(l.feed(&mut d, b"data: ").is_empty());
        let piece = "a".repeat(64);
        let started = std::time::Instant::now();
        for _ in 0..20_000 {
            assert!(l.feed(&mut d, piece.as_bytes()).is_empty());
        }
        assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
        assert_eq!(l.buffered_len(), 6 + 64 * 20_000);
        let out = l.feed(&mut d, b"\n");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 64 * 20_000);
        assert_eq!(l.buffered_len(), 0);
        // F3: excess capacity after a large valid line (> 64 KiB) is reclaimed immediately.
        assert_eq!(l.buffered_capacity(), 0);
    }

    #[test]
    fn feed_bounded_rejects_oversized_line_clears_decoder_and_poisons_reader() {
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        let block = vec![b'x'; 64 * 1024];
        // Fill exactly MAX_SSE_LINE_BYTES without a newline (64 * 64 KiB = 4 MiB).
        for _ in 0..(MAX_SSE_LINE_BYTES / block.len()) {
            assert!(l.feed_bounded(&mut d, &block).unwrap().is_empty());
        }
        assert_eq!(l.buffered_len(), MAX_SSE_LINE_BYTES);
        // One more byte + truncated UTF-8 sequence without `\n` trips the bound, clears buffer
        // and decoder.pending, and poisons subsequent bounded reads.
        let err = l.feed_bounded(&mut d, b"y\xf0\x9f").unwrap_err();
        assert_eq!(
            err,
            SseLineTooLong {
                limit_bytes: MAX_SSE_LINE_BYTES,
                line_bytes: MAX_SSE_LINE_BYTES + 1,
            }
        );
        assert_eq!(l.buffered_len(), 0);
        assert_eq!(l.buffered_capacity(), 0);
        // F5: decoder.pending must be empty (finish returns empty string, no spurious U+FFFD).
        assert_eq!(d.finish(), "");
        // F5: Lines stays poisoned so tail bytes are never parsed as a brand-new `data:` frame.
        assert_eq!(l.feed_bounded(&mut d, b"data: forged\n"), Err(err));
        assert_eq!(l.flush_eof(&mut d), None);
    }

    #[test]
    fn feed_bounded_allows_large_multiframe_chunk_but_rejects_oversized_completed_line() {
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        // Single chunk larger than MAX_SSE_LINE_BYTES composed of short lines must succeed.
        let line = "data: {\"ok\":true,\"pad\":\"0123456789abcdef\"}\n";
        let count = (MAX_SSE_LINE_BYTES / line.len()) + 128;
        let big_valid = line.repeat(count);
        assert!(big_valid.len() > MAX_SSE_LINE_BYTES);
        let frames = l.feed_bounded(&mut d, big_valid.as_bytes()).unwrap();
        assert_eq!(frames.len(), count);
        assert_eq!(l.buffered_len(), 0);

        // Single chunk containing one completed line > MAX_SSE_LINE_BYTES must fail cleanly.
        let mut oversized_completed = Vec::with_capacity(MAX_SSE_LINE_BYTES + 8);
        oversized_completed.extend_from_slice(b"data: ");
        oversized_completed.resize(MAX_SSE_LINE_BYTES + 1, b'z');
        oversized_completed.push(b'\n');
        let err = l.feed_bounded(&mut d, &oversized_completed).unwrap_err();
        assert_eq!(err.limit_bytes, MAX_SSE_LINE_BYTES);
        assert!(err.line_bytes > MAX_SSE_LINE_BYTES);
        assert_eq!(l.buffered_len(), 0);
        assert_eq!(l.buffered_capacity(), 0);
    }

    #[test]
    fn feed_bounded_each_delivers_valid_preceding_frames_before_overflow_error() {
        let mut coalesced = Vec::new();
        coalesced.extend_from_slice(b"data: {\"n\":1}\n");
        coalesced.extend_from_slice(b"data: {\"n\":2}\r\n");
        coalesced.extend_from_slice(b"data: 0123456789abcdef\n");

        // Limit = 16: lines 1 (14 B) and 2 (15 B incl. `\r`) fit; line 3 (22 B) overflows.
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        let mut seen = Vec::new();
        let err = l
            .feed_bounded_each_with(&mut d, &coalesced, 16, |p| {
                seen.push(p.to_string());
                ControlFlow::<()>::Continue(())
            })
            .unwrap_err();
        assert_eq!(seen, vec!["{\"n\":1}", "{\"n\":2}"]);
        assert_eq!(
            err,
            SseLineTooLong {
                limit_bytes: 16,
                line_bytes: 22,
            }
        );

        // ControlFlow::Break on an earlier frame stops before the later overflow.
        let (mut l2, mut d2) = (Lines::new(), Utf8Stream::new());
        let mut seen2 = Vec::new();
        let res = l2
            .feed_bounded_each_with(&mut d2, &coalesced, 16, |p| {
                seen2.push(p.to_string());
                ControlFlow::Break("stopped-on-first")
            })
            .unwrap();
        assert_eq!(res, ControlFlow::Break("stopped-on-first"));
        assert_eq!(seen2, vec!["{\"n\":1}"]);
    }

    #[test]
    fn crlf_and_invalid_utf8_expansion_respect_limit_identically_across_splits() {
        let limit = 16usize;
        // Exact limit with `\n`: 16 bytes before `\n` -> Ok.
        let exact_lf = b"data: 0123456789\n";
        assert_eq!(exact_lf.len() - 1, limit);
        // Exact limit with `\r\n`: 15 bytes + `\r` = 16 bytes before `\n` -> Ok.
        let exact_crlf = b"data: 012345678\r\n";
        assert_eq!(exact_crlf.len() - 1, limit);
        // Limit + 1 with `\r\n`: 16 bytes + `\r` = 17 bytes before `\n` -> Err (even when split `\r|\n`).
        let over_crlf = b"data: 0123456789\r\n";
        assert_eq!(over_crlf.len() - 1, limit + 1);

        for chunk_size in [1usize, 2, 17, 18] {
            let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
            let mut got = Vec::new();
            for c in exact_lf.chunks(chunk_size) {
                got.extend(l.feed_bounded_with(&mut d, c, limit).unwrap());
            }
            assert_eq!(got, vec!["0123456789"]);

            let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
            let mut got = Vec::new();
            for c in exact_crlf.chunks(chunk_size) {
                got.extend(l.feed_bounded_with(&mut d, c, limit).unwrap());
            }
            assert_eq!(got, vec!["012345678"]);

            let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
            let mut res = Ok(());
            for c in over_crlf.chunks(chunk_size) {
                if let Err(e) = l.feed_bounded_with(&mut d, c, limit) {
                    res = Err(e);
                    break;
                }
            }
            assert_eq!(
                res,
                Err(SseLineTooLong {
                    limit_bytes: limit,
                    line_bytes: limit + 1,
                })
            );
        }

        // Invalid UTF-8 3x expansion (`0xFF` -> 3-byte `U+FFFD`):
        // "data: " (6) + 3 * 3 = 15 <= 15 (Ok), + 4 * 3 = 18 > 15 (Err), identical for 1-byte vs full.
        let mut ok_invalid = b"data: ".to_vec();
        ok_invalid.extend_from_slice(&[0xFF; 3]);
        ok_invalid.push(b'\n');
        let mut over_invalid = b"data: ".to_vec();
        over_invalid.extend_from_slice(&[0xFF; 4]);
        over_invalid.push(b'\n');

        for chunk_size in [1usize, 64] {
            let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
            let mut got = Vec::new();
            for c in ok_invalid.chunks(chunk_size) {
                got.extend(l.feed_bounded_with(&mut d, c, 15).unwrap());
            }
            assert_eq!(got, vec!["\u{FFFD}\u{FFFD}\u{FFFD}"]);

            let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
            let mut hit_err = false;
            for c in over_invalid.chunks(chunk_size) {
                if l.feed_bounded_with(&mut d, c, 15).is_err() {
                    hit_err = true;
                    break;
                }
            }
            assert!(hit_err, "invalid UTF-8 3x expansion must hit limit");
        }

        // F4: giant 16 MiB single chunk of `0xFF` bytes rejects cleanly via 64 KiB decode windows.
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        let giant_invalid = vec![0xFFu8; 16 * 1024 * 1024];
        let started = std::time::Instant::now();
        let err = l.feed_bounded(&mut d, &giant_invalid).unwrap_err();
        assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
        assert_eq!(err.limit_bytes, MAX_SSE_LINE_BYTES);
        assert!(err.line_bytes > MAX_SSE_LINE_BYTES);
        assert_eq!(l.buffered_len(), 0);
        assert_eq!(l.buffered_capacity(), 0);
        assert_eq!(d.finish(), "");
    }

    #[test]
    fn buffer_capacity_shrinks_after_large_valid_line_and_flush_eof() {
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        let big = format!("data: {}", "a".repeat(256 * 1024));
        assert!(l.feed_bounded(&mut d, big.as_bytes()).unwrap().is_empty());
        assert!(l.buffered_capacity() >= 256 * 1024);
        let frames = l.feed_bounded(&mut d, b"\n").unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].len(), 256 * 1024);
        assert_eq!(l.buffered_len(), 0);
        assert!(l.buffered_capacity() <= BUFFER_RETAIN_CAP);

        // Subsequent small lines keep small retained capacity.
        assert!(l.feed_bounded(&mut d, b"data: tiny").unwrap().is_empty());
        assert!(l.buffered_capacity() <= BUFFER_RETAIN_CAP);
        assert_eq!(l.feed_bounded(&mut d, b"\n").unwrap(), vec!["tiny"]);

        // flush_eof also reclaims oversized buffer capacity.
        assert!(l.feed_bounded(&mut d, big.as_bytes()).unwrap().is_empty());
        assert!(l.buffered_capacity() >= 256 * 1024);
        assert_eq!(l.flush_eof(&mut d).unwrap().len(), 256 * 1024);
        assert_eq!(l.buffered_len(), 0);
        assert!(l.buffered_capacity() <= BUFFER_RETAIN_CAP);
    }

    #[test]
    fn flush_eof_recovers_unterminated_data_and_prevents_cross_round_decoder_bleed() {
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        // Truncated 4-byte emoji at end of round 1 without trailing newline.
        assert!(l.feed(&mut d, b"data: hello \xf0\x9f").is_empty());
        assert_eq!(l.flush_eof(&mut d).as_deref(), Some("hello \u{FFFD}"));
        assert_eq!(l.buffered_len(), 0);
        // Round 2 begins with a UTF-8 BOM + normal frame: no bleed from round 1.
        let mut l2 = Lines::new();
        assert_eq!(
            l2.feed(&mut d, b"\xef\xbb\xbfdata: {\"round\":2}\n"),
            vec!["{\"round\":2}"]
        );
        // Non-data or [DONE] trailing fragments return None on flush_eof.
        assert!(l2.feed(&mut d, b"data: [DONE]").is_empty());
        assert_eq!(l2.flush_eof(&mut d), None);
        assert!(l2.feed(&mut d, b": trailing comment").is_empty());
        assert_eq!(l2.flush_eof(&mut d), None);
    }
}
