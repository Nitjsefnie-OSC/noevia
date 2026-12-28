//! Deterministic Hoare / QuickCheck chunk-split invariance and SSE hardening tests for
//! `chat_turn::sse` and `chat_turn::native::stream`.
//!
//! Verifies the chunk-split homomorphism:
//!   parse(chunks_1 || ... || chunks_k) == parse(full_bytes)
//! across fixed chunk sizes (1, 2, 3, 4, 7 bytes), 250 deterministic SplitMix64 random byte
//! partitions, explicit adversarial byte cuts (BOM, `\r|\n`, 4-byte emoji, `data: ` prefix,
//! mid-JSON keys/values, invalid UTF-8 maximal subsequences), O(N) no-newline buffering,
//! `MAX_SSE_LINE_BYTES` safety bounding, and end-to-end `native::run` (`native/stream.rs`)
//! golden replay + repetition-guard invariance.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use chat_turn::host::{
    Answer, EditTarget, EngineRequest, GateRefusal, Host, Ran, Read, Scrub, Skill, Target, ToolRun,
};
use chat_turn::js;
use chat_turn::native::text::REPETITION_STOP_WARNING;
use chat_turn::native::{self, Ended, Helpers, Process};
use chat_turn::prepared::Prepared;
use chat_turn::repetition::RepetitionGuard;
use chat_turn::round::{Effect, Exchange, Flow, Round};
use chat_turn::sink::check_stream;
use chat_turn::sse::{Lines, SseLineTooLong, Utf8Stream, MAX_SSE_LINE_BYTES};
use context_fit::CompactionCheckpoint;
use js_json::{wtf16, JValue};

const FIXTURE: &str = include_str!("fixtures/node-turns.v1.json");
const FIXED_NOW: f64 = 1_794_571_200_100.0;

/// Pure-Rust deterministic SplitMix64 PRNG (zero extra Cargo dependencies).
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, upper: usize) -> usize {
        debug_assert!(upper > 0);
        (self.next_u64() as usize) % upper
    }
}

/// Builds a realistic multi-frame OpenAI / Qwen4 SSE byte transcript covering:
/// - Leading UTF-8 BOM (`0xEF 0xBB 0xBF`)
/// - 4-byte emoji (`🚀`, ZWJ family `👨‍👩‍👧‍👦`), CJK (`日本語`), Cyrillic (`Привет мир`)
/// - Both `\r\n` and `\n` line endings
/// - `: ping` / `: keep-alive` comments, blank lines, and `event:` lines
/// - Reasoning (`reasoning_content`), content deltas, and incremental JSON tool-call deltas
/// - Invalid UTF-8 maximal-subsequence bytes (`0xC0`, `0xE0 0x80`, truncated `0xF0 0x9F`)
/// - Trailing `data: [DONE]`
fn build_realistic_sse_transcript() -> Vec<u8> {
    let mut bytes = Vec::new();
    // Leading UTF-8 BOM
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    // Comment + blank line with CRLF
    bytes.extend_from_slice(b": ping\r\n\r\n");
    // Event header (non-data, ignored) + reasoning frame with CJK & Cyrillic
    bytes.extend_from_slice(b"event: message\n");
    bytes.extend_from_slice(
        concat!(
            "data: {\"id\":\"chatcmpl-qwen4\",\"choices\":[{\"index\":0,",
            "\"delta\":{\"reasoning_content\":\"Checking 日本語 and Привет мир 🚀\"}}]}\r\n\r\n"
        )
        .as_bytes(),
    );
    // Content frame with 4-byte emoji + ZWJ sequence + mid-stream non-leading UTF-8 BOM (preserved)
    bytes.extend_from_slice(
        concat!(
            "data: {\"id\":\"chatcmpl-qwen4\",\"choices\":[{\"index\":0,",
            "\"delta\":{\"content\":\"Launch 🚀 family 👨‍👩‍👧‍👦 ready! \u{FEFF}mid-bom \"}}]}\n\n"
        )
        .as_bytes(),
    );
    // Incremental tool-call deltas split across multiple frames
    bytes.extend_from_slice(
        concat!(
            "data: {\"id\":\"chatcmpl-qwen4\",\"choices\":[{\"index\":0,",
            "\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_qwen_1\",",
            "\"type\":\"function\",\"function\":{\"name\":\"search_\",\"arguments\":\"{\\\"qu\"}}]}}]}\r\n"
        )
        .as_bytes(),
    );
    bytes.extend_from_slice(b": keep-alive\n");
    bytes.extend_from_slice(
        concat!(
            "data: {\"id\":\"chatcmpl-qwen4\",\"choices\":[{\"index\":0,",
            "\"delta\":{\"tool_calls\":[{\"index\":0,",
            "\"function\":{\"name\":\"notes\",\"arguments\":\"ery\\\":\\\"日本語 🚀 Привет\\\"}\"}}]}}]}\n\n"
        )
        .as_bytes(),
    );
    // Frame containing invalid UTF-8 maximal-subsequence bytes inside a JSON string:
    // 0xC0 (single invalid), 0xE0 0x80 (two 1-byte invalid), 0xF0 0x9F followed by ASCII (one 2-byte invalid).
    bytes.extend_from_slice(
        b"data: {\"id\":\"chatcmpl-qwen4\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"bad:",
    );
    bytes.extend_from_slice(&[0xC0, b'|', 0xE0, 0x80, b'|', 0xF0, 0x9F]);
    bytes.extend_from_slice(b"end\"}}]}\r\n\r\n");
    // Usage + timings + finish_reason + [DONE]
    bytes.extend_from_slice(
        concat!(
            "data: {\"id\":\"chatcmpl-qwen4\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],",
            "\"usage\":{\"prompt_tokens\":42,\"completion_tokens\":19,\"total_tokens\":61},",
            "\"timings\":{\"predicted_per_second\":88.5}}\n\n"
        )
        .as_bytes(),
    );
    bytes.extend_from_slice(b"data: [DONE]\r\n\r\n");
    bytes
}

