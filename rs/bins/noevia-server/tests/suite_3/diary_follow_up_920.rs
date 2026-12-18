//! noevia-rs#920 (part 1) and #933 on the native chat prepare: the turn's Diary box comes from
//! `chat_prepare` (the #894 carry), and its tool gate is `chat_decision_native::gate_evaluate`, the
//! one the native prepare runs before the first model turn (a `require` decision becomes the native
//! executor's first-round `tool_choice: "required"`).
//!
//! The live history of a Diary chat is `[user Q1, assistant A1]`: the client never sends the Diary
//! reads back (#1700), so a carried follow-up that asks for Diary content and runs no Diary tool
//! answers from the model's own earlier prose (PB42 r5 A2/A4, PB43 live proof: 2 of 3 follow-ups).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chat_prepare::toolboxes::Toolbox;
use chat_prepare::tools_mode;
use chat_prepare::Entry;
use js_json::JValue;
use noevia_server::chat_decision_native as native;

/// The Diary box's reads as the turn offers them (mcp_internal_tools.v1.json), and one core tool.
const TOOLS: &str = r#"[
  {"type":"function","function":{"name":"diary_read_today","description":"Read today's diary entries.","parameters":{"type":"object","properties":{},"required":[]}}},
  {"type":"function","function":{"name":"diary_read_month","description":"Read one month of diary entries. month is YYYY-MM.","parameters":{"type":"object","properties":{"month":{"type":"string","description":"YYYY-MM"}},"required":["month"]}}},
  {"type":"function","function":{"name":"diary_list_months","description":"List the months that have diary entries.","parameters":{"type":"object","properties":{},"required":[]}}},
  {"type":"function","function":{"name":"current_time","description":"The current date and time.","parameters":{"type":"object","properties":{},"required":[]}}}
]"#;

fn entry(role: &str, content: &str) -> Entry {
    Entry {
        role: role.to_string(),
        content: content.to_string(),
        ..Entry::default()
    }
}

fn diary_box() -> Toolbox {
    Toolbox {
        id: "diary".to_string(),
        label: "Diary".to_string(),
        source: "builtin".to_string(),
        in_app: true,
        server: None,
        tools: vec![JValue::obj([(
            "function",
            JValue::obj([("name", JValue::Str("diary_read_month".to_string()))]),
        )])],
        reads: vec!["diary_read_month".to_string()],
    }
}

/// The PB43 live-proof history before the follow-up.
fn history() -> Vec<Entry> {
    vec![
        entry(
            "user",
            "What did I write in my diary most recently? Give the date and one detail.",
        ),
        entry(
            "assistant",
            "Your most recent diary entry is from Tuesday, November 24, 2026 (synthetic QA).",
        ),
    ]
}

async fn gate(message: &str) -> Option<JValue> {
    let tools = match js_json::wtf16::parse(TOOLS).unwrap() {
        JValue::Arr(a) => a,
        _ => unreachable!(),
    };
    let timeout = JValue::Num(1500.0);
    // No decision service: only the Stage 1 rules can decide, as on a turn whose service is down.
    let cfg = native::GateConfig {
        backend: None,
        timeout_ms: &timeout,
        bias: None,
        web_chip: false,
        connector_ranks: None,
    };
    native::gate_evaluate(message, &tools, &|n: &str| n != "diary_append", &cfg)
        .await
        .expect("the port answers")
        .decision
}

fn required(d: &Option<JValue>) -> Option<String> {
    let d = d.as_ref()?;
    (d.get("mode").as_str() == Some("require")).then(|| d.get("tool").as_str().unwrap().to_owned())
}

#[tokio::test]
async fn a_carried_diary_follow_up_that_asks_for_diary_content_must_call_a_diary_tool() {
    let boxes = vec![diary_box()];
    for q2 in [
        "And what did I write the time before that?",
        "What about the week before?",
        "List the dates you found.",
        // PB44 r2 (the round that invented a 10 Nov entry with no Diary read): Q2 and Q3.
        "Summarise both in one sentence.",
    ] {
        // The follow-up never says "diary": the Diary is offered only because it is carried.
        assert!(
            !tools_mode::automatic_boxes_for(q2).contains(&"diary"),
            "{q2}"
        );
        assert!(tools_mode::carried_local_diary(&history(), &boxes), "{q2}");
        let d = gate(q2).await;
        assert_eq!(
            required(&d).as_deref(),
            Some("diary_read_month"),
            "{q2}: {d:?}"
        );
    }
}

#[tokio::test]
async fn a_carried_follow_up_that_only_reshapes_the_answer_is_left_to_the_model() {
    for q2 in [
        "Summarise that in two sentences.",
        "Make it shorter",
        "Thanks!",
    ] {
        assert_eq!(gate(q2).await, None, "{q2}");
    }
}

#[tokio::test]
async fn the_933_prompt_is_not_a_diary_turn_and_carries_no_diary() {
    let q = "QA pb43 r5: write a 400-word story about a lighthouse keeper (Diary)";
    assert!(!tools_mode::automatic_boxes_for(q).contains(&"diary"));
    // Even where a Diary tool is offered, nothing is forced.
    assert_eq!(gate(q).await, None);
    // And a later follow-up in that chat does not carry the Diary because of it.
    let boxes = vec![diary_box()];
    let after = vec![entry("user", q), entry("assistant", "Once upon a time...")];
    assert!(!tools_mode::carried_local_diary(&after, &boxes));
}
