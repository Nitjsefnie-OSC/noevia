//! Reading a model's event stream as chat.cjs reads it (lines 2072-2153): the bytes decoded as a
//! streaming `TextDecoder` decodes them, split into lines on `\n`, each line trimmed, and only
//! `data:` lines with a payload other than `[DONE]` kept. A line split across chunks keeps its
//! leading fragment until the rest arrives.

/// Hard single-line safety cap (bytes of decoded UTF-8 text) for [`Lines::feed_bounded`].
/// Prevents a pathological newline-free upstream response (for example a minified HTML/JSON error
/// body) from growing the line buffer without bound.
pub const MAX_SSE_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Returned by [`Lines::feed_bounded`] (and [`Lines::feed_bounded_with`]) when an incoming SSE
/// line — either completed or still buffered without `\n` — exceeds the configured byte cap.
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
        let mut bytes = std::mem::take(&mut self.pending);
        bytes.extend_from_slice(chunk);
        let mut out = String::with_capacity(bytes.len());
        let mut rest: &[u8] = &bytes;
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

fn extract_data_payload(line: &str) -> Option<&str> {
    let line = crate::js::trim(line);
    let payload = line.strip_prefix("data:")?;
    let payload = crate::js::trim(payload);
    (payload != "[DONE]").then_some(payload)
}

/// The SSE line reader of one model round. The decoder is the exchange's (chat.cjs makes one
/// `TextDecoder` per turn): bytes a round left unfinished, and whether a byte-order mark was seen,
/// carry over into the next round, as there.
#[derive(Debug, Default, Clone)]
pub struct Lines {
    buffer: String,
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

    fn reject_line(&mut self, limit_bytes: usize, line_bytes: usize) -> SseLineTooLong {
        self.buffer.clear();
        self.buffer.shrink_to(0);
        SseLineTooLong {
            limit_bytes,
            line_bytes,
        }
    }

    /// Single-pass line framing over `chunk`: scans only newly arrived bytes (never rescanning
    /// `self.buffer` when no `\n` arrives) and avoids reallocating the buffered prefix on every
    /// chunk. When `max_line_bytes` is `Some(limit)`, any completed or buffered line exceeding
    /// `limit` bytes clears and shrinks the buffer and returns `Err(SseLineTooLong)`.
    fn feed_with_limit(
        &mut self,
        decoder: &mut Utf8Stream,
        chunk: &[u8],
        max_line_bytes: Option<usize>,
    ) -> Result<Vec<String>, SseLineTooLong> {
        let text = decoder.decode(chunk);
        let Some(first_nl) = text.find('\n') else {
            let new_len = self.buffer.len().saturating_add(text.len());
            if let Some(limit) = max_line_bytes {
                if new_len > limit {
                    return Err(self.reject_line(limit, new_len));
                }
            }
            self.buffer.push_str(&text);
            return Ok(Vec::new());
        };

        let first_line_len = self.buffer.len().saturating_add(first_nl);
        if let Some(limit) = max_line_bytes {
            if first_line_len > limit {
                return Err(self.reject_line(limit, first_line_len));
            }
        }

        let mut out = Vec::new();
        let first_head = text.get(..first_nl).unwrap_or("");
        if self.buffer.is_empty() {
            if let Some(payload) = extract_data_payload(first_head) {
                out.push(payload.to_string());
            }
        } else {
            self.buffer.push_str(first_head);
            if let Some(payload) = extract_data_payload(&self.buffer) {
                out.push(payload.to_string());
            }
            self.buffer.clear();
        }

        let mut rest = text.get(first_nl.saturating_add(1)..).unwrap_or("");
        while let Some(nl) = rest.find('\n') {
            if let Some(limit) = max_line_bytes {
                if nl > limit {
                    return Err(self.reject_line(limit, nl));
                }
            }
            let line = rest.get(..nl).unwrap_or("");
            if let Some(payload) = extract_data_payload(line) {
                out.push(payload.to_string());
            }
            rest = rest.get(nl.saturating_add(1)..).unwrap_or("");
        }

        if let Some(limit) = max_line_bytes {
            if rest.len() > limit {
                return Err(self.reject_line(limit, rest.len()));
            }
        }
        if !rest.is_empty() {
            self.buffer.push_str(rest);
        }
        Ok(out)
    }

    /// The `data:` payloads (trimmed, `[DONE]` left out) completed by `chunk`, in order.
    pub fn feed(&mut self, decoder: &mut Utf8Stream, chunk: &[u8]) -> Vec<String> {
        self.feed_with_limit(decoder, chunk, None)
            .unwrap_or_default()
    }

    /// Like [`Lines::feed`], enforcing [`MAX_SSE_LINE_BYTES`] on every completed and buffered
    /// line so a pathological newline-free upstream response fails cleanly instead of growing
    /// without bound. On error, the internal buffer is cleared and shrunk to zero.
    pub fn feed_bounded(
        &mut self,
        decoder: &mut Utf8Stream,
        chunk: &[u8],
    ) -> Result<Vec<String>, SseLineTooLong> {
        self.feed_with_limit(decoder, chunk, Some(MAX_SSE_LINE_BYTES))
    }

    /// Like [`Lines::feed_bounded`], with a caller-specified single-line byte cap.
    pub fn feed_bounded_with(
        &mut self,
        decoder: &mut Utf8Stream,
        chunk: &[u8],
        max_line_bytes: usize,
    ) -> Result<Vec<String>, SseLineTooLong> {
        self.feed_with_limit(decoder, chunk, Some(max_line_bytes))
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
        if !tail.is_empty() {
            self.buffer.push_str(&tail);
        }
        if self.buffer.is_empty() {
            return None;
        }
        let payload = extract_data_payload(&self.buffer).map(str::to_string);
        self.buffer.clear();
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
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        assert!(l.feed(&mut d, b"data: ").is_empty());
        let piece = "a".repeat(512);
        let started = std::time::Instant::now();
        for _ in 0..1_000 {
            assert!(l.feed(&mut d, piece.as_bytes()).is_empty());
        }
        assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
        assert_eq!(l.buffered_len(), 6 + 512 * 1_000);
        let out = l.feed(&mut d, b"\n");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 512 * 1_000);
        assert_eq!(l.buffered_len(), 0);
    }

    #[test]
    fn feed_bounded_rejects_oversized_line_and_keeps_buffer_bounded() {
        let (mut l, mut d) = (Lines::new(), Utf8Stream::new());
        let block = vec![b'x'; 64 * 1024];
        // Fill exactly MAX_SSE_LINE_BYTES without a newline (64 * 64 KiB = 4 MiB).
        for _ in 0..(MAX_SSE_LINE_BYTES / block.len()) {
            assert!(l.feed_bounded(&mut d, &block).unwrap().is_empty());
        }
        assert_eq!(l.buffered_len(), MAX_SSE_LINE_BYTES);
        // One more byte without `\n` trips the bound and clears the buffer.
        let err = l.feed_bounded(&mut d, b"y").unwrap_err();
        assert_eq!(
            err,
            SseLineTooLong {
                limit_bytes: MAX_SSE_LINE_BYTES,
                line_bytes: MAX_SSE_LINE_BYTES + 1,
            }
        );
        assert_eq!(l.buffered_len(), 0);
        assert_eq!(l.buffer.capacity(), 0);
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
        assert_eq!(err.line_bytes, MAX_SSE_LINE_BYTES + 1);
        assert_eq!(l.buffered_len(), 0);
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