/// Feeds `transcript` through `Lines::feed` using the given slice boundaries.
fn run_feed_chunks(chunks: &[&[u8]]) -> Vec<String> {
    let (mut lines, mut dec) = (Lines::new(), Utf8Stream::new());
    let mut out = Vec::new();
    for chunk in chunks {
        out.extend(lines.feed(&mut dec, chunk));
    }
    assert_eq!(lines.buffered_len(), 0, "transcript ends with newline");
    out
}

/// Feeds `transcript` through `Lines::feed_bounded` using the given slice boundaries.
fn run_feed_bounded_chunks(chunks: &[&[u8]]) -> Vec<String> {
    let (mut lines, mut dec) = (Lines::new(), Utf8Stream::new());
    let mut out = Vec::new();
    for chunk in chunks {
        out.extend(lines.feed_bounded(&mut dec, chunk).unwrap());
    }
    assert_eq!(lines.buffered_len(), 0, "transcript ends with newline");
    out
}

fn fixed_chunks(bytes: &[u8], chunk_size: usize) -> Vec<&[u8]> {
    bytes.chunks(chunk_size).collect()
}

fn random_chunks<'a>(bytes: &'a [u8], rng: &mut SplitMix64) -> Vec<&'a [u8]> {
    let mut chunks = Vec::new();
    let mut pos = 0;
    // Choose a per-seed max chunk width so we exercise tiny, medium, and larger cuts.
    let mode = rng.gen_range(4);
    let max_step = match mode {
        0 => 5,
        1 => 17,
        2 => 64,
        _ => 257,
    };
    while pos < bytes.len() {
        // Occasionally inject an empty 0-byte chunk (including at offset 0 before BOM).
        if rng.gen_range(16) == 0 {
            chunks.push(&bytes[pos..pos]);
        }
        let step = 1 + rng.gen_range(max_step);
        let end = (pos + step).min(bytes.len());
        chunks.push(&bytes[pos..end]);
        pos = end;
    }
    chunks
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap_or_else(|| panic!("subslice not found: {needle:?}"))
}

#[test]
fn chunk_split_invariance_fixed_sizes_and_250_random_partitions() {
    let transcript = build_realistic_sse_transcript();
    let oracle_unbounded = run_feed_chunks(&[&transcript]);
    let oracle_bounded = run_feed_bounded_chunks(&[&transcript]);
    assert_eq!(oracle_unbounded, oracle_bounded);
    assert_eq!(
        oracle_unbounded.len(),
        6,
        "expected 6 non-[DONE] data frames in golden transcript"
    );
    // Sanity-check that mid-stream non-leading BOM was preserved (unlike stripped leading BOM).
    assert!(
        oracle_unbounded[1].contains("\u{FEFF}mid-bom"),
        "expected preserved mid-stream BOM in frame 2: {:?}",
        oracle_unbounded[1]
    );
    // Sanity-check that WHATWG replacement characters landed as expected in frame 5:
    // 0xC0 -> 1x U+FFFD; 0xE0 0x80 -> 2x U+FFFD; 0xF0 0x9F before 'e' -> 1x U+FFFD.
    assert!(
        oracle_unbounded[4].contains("bad:\u{FFFD}|\u{FFFD}\u{FFFD}|\u{FFFD}end"),
        "unexpected invalid UTF-8 frame: {:?}",
        oracle_unbounded[4]
    );

    // Exhaustive fixed chunk sizes: 1, 2, 3, 4, 7 bytes.
    for size in [1usize, 2, 3, 4, 7] {
        let chunks = fixed_chunks(&transcript, size);
        assert_eq!(
            run_feed_chunks(&chunks),
            oracle_unbounded,
            "Lines::feed mismatch at chunk_size={size}"
        );
        assert_eq!(
            run_feed_bounded_chunks(&chunks),
            oracle_bounded,
            "Lines::feed_bounded mismatch at chunk_size={size}"
        );
    }

    // 250 deterministic random byte-boundary partitions via SplitMix64.
    for seed in 0u64..250 {
        let mut rng = SplitMix64::new(0x5EED_55E0_0000_0000u64.wrapping_add(seed));
        let chunks = random_chunks(&transcript, &mut rng);
        assert_eq!(
            run_feed_chunks(&chunks),
            oracle_unbounded,
            "Lines::feed mismatch at seed={seed}"
        );
        assert_eq!(
            run_feed_bounded_chunks(&chunks),
            oracle_bounded,
            "Lines::feed_bounded mismatch at seed={seed}"
        );
    }
}

