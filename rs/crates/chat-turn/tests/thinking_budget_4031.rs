//! #4031: short coding prompt thinking-budget and dual-field reasoning accounting tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use chat_turn::cap::{remaining_cap, Cap, Cut, Step};
use chat_turn::round::{Exchange, Round};
use context_fit::thinking;

fn sse_delta(delta: &str) -> Vec<u8> {
    format!("data: {{\"choices\":[{{\"delta\":{delta}}}]}}\n\n").into_bytes()
}

#[test]
fn short_coding_prompt_197_token_reply_does_not_exhaust_default_thinking_budget_4031() {
    let budget = thinking::output_budget(262_144);
    assert_eq!(budget, 8192);
    let cap_tokens = thinking::thinking_cap("default", budget);
    assert_eq!(cap_tokens, 2048);

    // ~197 tokens of reasoning (~700 chars) followed by a 10-line parse_semver Python answer
    // must pass cleanly with zero budget cut.
    let mut cap = Cap::new(cap_tokens);
    let short_thought =
        "Split s on '.', validate 3 non-negative integer parts, raise ValueError otherwise. "
            .repeat(8);
    assert!(short_thought.len() < 1000);
    assert!(matches!(
        cap.step(Some(&sse_delta(&format!(
            "{{\"reasoning_content\":\"{short_thought}\"}}"
        )))),
        Step::Pass(_)
    ));
    let answer = "def parse_semver(s): parts = s.split('.'); return tuple(int(p) for p in parts)";
    assert!(matches!(
        cap.step(Some(&sse_delta(&format!("{{\"content\":\"{answer}\"}}")))),
        Step::Pass(_)
    ));
    assert!(matches!(cap.step(Some(b"data: [DONE]\n\n")), Step::Pass(_)));
    assert!(matches!(cap.step(None), Step::End));
    assert!(!cap.forced());
}

#[test]
fn dual_reasoning_content_and_reasoning_frame_does_not_double_count_budget_4031() {
    let mut ex = Exchange::new("synthetic-35b", 0.0, true);
    let mut round = Round::default();
    let mut out = Vec::new();
    let text = "a".repeat(800);
    let payload = format!(
        "{{\"choices\":[{{\"delta\":{{\"reasoning_content\":\"{text}\",\"reasoning\":\"{text}\"}}}}]}}"
    );
    ex.frame(
        &mut round,
        &payload,
        10.0,
        &|_, a| a.to_owned(),
        &|_, _| "err".to_owned(),
        &mut out,
    );
    assert_eq!(
        round.budget_reasoning_chars, 800,
        "dual-field SSE frame must count thinking chars once, not 1600"
    );
    // With cap 2048 and 800 chars (200 tokens at 4 chars/tok), remaining cap is 1848 (not 1648).
    assert_eq!(
        remaining_cap(Some(2048), round.budget_reasoning_chars),
        Some(1848)
    );
}

#[test]
fn real_budget_overrun_triggers_cap_cut_4031() {
    let mut cap = Cap::new(512);
    // 512 * 2.5 = 1280 chars; 1300 chars of reasoning with no content triggers Cut::Cap.
    let long_thought = "x".repeat(1300);
    assert!(matches!(
        cap.step(Some(&sse_delta(&format!(
            "{{\"reasoning_content\":\"{long_thought}\"}}"
        )))),
        Step::Cut { cut: Cut::Cap, .. }
    ));
    assert!(cap.forced());
}
