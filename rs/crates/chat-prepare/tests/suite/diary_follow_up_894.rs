//! noevia-rs#894: a Diary chat's follow-up turn keeps the Diary toolbox on a local route.
//!
//! The web client sends a finished reply's text, never its private tool reads (#1700), so on the
//! live path the history of a Diary chat is `[user Q1, assistant A1]` with no `diary_*` tool entry.
//! A follow-up that does not say "diary" must still carry the Diary on a local turn, and must never
//! carry it to a cloud turn (#1702).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chat_prepare::offer::{self, OfferInput, ToolTurn};
use chat_prepare::toolboxes::{Toolbox, Writes};
use chat_prepare::tools_mode;
use chat_prepare::Entry;
use js_json::JValue;

const Q1: &str = "What is in my diary recently?";
const Q2: &str = "Which files are listed there right now, and what was the most recent entry?";

fn mk_box(id: &str, tool: &str) -> Toolbox {
    Toolbox {
        id: id.to_string(),
        label: id.to_string(),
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

fn entry(role: &str, content: &str) -> Entry {
    Entry {
        role: role.to_string(),
        content: content.to_string(),
        ..Entry::default()
    }
}

/// The history the web client sends for Q2: Q1 and its answer, no tool entries (#1700).
fn live_history() -> Vec<Entry> {
    vec![
        entry("user", Q1),
        entry(
            "assistant",
            "Your recent diary entries (synthetic QA): November 16 - Chat memory 9% full.",
        ),
    ]
}

struct Turn {
    selected: Vec<String>,
    routed_ids: Vec<String>,
    tool_names: Vec<String>,
}

/// One turn through `select` and `offer`, as chat_prepare_native.rs runs it, with the router's
/// top-k (`ranked`) leaving the Diary out the way the embedding router does for a follow-up that
/// never names it.
fn run(message: &str, history: &[Entry], local: bool, cloud_ungranted: bool) -> Turn {
    let boxes = vec![
        mk_box("core", "current_time"),
        mk_box("web-search", "web_search"),
        mk_box("diary", "diary_read_month"),
    ];
    let project = JValue::obj([
        ("id", JValue::Str("qa-894".to_string())),
        ("toolsMode", JValue::Str("auto".to_string())),
        (
            "toolboxes",
            JValue::Arr(vec![JValue::Str("core".to_string())]),
        ),
    ]);
    let writes = Writes::new(&boxes, &|_| false);
    let ready = |_: &Toolbox| true;
    let account_ready = |_: &str| true;
    let connected: Vec<String> = Vec::new();
    let oauth_ids: Vec<String> = Vec::new();
    let turn = ToolTurn {
        policy: Default::default(),
        project: &project,
        diary_extras_id: None,
        message,
        history,
        turn_toolboxes: &JValue::Null,
        web_chip: None,
        compact_only: false,
        boxes: &boxes,
        connected: &connected,
        diary_enabled: true,
        oauth_ids: &oauth_ids,
        account_ready: &account_ready,
        automatic_ready: &ready,
        writes: &writes,
        local,
        strip_private: false,
        cloud_ungranted,
    };
    let sel = offer::select(&turn);
    let policy_blocks = |_: &str, _: bool| false;
    let prefill = |_: &str, _: Option<&str>| Some(100_000.0);
    let offered = offer::offer(
        &turn,
        &sel,
        OfferInput {
            ranked: Some(vec!["core".to_string()]),
            model: if local { "local-model" } else { "cloud-model" },
            prefill: &prefill,
            machine_scope: None,
            policy_blocks: &policy_blocks,
            template_gate: false,
        },
    )
    .unwrap();
    Turn {
        selected: sel.selected,
        routed_ids: offered.routing.ids,
        tool_names: offered
            .active_tools
            .iter()
            .filter_map(|t| t.get("function").get("name").as_str().map(str::to_string))
            .collect(),
    }
}

fn has(v: &[String], id: &str) -> bool {
    v.iter().any(|x| x == id)
}

#[test]
fn follow_up_keeps_the_diary_on_a_local_route() {
    let t = run(Q2, &live_history(), true, false);
    assert!(has(&t.selected, "diary"), "selected: {:?}", t.selected);
    assert!(has(&t.routed_ids, "diary"), "routed: {:?}", t.routed_ids);
    assert!(
        has(&t.tool_names, "diary_read_month"),
        "tools: {:?}",
        t.tool_names
    );
}

#[test]
fn follow_up_never_carries_the_diary_to_a_cloud_route() {
    // An off-box turn (`automaticLocal` false), with and without the ungranted-cloud strip.
    for cloud_ungranted in [false, true] {
        let t = run(Q2, &live_history(), false, cloud_ungranted);
        assert!(!has(&t.selected, "diary"), "selected: {:?}", t.selected);
        assert!(!has(&t.routed_ids, "diary"), "routed: {:?}", t.routed_ids);
        assert!(
            !has(&t.tool_names, "diary_read_month"),
            "tools: {:?}",
            t.tool_names
        );
    }
}

#[test]
fn first_turn_routing_is_unchanged() {
    // Q1 itself routes the Diary on a local turn.
    let q1 = run(Q1, &[], true, false);
    assert!(has(&q1.routed_ids, "diary"), "routed: {:?}", q1.routed_ids);
    // A first turn that does not ask for the Diary gets none, local or cloud.
    for local in [true, false] {
        let t = run(Q2, &[], local, false);
        assert!(!has(&t.selected, "diary"), "selected: {:?}", t.selected);
        assert!(!has(&t.tool_names, "diary_read_month"));
    }
}

#[test]
fn the_carry_ends_after_the_window_or_a_newer_private_ask() {
    let boxes = vec![
        mk_box("diary", "diary_read_month"),
        mk_box("nextcloud-notes", "notes_read"),
    ];
    assert!(tools_mode::carried_local_diary(&live_history(), &boxes));
    // Three newer user turns: the Diary turn is outside CARRY_USER_TURNS.
    let mut old = live_history();
    for q in ["and then?", "ok", "thanks"] {
        old.push(entry("user", q));
        old.push(entry("assistant", "sure"));
    }
    assert!(!tools_mode::carried_local_diary(&old, &boxes));
    // A newer turn that asked for another private box (notes) ends the Diary carry.
    let mut moved = live_history();
    moved.push(entry("user", "check my notes for the shopping list"));
    moved.push(entry("assistant", "done"));
    assert!(!tools_mode::carried_local_diary(&moved, &boxes));
}