#[test]
fn chunk_split_invariance_explicit_adversarial_cuts() {
    let transcript = build_realistic_sse_transcript();
    let oracle = run_feed_chunks(&[&transcript]);

    let mut cut_points = Vec::new();
    // 1. Mid-UTF-8 BOM (bytes 0..3): cut at 1 and 2.
    cut_points.extend([1usize, 2, 3]);
    // 2. Every `\r|\n` boundary in the transcript.
    for (i, w) in transcript.windows(2).enumerate() {
        if w == b"\r\n" {
            cut_points.push(i + 1);
        }
    }
    // 3. Mid-4-byte emoji `🚀` and ZWJ family `👨‍👩‍👧‍👦`.
    let rocket = "🚀".as_bytes();
    let rocket_at = find_subslice(&transcript, rocket);
    cut_points.extend([rocket_at + 1, rocket_at + 2, rocket_at + 3]);

    let family = "👨‍👩‍👧‍👦".as_bytes();
    let family_at = find_subslice(&transcript, family);
    for off in 1..family.len() {
        cut_points.push(family_at + off);
    }
    // 4. Mid-"data: " prefix.
    let data_at = find_subslice(&transcript, b"data: ");
    for off in 1..6 {
        cut_points.push(data_at + off);
    }
    // 5. Mid-JSON key/value (`"arguments":"{\"qu`).
    let args_at = find_subslice(&transcript, b"\"arguments\":\"");
    cut_points.extend([args_at + 4, args_at + 11, args_at + 13]);
    // 6. Mid-invalid UTF-8 sequences (`0xE0|0x80` and `0xF0|0x9F|end`).
    let bad_at = find_subslice(&transcript, &[0xC0, b'|', 0xE0, 0x80, b'|', 0xF0, 0x9F]);
    for off in 1..8 {
        cut_points.push(bad_at + off);
    }
    // 7. Mid-stream non-leading BOM (`\xEF|\xBB|\xBF` when `started == true`).
    let mid_bom = "\u{FEFF}mid-bom".as_bytes();
    let mid_bom_at = find_subslice(&transcript, mid_bom);
    cut_points.extend([mid_bom_at + 1, mid_bom_at + 2, mid_bom_at + 3]);

    cut_points.sort_unstable();
    cut_points.dedup();

    let mut chunks = Vec::new();
    let mut prev = 0;
    for cut in cut_points {
        chunks.push(&transcript[prev..cut]);
        prev = cut;
    }
    if prev < transcript.len() {
        chunks.push(&transcript[prev..]);
    }

    assert_eq!(run_feed_chunks(&chunks), oracle);
    assert_eq!(run_feed_bounded_chunks(&chunks), oracle);
}

#[test]
fn linear_no_newline_buffering_and_max_sse_line_bytes_bound() {
    // 1,000 chunks without `\n` must accumulate linearly and emit exact payload upon `\n`.
    let (mut lines, mut dec) = (Lines::new(), Utf8Stream::new());
    let (mut bounded, mut dec_b) = (Lines::new(), Utf8Stream::new());
    assert!(lines.feed(&mut dec, b"data: ").is_empty());
    assert!(bounded
        .feed_bounded(&mut dec_b, b"data: ")
        .unwrap()
        .is_empty());

    let fragment = b"abcdefghij0123456789"; // 20 bytes x 1,000 = 20,000 bytes
    for i in 1..=1_000usize {
        assert!(lines.feed(&mut dec, fragment).is_empty());
        assert!(bounded
            .feed_bounded(&mut dec_b, fragment)
            .unwrap()
            .is_empty());
        assert_eq!(lines.buffered_len(), 6 + i * fragment.len());
        assert_eq!(bounded.buffered_len(), 6 + i * fragment.len());
    }
    let expected = std::str::from_utf8(fragment).unwrap().repeat(1_000);
    assert_eq!(lines.feed(&mut dec, b"\n"), vec![expected.clone()]);
    assert_eq!(
        bounded.feed_bounded(&mut dec_b, b"\n").unwrap(),
        vec![expected]
    );
    assert_eq!(lines.buffered_len(), 0);
    assert_eq!(bounded.buffered_len(), 0);

    // > MAX_SSE_LINE_BYTES (4 MiB + 1) across chunks without `\n` fails cleanly with SseLineTooLong
    // and leaves the internal buffer strictly bounded (0 bytes).
    let (mut guard_lines, mut guard_dec) = (Lines::new(), Utf8Stream::new());
    let chunk = vec![b'A'; 32 * 1024];
    for _ in 0..(MAX_SSE_LINE_BYTES / chunk.len()) {
        assert!(guard_lines
            .feed_bounded(&mut guard_dec, &chunk)
            .unwrap()
            .is_empty());
    }
    assert_eq!(guard_lines.buffered_len(), MAX_SSE_LINE_BYTES);
    let err = guard_lines.feed_bounded(&mut guard_dec, b"!").unwrap_err();
    assert_eq!(
        err,
        SseLineTooLong {
            limit_bytes: MAX_SSE_LINE_BYTES,
            line_bytes: MAX_SSE_LINE_BYTES + 1,
        }
    );
    assert_eq!(guard_lines.buffered_len(), 0);
}

