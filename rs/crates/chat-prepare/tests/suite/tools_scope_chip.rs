//! noevia-web#284 (B2): a box the composer's chips (`body.turnToolboxes`) add for the turn is named
//! in the reply's "Using:" scope, as chat.cjs `scopeIds` names Automatic's additions; a chip for a
//! box the project already carries adds nothing and so names nothing. Synthetic, QA-named inputs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chat_prepare::offer::{self, Offer, OfferInput, ToolTurn};
use chat_prepare::toolboxes::{Toolbox, Writes};
use js_json::JValue;

fn qa_box(id: &str, label: &str, tool: &str) -> Toolbox {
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

fn strs(ids: &[&str]) -> JValue {
    JValue::Arr(ids.iter().map(|s| JValue::Str((*s).to_string())).collect())
}

fn turn_scope(project_boxes: &[&str], chips: &[&str]) -> Offer {
    let boxes = vec![
        qa_box("core", "Core", "core_time"),
        qa_box("web-search", "Web search", "web_search"),
    ];
    let project = JValue::obj([
        ("id", JValue::Str("qa-project".to_string())),
        ("toolsMode", JValue::Str("manual".to_string())),
        ("toolboxes", strs(project_boxes)),
    ]);
    let turn_toolboxes = strs(chips);
    let writes = Writes::new(&boxes, &|_| false);
    let ready = |_: &Toolbox| true;
    let account_ready = |_: &str| true;
    let turn = ToolTurn {
        policy: Default::default(),
        project: &project,
        diary_extras_id: None,
        message: "QA question",
        history: &[],
        turn_toolboxes: &turn_toolboxes,
        web_chip: None,
        compact_only: false,
        boxes: &boxes,
        connected: &[],
        diary_enabled: false,
        oauth_ids: &[],
        account_ready: &account_ready,
        automatic_ready: &ready,
        writes: &writes,
        local: true,
        strip_private: false,
        cloud_ungranted: false,
    };
    let sel = offer::select(&turn);
    assert!(
        sel.added.is_empty(),
        "a Manual turn has no Automatic additions"
    );
    let policy_blocks = |_: &str, _: bool| false;
    let prefill = |_: &str, _: Option<&str>| Some(100_000.0);
    offer::offer(
        &turn,
        &sel,
        OfferInput {
            ranked: None,
            model: "qa-model",
            prefill: &prefill,
            machine_scope: None,
            policy_blocks: &policy_blocks,
            template_gate: false,
        },
    )
    .unwrap()
}

fn scope_ids(scope: &JValue) -> Vec<String> {
    match scope.get("boxes") {
        JValue::Arr(items) => items
            .iter()
            .filter_map(|b| b.get("id").as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

#[test]
fn a_chip_that_adds_a_box_names_it_in_the_scope() {
    let o = turn_scope(&["core"], &["web-search"]);
    assert!(!o.routing.routed && !o.routing.narrowed);
    let text = o.scope.get("text").as_str().unwrap_or_default().to_string();
    assert!(
        text.contains("Web search"),
        "tools_scope text should name the chip's box, got {text:?}"
    );
    assert!(
        scope_ids(&o.scope).iter().any(|id| id == "web-search"),
        "tools_scope boxes should carry web-search, got {:?}",
        o.scope
    );
}

#[test]
fn a_chip_for_a_box_the_project_already_has_names_nothing() {
    let o = turn_scope(&["core", "web-search"], &["web-search"]);
    assert_eq!(o.scope.get("text").as_str(), Some(""));
    assert!(
        matches!(o.scope.get("boxes"), JValue::Undefined),
        "no boxes without a scope, got {:?}",
        o.scope
    );
}
