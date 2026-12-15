//! noevia-rs#912 (and #897): with the composer's Web chip OFF no web search is offered, so the tool
//! gate can neither prefetch nor require it, on a new chat or after an ON turn in the same chat.
//!
//! The web client sends `turnToolboxes: ["web-search"]` only while the chip is ON
//! (noevia-web src/v2/data/chat-streams.ts `readPref('webSearch')`), and nothing while it is OFF.
//! Automatic used to add the web-search box for a message that "wants the web" (`latest ...`) and
//! carried it from earlier turns, so a chip-OFF turn was still offered `web_search` and the gate's
//! `rule=search` prefetch ran it. Synthetic, QA-named inputs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chat_prepare::offer::{self, OfferInput, ToolTurn};
use chat_prepare::toolboxes::{Toolbox, Writes};
use chat_prepare::tools_mode;
use chat_prepare::Entry;
use js_json::JValue;

const NEW_Q: &str = "QA 912 web off check: what is the latest stable Node.js LTS release version?";
const Q1: &str = "QA 912: what is the latest stable Python release version?";
const Q2: &str = "QA 912: and what is the latest stable Go release?";

fn mk_box(id: &str, label: &str, tool: &str) -> Toolbox {
    Toolbox {
        id: id.to_string(),
        label: label.to_string(),
        source: "builtin".to_string(),
        in_app: true,
        server: None,
        tools: vec![JValue::obj([(
            "function",
            JValue::obj([("name", JValue::Str(tool.to_string()))]),
        )])],
        reads: vec![tool.to_string()],
    }
}

fn entry(role: &str, content: &str, name: Option<&str>) -> Entry {
    Entry {
        role: role.to_string(),
        content: content.to_string(),
        name: name.map(str::to_string),
        ..Entry::default()
    }
}

/// Q1 asked with the chip ON: the web client resends its public read (#1700 `finishedReads`).
fn on_turn_history() -> Vec<Entry> {
    vec![
        entry("user", Q1, None),
        entry("tool", "QA synthetic search results", Some("web_search")),
        entry("assistant", "QA synthetic answer: Python 3.14.", None),
    ]
}

struct Turn {
    selected: Vec<String>,
    added: Vec<String>,
    tool_names: Vec<String>,
    scope: String,
}

/// One free-chat turn (no project: Tools Automatic) through `select` and `offer`, as
/// chat_prepare_native.rs runs it (local, no ranking).
fn run(message: &str, history: &[Entry], chip_on: bool) -> Turn {
    let boxes = vec![
        mk_box("core", "Core", "current_time"),
        mk_box("web-search", "Web search", "web_search"),
        mk_box("offline-wikipedia", "Offline Wikipedia", "wiki_search"),
        mk_box("diary", "Diary", "diary_read_month"),
    ];
    let chips = if chip_on {
        JValue::Arr(vec![JValue::Str("web-search".to_string())])
    } else {
        JValue::Undefined
    };
    let writes = Writes::new(&boxes, &|_| false);
    let ready = |_: &Toolbox| true;
    let account_ready = |_: &str| true;
    let turn = ToolTurn {
        policy: Default::default(),
        project: &JValue::Null,
        // Production passes the Diary extras project id (chat_prepare_native.rs).
        diary_extras_id: Some("qa-912-diary-extras"),
        message,
        history,
        turn_toolboxes: &chips,
        web_chip: None,
        compact_only: false,
        boxes: &boxes,
        connected: &[],
        diary_enabled: true,
        oauth_ids: &[],
        account_ready: &account_ready,
        automatic_ready: &ready,
        writes: &writes,
        local: true,
        strip_private: false,
        cloud_ungranted: false,
    };
    let sel = offer::select(&turn);
    assert!(sel.automatic_tools, "a free chat is Tools: Automatic");
    let policy_blocks = |_: &str, _: bool| false;
    let prefill = |_: &str, _: Option<&str>| Some(100_000.0);
    let o = offer::offer(
        &turn,
        &sel,
        OfferInput {
            ranked: None,
            model: "qa-local-model",
            prefill: &prefill,
            machine_scope: None,
            policy_blocks: &policy_blocks,
            template_gate: false,
        },
    )
    .unwrap();
    Turn {
        selected: sel.selected,
        added: sel.added,
        tool_names: o
            .resolved
            .tools
            .iter()
            .filter_map(|t| t.get("function").get("name").as_str().map(str::to_string))
            .collect(),
        scope: o.scope.get("text").as_str().unwrap_or_default().to_string(),
    }
}

fn has(v: &[String], id: &str) -> bool {
    v.iter().any(|x| x == id)
}

fn assert_no_web(t: &Turn) {
    assert!(
        !has(&t.selected, "web-search"),
        "selected: {:?}",
        t.selected
    );
    assert!(!has(&t.added, "web-search"), "added: {:?}", t.added);
    assert!(
        !has(&t.tool_names, "web_search"),
        "the tool gate is shown: {:?}",
        t.tool_names
    );
    assert!(!t.scope.contains("Web search"), "Using: {}", t.scope);
}

fn assert_web(t: &Turn) {
    assert!(has(&t.selected, "web-search"), "selected: {:?}", t.selected);
    assert!(
        has(&t.tool_names, "web_search"),
        "the tool gate is shown: {:?}",
        t.tool_names
    );
    assert!(t.scope.contains("Web search"), "Using: {}", t.scope);
}

#[test]
fn the_questions_want_the_web() {
    // The precondition of the bug: without the chip, Automatic's own reading asks for the web.
    for q in [NEW_Q, Q1, Q2] {
        assert!(tools_mode::wants_web(q), "{q}");
    }
    assert!(tools_mode::carried_public_boxes(
        &on_turn_history(),
        &[mk_box("web-search", "Web search", "web_search")]
    )
    .iter()
    .any(|id| id == "web-search"));
}

#[test]
fn chip_off_new_chat_offers_no_web_search() {
    assert_no_web(&run(NEW_Q, &[], false));
}

#[test]
fn chip_off_after_an_on_turn_offers_no_web_search() {
    // Same chat, the chip turned OFF after Q1: a web question and a plain one.
    assert_no_web(&run(Q2, &on_turn_history(), false));
    assert_no_web(&run(
        "QA 912: reply with just two words: CLEAR SKIES.",
        &on_turn_history(),
        false,
    ));
}

#[test]
fn chip_on_still_offers_web_search() {
    assert_web(&run(NEW_Q, &[], true));
    assert_web(&run(Q2, &on_turn_history(), true));
    assert_web(&run("QA 912: hello", &[], true));
}

#[test]
fn chip_off_keeps_the_other_automatic_boxes() {
    // Offline Wikipedia (local, no egress) and the Diary are still Automatic's.
    let wiki = run("QA 912: look it up on wikipedia: the Rhine", &[], false);
    assert!(
        has(&wiki.added, "offline-wikipedia"),
        "added: {:?}",
        wiki.added
    );
    assert_no_web(&wiki);
    let diary = run("QA 912: what is in my diary recently?", &[], false);
    assert!(has(&diary.added, "diary"), "added: {:?}", diary.added);
    assert_no_web(&diary);
}