#[derive(Debug, PartialEq)]
struct DirectRoundOutcome {
    content: String,
    reasoning: String,
    tool_calls: Vec<(f64, String, String)>,
    finish_reason_length: bool,
    effects: Vec<Effect>,
    content_rep_tripped: bool,
    reasoning_rep_tripped: bool,
    ended_turn: bool,
}

fn replay_round_direct(chunks: &[&[u8]]) -> DirectRoundOutcome {
    let (mut lines, mut dec) = (Lines::new(), Utf8Stream::new());
    let mut exchange = Exchange::new("Qwen4-35B-A3B-Q8_0", FIXED_NOW, true);
    let mut round = Round::new(FIXED_NOW);
    let mut rep_content = RepetitionGuard::for_content(true);
    let mut rep_reasoning = RepetitionGuard::for_reasoning(true);
    let mut all_effects = Vec::new();
    let mut ended_turn = false;
    let mut content_rep_tripped = false;
    let mut reasoning_rep_tripped = false;

    'outer: for chunk in chunks {
        let payloads = lines.feed_bounded(&mut dec, chunk).unwrap();
        for payload in payloads {
            let prev_c = round.content.len();
            let prev_r = round.reasoning.len();
            let mut out = Vec::new();
            let flow = exchange.frame(
                &mut round,
                &payload,
                FIXED_NOW + 10.0,
                &|_name, args| args.to_owned(),
                &|err, _shown| js::stringify(err),
                &mut out,
            );
            all_effects.extend(out);
            if flow == Flow::EndTurn {
                ended_turn = true;
                break 'outer;
            }
            if let Some(delta) = round.content.get(prev_c..) {
                if rep_content.push(delta) {
                    content_rep_tripped = true;
                    break 'outer;
                }
            }
            if let Some(delta) = round.reasoning.get(prev_r..) {
                if rep_reasoning.push(delta) {
                    reasoning_rep_tripped = true;
                    break 'outer;
                }
            }
        }
    }

    let tool_calls = round
        .tool_calls
        .iter()
        .map(|(idx, slot)| (*idx, slot.name.clone(), slot.args.clone()))
        .collect();
    DirectRoundOutcome {
        content: round.content,
        reasoning: round.reasoning,
        tool_calls,
        finish_reason_length: round.finish_reason_length,
        effects: all_effects,
        content_rep_tripped,
        reasoning_rep_tripped,
        ended_turn,
    }
}

#[test]
fn round_and_repetition_guard_golden_replay_invariance() {
    let transcript = build_realistic_sse_transcript();
    let full = replay_round_direct(&[&transcript]);
    assert!(full
        .content
        .contains("Launch 🚀 family 👨‍👩‍👧‍👦 ready! \u{FEFF}mid-bom "));
    assert!(full.reasoning.contains("Checking 日本語 and Привет мир 🚀"));
    assert_eq!(
        full.tool_calls,
        vec![(
            0.0,
            "search_notes".to_owned(),
            "{\"query\":\"日本語 🚀 Привет\"}".to_owned()
        )]
    );
    assert!(!full.finish_reason_length);
    assert!(!full.content_rep_tripped);
    assert!(!full.reasoning_rep_tripped);

    let one_byte = fixed_chunks(&transcript, 1);
    assert_eq!(replay_round_direct(&one_byte), full);

    for seed in 0u64..32 {
        let mut rng = SplitMix64::new(0xA11C_E000_0000_0000u64.wrapping_add(seed));
        let chunks = random_chunks(&transcript, &mut rng);
        assert_eq!(
            replay_round_direct(&chunks),
            full,
            "Round replay mismatch at seed={seed}"
        );
    }

    // Also verify `finish_reason: "length"` invariance (flag + LENGTH_WARNING effect).
    let length_stream = concat!(
        "data: {\"id\":\"len-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Cut off 🚀\"}}]}\r\n",
        "data: {\"id\":\"len-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n"
    )
    .as_bytes();
    let length_full = replay_round_direct(&[length_stream]);
    assert!(length_full.finish_reason_length);
    assert_eq!(
        replay_round_direct(&fixed_chunks(length_stream, 1)),
        length_full
    );
    for seed in 0u64..16 {
        let mut rng = SplitMix64::new(0x1E67_0000_0000_0000u64.wrapping_add(seed));
        let chunks = random_chunks(length_stream, &mut rng);
        assert_eq!(replay_round_direct(&chunks), length_full);
    }
}

