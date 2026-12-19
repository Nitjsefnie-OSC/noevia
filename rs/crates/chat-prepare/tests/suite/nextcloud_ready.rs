//! #3492 (live QA): with the account's Nextcloud connection not usable (Settings showed it disconnected), a chat whose
//! tool list named the Nextcloud Files box was still offered its tools; the model called one and got only an error.
//! A box on the Nextcloud MCP server now reaches a turn only when the account's own Nextcloud connection is usable
//! (`automatic_ready`, core's `automaticToolsReady`), whichever way the box was chosen: the project's hand-picked
//! list, the composer's per-turn pick, or Automatic. core's chat.cjs does this since #3522; this is the native
//! prepare's own `request_toolboxes` (production runs it with NOEVIA_RUST_CHAT_PREPARE=1). Synthetic boxes only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chat_prepare::offer::{self, ToolTurn};
use chat_prepare::toolboxes::{Toolbox, Writes};
use js_json::JValue;

fn function(name: &str) -> JValue {
    JValue::obj([
        ("type", JValue::from("function")),
        (
            "function",
            JValue::obj([
                ("name", JValue::from(name)),
                ("description", JValue::from("Synthetic tool.")),
                (
                    "parameters",
                    JValue::obj([("type", JValue::from("object"))]),
                ),
            ]),
        ),
    ])
}

fn mcp_box(id: &str, server: &str, tool: &str) -> Toolbox {
    Toolbox {
        id: id.into(),
        label: id.into(),
        source: "mcp".into(),
        in_app: false,
        server: Some(server.into()),
        tools: vec![function(tool)],
        reads: vec![tool.into()],
    }
}

fn catalogue() -> Vec<Toolbox> {
    vec![
        mcp_box("web-search", "synthetic-search", "tavily_search"),
        mcp_box("nextcloud-files", "nextcloud", "nc_webdav_list_directory"),
        mcp_box("nextcloud-notes", "nextcloud", "nc_notes_search_notes"),
    ]
}

fn project(boxes: &[&str]) -> JValue {
    JValue::obj([
        ("id", JValue::from("qa-project")),
        ("toolsMode", JValue::from("manual")),
        (
            "toolboxes",
            JValue::Arr(boxes.iter().map(|b| JValue::from(*b)).collect()),
        ),
    ])
}

/// What the turn's boxes are, for an account whose Nextcloud connection is `nextcloud_usable`.
fn request(project: &JValue, turn_toolboxes: &JValue, nextcloud_usable: bool) -> Vec<String> {
    let boxes = catalogue();
    let not_write = |_: &str| false;
    let writes = Writes::new(&boxes, &not_write);
    let signed_in = |_: &str| true;
    // The production closure's rule for these boxes (chat_prepare_native.rs `toolbox_ready`).
    let ready = |b: &Toolbox| b.server.as_deref() != Some("nextcloud") || nextcloud_usable;
    let turn = ToolTurn {
        policy: Default::default(),
        project,
        diary_extras_id: None,
        message: "List my files.",
        history: &[],
        turn_toolboxes,
        web_chip: None,
        compact_only: false,
        boxes: &boxes,
        connected: &[],
        diary_enabled: false,
        oauth_ids: &[],
        account_ready: &signed_in,
        automatic_ready: &ready,
        writes: &writes,
        local: true,
        strip_private: false,
        cloud_ungranted: false,
    };
    offer::request_toolboxes(&turn, &[])
}

fn has(ids: &[String], id: &str) -> bool {
    ids.iter().any(|i| i == id)
}

#[test]
fn a_hand_picked_nextcloud_box_is_not_offered_while_the_connection_is_not_usable() {
    let p = project(&["core", "nextcloud-files"]);
    let ids = request(&p, &JValue::Null, false);
    assert!(!has(&ids, "nextcloud-files"), "{ids:?}");
    assert!(has(&ids, "core"), "the rest of the list stays: {ids:?}");
}

#[test]
fn the_same_hand_picked_box_is_offered_once_the_connection_is_usable() {
    let p = project(&["core", "nextcloud-files"]);
    let ids = request(&p, &JValue::Null, true);
    assert!(has(&ids, "nextcloud-files"), "{ids:?}");
}

#[test]
fn every_nextcloud_box_of_the_list_is_dropped_while_not_usable() {
    let p = project(&["core", "nextcloud-files", "nextcloud-notes"]);
    let ids = request(&p, &JValue::Null, false);
    assert!(
        !has(&ids, "nextcloud-files") && !has(&ids, "nextcloud-notes"),
        "{ids:?}"
    );
}

#[test]
fn boxes_on_other_servers_are_untouched_when_nextcloud_is_not_usable() {
    let p = project(&["core", "web-search", "nextcloud-files"]);
    let ids = request(&p, &JValue::Null, false);
    assert!(has(&ids, "web-search"), "{ids:?}");
    assert!(!has(&ids, "nextcloud-files"), "{ids:?}");
}

#[test]
fn a_box_picked_for_this_turn_in_the_composer_is_dropped_too() {
    let p = project(&["core"]);
    let pick = JValue::Arr(vec![JValue::from("nextcloud-files")]);
    assert!(has(&request(&p, &pick, true), "nextcloud-files"));
    assert!(!has(&request(&p, &pick, false), "nextcloud-files"));
}