// --- End-to-end `native::run` (`native/stream.rs`) golden replay & bound tests ---

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

struct MockBody {
    chunks: VecDeque<Vec<u8>>,
}

struct StreamScriptHost {
    replies: Mutex<VecDeque<Vec<Vec<u8>>>>,
    events: Mutex<Vec<JValue>>,
    tool_runs: Mutex<Vec<(String, String)>>,
    uuids: Mutex<u64>,
}

impl StreamScriptHost {
    fn new(replies: Vec<Vec<Vec<u8>>>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            events: Mutex::new(Vec::new()),
            tool_runs: Mutex::new(Vec::new()),
            uuids: Mutex::new(0),
        }
    }

    fn events(&self) -> Vec<JValue> {
        self.events.lock().unwrap().clone()
    }

    fn tool_runs(&self) -> Vec<(String, String)> {
        self.tool_runs.lock().unwrap().clone()
    }
}

impl Host for StreamScriptHost {
    type Body = MockBody;

    fn emit(&self, event: &JValue) {
        self.events.lock().unwrap().push(event.clone());
    }

    fn left(&self) -> bool {
        false
    }

    fn now_ms(&self) -> f64 {
        FIXED_NOW
    }

    async fn lease(&self, _model: &str) -> Result<Option<Vec<(String, String)>>, GateRefusal> {
        Ok(None)
    }

    fn release_lease(&self) {}

    async fn health(&self) -> Option<JValue> {
        None
    }

    async fn load(&self, _model: &str) -> bool {
        true
    }

    async fn template_allows_tools(&self, _model: &str) -> bool {
        true
    }

    async fn request(&self, _request: &EngineRequest) -> Result<Answer<Self::Body>, String> {
        let chunks = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected engine request");
        Ok(Answer {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: MockBody {
                chunks: chunks.into(),
            },
        })
    }

    async fn read(&self, body: &mut Self::Body, _idle_ms: Option<u64>) -> Read {
        match body.chunks.pop_front() {
            Some(c) => Read::Chunk(c),
            None => Read::End,
        }
    }

    async fn text(&self, _body: Self::Body, _cap: usize) -> (String, bool) {
        (String::new(), false)
    }

    fn read_state(&self, _id: &str) -> JValue {
        JValue::Obj(Vec::new())
    }

    fn save_state(&self, _id: &str, _state: &JValue) -> Result<(), String> {
        Ok(())
    }

    fn mark_tools_unsupported(&self, _model: &str) {}

    async fn engine_busy(&self) -> bool {
        false
    }

    async fn title_auto_named(&self, _l: Option<&str>, _c: &str, _f: &str) -> bool {
        false
    }

    async fn chat_used_diary(&self, _chat: &str) -> bool {
        false
    }

    fn title_save(&self, _l: Option<&str>, _c: &str, _t: &str, _f: &str) {}
    fn record_usage(&self, _m: &str, _r: &JValue) {}

    fn user_id(&self) -> String {
        "qa-user".to_owned()
    }

    fn uuid(&self) -> String {
        let mut n = self.uuids.lock().unwrap();
        *n += 1;
        format!("qa-uuid-{}", *n)
    }

    fn tool_policy(&self, _n: &str, _w: bool) -> String {
        "allow".to_owned()
    }

    async fn write_target(&self, _n: &str, _a: &str, _k: Option<&str>) -> Target {
        Target::None
    }

    async fn edit_target(&self, _p: Option<&str>, _n: &str, _a: &str) -> EditTarget {
        EditTarget::Failed
    }

    async fn permission_binding(
        &self,
        _c: Option<&str>,
        _s: &str,
        _h: &JValue,
    ) -> Result<JValue, ()> {
        Ok(JValue::Null)
    }

    async fn chat_wide_approved(
        &self,
        _c: Option<&str>,
        _s: &str,
        _b: &JValue,
        _k: &str,
    ) -> Option<String> {
        None
    }

    async fn open_approval(&self, _r: &JValue) -> bool {
        false
    }

    async fn await_approval(&self, _r: &JValue) -> String {
        "deny".to_owned()
    }

    async fn revoke_grant(&self, _c: Option<&str>) {}
    fn audit(&self, _e: &str, _d: &JValue) {}

    async fn execute_tool(&self, run: &ToolRun) -> Ran {
        self.tool_runs
            .lock()
            .unwrap()
            .push((run.name.clone(), run.args.clone()));
        Ran::Done {
            text: "Found 2 notes about 🚀".to_owned(),
            failed: false,
            not_run: false,
        }
    }

    async fn skills_revoked(&self, _p: &str, _l: &[Skill]) -> Option<Vec<(String, String)>> {
        Some(Vec::new())
    }

    async fn skills_read(
        &self,
        _p: &str,
        _c: Option<&str>,
        _cand: &[Skill],
        _a: &str,
        _r: &str,
    ) -> Option<Vec<Skill>> {
        Some(Vec::new())
    }

    async fn skills_scrub(&self, _p: &str, _c: Option<&str>, _m: &[JValue]) -> Option<Scrub> {
        Some(Scrub::default())
    }

    fn prefill_sample(&self, _m: &str, _p: f64, _f: f64) {}
    fn mtp_evidence(&self, _m: &str, _d: f64, _a: f64) {}
    fn gate_record(&self, _e: &str, _t: &str) {}

    async fn supervise(&self, _r: i32, _o: &[JValue], _g: &str, _w: bool) -> String {
        "continue".to_owned()
    }

    async fn condense(
        &self,
        _k: &str,
        _m: &str,
        _t: &str,
        _r: &str,
        _mod: &str,
    ) -> Option<(String, JValue)> {
        None
    }

    async fn reasoner_trace(&self, _t: &JValue, _c: f64, _ms: f64) {}

    async fn save_compaction_checkpoint(
        &self,
        _id: &str,
        _cp: &CompactionCheckpoint,
    ) -> Result<(), String> {
        Ok(())
    }
}

fn test_helpers() -> Helpers<'static> {
    Helpers {
        clean_search_args: &|_name, args| args.to_owned(),
        announces_tool_action: &|_| false,
        announced_note: "",
        reduce_tool_result: &|text, _max| text.to_owned(),
        source_links: &|_| Vec::new(),
        fallback_text: &|_| "fallback".to_owned(),
        final_answer_note: "Write the final answer.",
        tool_result_cap: 120_000,
    }
}

fn prepared_for_native(with_tool: bool) -> Prepared {
    let fixture = wtf16::parse(FIXTURE).unwrap();
    let JValue::Arr(cases) = fixture.get("cases") else {
        panic!("cases array");
    };
    let plain = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .unwrap();
    let mut p = Prepared::read(plain.get("handoff").get("prepared")).unwrap();
    p.model = "Qwen4-35B-A3B-Q8_0".to_owned();
    p.effort = "default".to_owned();
    p.provider.local_engine = true;
    p.model_lease = false;
    p.manager_enabled = false;
    p.title.enabled = false;
    p.routes.clear();
    p.tools.clear();
    if with_tool {
        p.tools.push(js::obj([
            ("type", js::s("function")),
            (
                "function",
                js::obj([
                    ("name", js::s("search_notes")),
                    ("description", js::s("Search notes")),
                    (
                        "parameters",
                        js::obj([
                            ("type", js::s("object")),
                            (
                                "properties",
                                js::obj([("query", js::obj([("type", js::s("string"))]))]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ]));
    }
    p
}

fn sse_content_frame(text: &str) -> Vec<u8> {
    let chunk = js::obj([(
        "choices",
        JValue::Arr(vec![js::obj([(
            "delta",
            js::obj([("content", js::s(text))]),
        )])]),
    )]);
    format!("data: {}\n\n", js::stringify(&chunk)).into_bytes()
}

fn collect_text(events: &[JValue], kind: &str) -> String {
    events
        .iter()
        .filter(|e| e.get("type").as_str() == Some(kind))
        .filter_map(|e| e.get("text").as_str())
        .collect()
}

#[test]
fn native_stream_golden_replay_is_invariant_between_full_chunk_and_1_byte_chunks() {
    let round1 = build_realistic_sse_transcript();
    let mut round2 = Vec::new();
    round2.extend_from_slice(
        concat!(
            "data: {\"id\":\"chatcmpl-qwen4-2\",\"choices\":[{\"index\":0,",
            "\"delta\":{\"reasoning_content\":\"Summarizing results 日本語\"}}]}\r\n"
        )
        .as_bytes(),
    );
    round2.extend_from_slice(
        concat!(
            "data: {\"id\":\"chatcmpl-qwen4-2\",\"choices\":[{\"index\":0,",
            "\"delta\":{\"content\":\"All done 🚀 Привет 👨‍👩‍👧‍👦\"}}]}\n"
        )
        .as_bytes(),
    );
    round2.extend_from_slice(
        b"data: {\"id\":\"chatcmpl-qwen4-2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
    );

    let run_with_chunk_size = |chunk_size: Option<usize>| {
        let split = |bytes: &[u8]| -> Vec<Vec<u8>> {
            match chunk_size {
                Some(n) => bytes.chunks(n).map(<[u8]>::to_vec).collect(),
                None => vec![bytes.to_vec()],
            }
        };
        let host = StreamScriptHost::new(vec![split(&round1), split(&round2)]);
        let p = prepared_for_native(true);
        let ended = block_on(native::run(&host, &Process::default(), &test_helpers(), &p));
        (ended, host.events(), host.tool_runs())
    };

    let (ended_full, events_full, tools_full) = run_with_chunk_size(None);
    let (ended_1b, events_1b, tools_1b) = run_with_chunk_size(Some(1));
    let (ended_3b, events_3b, tools_3b) = run_with_chunk_size(Some(3));

    assert_eq!(ended_full, Ended::Done);
    assert_eq!(ended_1b, Ended::Done);
    assert_eq!(ended_3b, Ended::Done);
    assert_eq!(
        tools_full,
        vec![(
            "search_notes".to_owned(),
            "{\"query\":\"日本語 🚀 Привет\"}".to_owned()
        )]
    );
    assert_eq!(tools_1b, tools_full);
    assert_eq!(tools_3b, tools_full);
    assert_eq!(events_1b, events_full);
    assert_eq!(events_3b, events_full);
    assert!(collect_text(&events_full, "delta").contains("All done 🚀 Привет 👨‍👩‍👧‍👦"));
    assert!(collect_text(&events_full, "reasoning").contains("Summarizing results 日本語"));
}

#[test]
fn native_stream_repetition_guard_is_invariant_between_1_byte_and_coalesced_full_chunk() {
    let row = "Alice,12,north\nBob,18,south\nCarol,25,east\n";
    let mut full_bytes = sse_content_frame("CSV summary:\n");
    for _ in 0..460 {
        full_bytes.extend_from_slice(&sse_content_frame(row));
    }
    full_bytes.extend_from_slice(b"data: [DONE]\n\n");

    let run_mode = |chunks: Vec<Vec<u8>>| {
        let host = StreamScriptHost::new(vec![chunks]);
        let p = prepared_for_native(false);
        let ended = block_on(native::run(&host, &Process::default(), &test_helpers(), &p));
        (ended, host.events())
    };

    let (ended_full, events_full) = run_mode(vec![full_bytes.clone()]);
    let (ended_1b, events_1b) = run_mode(full_bytes.chunks(1).map(<[u8]>::to_vec).collect());

    assert_eq!(ended_full, Ended::Error);
    assert_eq!(ended_1b, Ended::Error);
    assert_eq!(events_1b, events_full);

    let last = events_full.last().unwrap();
    assert_eq!(last.get("type").as_str(), Some("error"));
    assert_eq!(last.get("code").as_str(), Some("repetition_loop"));
    assert_eq!(last.get("text").as_str(), Some(REPETITION_STOP_WARNING));
}

#[test]
fn native_stream_fails_cleanly_when_upstream_exceeds_max_sse_line_bytes() {
    // Compare split `[frame1, overflow_chunks...]` against coalesced `[frame1 || overflow]`:
    // both MUST preserve the valid preceding delta, emit the exact same partial-preserved error,
    // and satisfy the full stream order invariant (#3627, F1 chunk-split invariance on overflow).
    let frame1 = sse_content_frame("Partial before overflow. ");
    let mut split_chunks = vec![frame1.clone()];
    let block = vec![b'X'; 64 * 1024];
    for _ in 0..=(MAX_SSE_LINE_BYTES / block.len()) {
        split_chunks.push(block.clone());
    }

    let mut coalesced = frame1;
    coalesced.resize(coalesced.len() + MAX_SSE_LINE_BYTES + 1, b'X');

    let run_case = |chunks: Vec<Vec<u8>>| {
        let host = StreamScriptHost::new(vec![chunks]);
        let p = prepared_for_native(false);
        let ended = block_on(native::run(&host, &Process::default(), &test_helpers(), &p));
        (ended, host.events(), p.model)
    };

    let (ended_split, events_split, model) = run_case(split_chunks);
    let (ended_coalesced, events_coalesced, _) = run_case(vec![coalesced]);

    assert_eq!(ended_split, Ended::Error);
    assert_eq!(ended_coalesced, Ended::Error);
    assert_eq!(
        events_coalesced, events_split,
        "coalesced [frame1 || overflow] must match split [frame1, overflow] byte for byte"
    );

    assert_eq!(
        collect_text(&events_split, "delta"),
        "Partial before overflow. "
    );
    let last = events_split.last().expect("terminal error event");
    assert_eq!(last.get("type").as_str(), Some("error"));
    let err_text = last.get("text").as_str().unwrap_or("");
    assert!(
        err_text.contains("Partial output was preserved"),
        "expected partial-preserved error text, got: {err_text:?}"
    );

    // Stream order invariant (#3627): prepend the pre-handoff `meta` frame core emits before
    // `native::run` and verify the full turn stream terminates cleanly on `error` with no `done`.
    assert!(events_split
        .iter()
        .all(|e| e.get("type").as_str() != Some("done")));
    let mut serde_events = vec![serde_json::json!({ "type": "meta", "model": model })];
    serde_events.extend(
        events_split
            .iter()
            .map(|e| serde_json::from_str::<serde_json::Value>(&js::stringify(e)).unwrap()),
    );
    check_stream(&serde_events, false).expect("stream order invariant must hold");
}

#[test]
fn native_stream_coalesced_end_turn_and_repetition_preceding_overflow_match_split() {
    let overflow = vec![b'X'; MAX_SSE_LINE_BYTES + 1];

    // 1. Upstream error frame (`Flow::EndTurn`) followed by overflow in the same coalesced chunk
    //    must preserve the upstream error event rather than masking it as generic stream failure.
    let err_frame =
        b"data: {\"error\":{\"code\":400,\"message\":\"exceed context size\"}}\n\n".to_vec();
    let mut coalesced_err = err_frame.clone();
    coalesced_err.extend_from_slice(&overflow);

    let run_case = |chunks: Vec<Vec<u8>>| {
        let host = StreamScriptHost::new(vec![chunks]);
        let p = prepared_for_native(false);
        let ended = block_on(native::run(&host, &Process::default(), &test_helpers(), &p));
        (ended, host.events())
    };

    let (ended_split, events_split) = run_case(vec![err_frame, overflow.clone()]);
    let (ended_coalesced, events_coalesced) = run_case(vec![coalesced_err]);
    assert_eq!(ended_split, Ended::Error);
    assert_eq!(ended_coalesced, Ended::Error);
    assert_eq!(events_coalesced, events_split);

    // 2. Repetition loop frames followed by overflow in the same coalesced chunk must still trip
    //    RepetitionGuard (`code: "repetition_loop"`) identically to split delivery.
    let row = "Alice,12,north\nBob,18,south\nCarol,25,east\n";
    let mut loop_frames = vec![sse_content_frame("CSV summary:\n")];
    for _ in 0..460 {
        loop_frames.push(sse_content_frame(row));
    }
    let mut split_loop = loop_frames.clone();
    split_loop.push(overflow.clone());

    let mut coalesced_loop = Vec::new();
    for f in &loop_frames {
        coalesced_loop.extend_from_slice(f);
    }
    coalesced_loop.extend_from_slice(&overflow);

    let (ended_split_rep, events_split_rep) = run_case(split_loop);
    let (ended_coalesced_rep, events_coalesced_rep) = run_case(vec![coalesced_loop]);
    assert_eq!(ended_split_rep, Ended::Error);
    assert_eq!(ended_coalesced_rep, Ended::Error);
    assert_eq!(events_coalesced_rep, events_split_rep);
    assert_eq!(
        events_coalesced_rep
            .last()
            .and_then(|e| e.get("code").as_str()),
        Some("repetition_loop")
    );
}

#[test]
fn native_stream_thinking_capped_default_turn_is_linear_bounded_and_chunk_invariant() {
    // F2: default thinking-capped turn (`thinking_off == false`, `effort == "high"`) runs
    // `Cap::step` before `Turn::feed`. Verify 16,384 x 256 B newline-free chunks + overflow
    // complete in O(N) time and fail cleanly with `Ended::Error` (no O(N^2) hang in `Cap`).
    let mut p_overflow = prepared_for_native(false);
    p_overflow.thinking_off = false;
    p_overflow.effort = "high".to_owned();

    let piece = vec![b'q'; 256];
    let mut tiny_chunks = Vec::with_capacity((MAX_SSE_LINE_BYTES / piece.len()) + 2);
    for _ in 0..(MAX_SSE_LINE_BYTES / piece.len()) {
        tiny_chunks.push(piece.clone());
    }
    tiny_chunks.push(b"!".to_vec());

    let host_overflow = StreamScriptHost::new(vec![tiny_chunks]);
    let started = std::time::Instant::now();
    let ended = block_on(native::run(
        &host_overflow,
        &Process::default(),
        &test_helpers(),
        &p_overflow,
    ));
    assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
    assert_eq!(ended, Ended::Error);
    assert_eq!(
        host_overflow
            .events()
            .last()
            .and_then(|e| e.get("type").as_str()),
        Some("error")
    );

    // Also verify thinking-capped stream with reasoning + answer + finish_reason:"length" is
    // 100% invariant between full-chunk and 1-byte delivery.
    let capped_stream = concat!(
        "data: {\"id\":\"cap-1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Step 1 日本語 🚀\"}}]}\r\n",
        "data: {\"id\":\"cap-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Answer 👨‍👩‍👧‍👦\"}}]}\n",
        "data: {\"id\":\"cap-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n"
    )
    .as_bytes();

    let run_capped = |chunks: Vec<Vec<u8>>| {
        let mut p = prepared_for_native(false);
        p.thinking_off = false;
        p.effort = "high".to_owned();
        let host = StreamScriptHost::new(vec![chunks]);
        let ended = block_on(native::run(&host, &Process::default(), &test_helpers(), &p));
        (ended, host.events())
    };

    let (ended_full, events_full) = run_capped(vec![capped_stream.to_vec()]);
    let (ended_1b, events_1b) = run_capped(capped_stream.chunks(1).map(<[u8]>::to_vec).collect());
    assert_eq!(ended_full, Ended::Done);
    assert_eq!(ended_1b, Ended::Done);
    assert_eq!(events_1b, events_full);
    assert!(events_full
        .iter()
        .any(|e| e.get("type").as_str() == Some("warning")));
}
