//! #3992: Rust-native webMode (on/auto/off), account web permissions, routing pin,
//! and turn footer (`tools_scope`) derived from the real per-turn enabled tool set.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
use chat_prepare::offer::{self, OfferInput, ToolPolicy, ToolTurn};
use chat_prepare::toolboxes::{Toolbox, Writes};
use chat_prepare::web_need::{self, Inputs, WebChoice};
use js_json::JValue;

fn fn_tool(name: &str) -> JValue {
    JValue::obj([
        ("type", JValue::from("function")),
        (
            "function",
            JValue::obj([
                ("name", JValue::from(name)),
                ("description", JValue::from(name)),
                (
                    "parameters",
                    JValue::obj([("type", JValue::from("object"))]),
                ),
            ]),
        ),
    ])
}

fn catalogue() -> Vec<Toolbox> {
    vec![
        Toolbox {
            id: "core".into(),
            label: "Core".into(),
            source: "builtin".into(),
            server: None,
            in_app: false,
            tools: vec![fn_tool("get_current_time")],
            reads: vec!["get_current_time".into()],
        },
        Toolbox {
            id: "web-search".into(),
            label: "Web search".into(),
            source: "mcp".into(),
            server: Some("tavily".into()),
            in_app: false,
            tools: vec![
                fn_tool("tavily_search"),
                fn_tool("tavily_extract"),
                fn_tool("tavily_research"),
            ],
            reads: vec![
                "tavily_search".into(),
                "tavily_extract".into(),
                "tavily_research".into(),
            ],
        },
        Toolbox {
            id: "gdrive".into(),
            label: "Google Drive".into(),
            source: "mcp".into(),
            server: Some("gdrive".into()),
            in_app: false,
            tools: vec![fn_tool("drive_search_files"), fn_tool("drive_read_file")],
            reads: vec!["drive_search_files".into(), "drive_read_file".into()],
        },
    ]
}

struct Case<'a> {
    message: &'a str,
    web_mode: Option<&'a str>,
    web_chip: Option<bool>,
    personal_on: Vec<String>,
    off: Vec<String>,
    connected: Vec<String>,
    blocked: Vec<&'a str>,
    ranked: Option<Vec<String>>,
}

impl Default for Case<'_> {
    fn default() -> Self {
        Self {
            message: "Summarise this short note for me.",
            web_mode: Some("auto"),
            web_chip: None,
            personal_on: Vec::new(),
            off: Vec::new(),
            connected: Vec::new(),
            blocked: Vec::new(),
            ranked: None,
        }
    }
}

struct Out {
    tools: Vec<String>,
    scope_text: String,
    scope_ids: Vec<String>,
}

fn run_native(c: Case<'_>) -> Out {
    let boxes = catalogue();
    let user_off = c.off.iter().any(|id| id == "web-search");
    let plan = web_need::plan(&Inputs {
        web_mode: c.web_mode,
        web_chip: c.web_chip,
        user_off,
        diary_context: false,
        compact: false,
        has_web_box: true,
        tools_possible: true,
    });
    let decided = web_need::conclude(&plan, c.message, None);
    let project = JValue::obj([
        ("id", JValue::from("qa-project")),
        ("toolsMode", JValue::from("auto")),
    ]);
    let no_write = |_n: &str| false;
    let writes = Writes::new(&boxes, &no_write);
    let ready = |_b: &Toolbox| true;
    let acct_ready = |_id: &str| true;
    let turn = ToolTurn {
        policy: ToolPolicy::for_turn(false, c.personal_on, c.off),
        project: &project,
        diary_extras_id: None,
        message: c.message,
        history: &[],
        turn_toolboxes: &JValue::Undefined,
        web_chip: decided.chip,
        compact_only: false,
        boxes: &boxes,
        connected: &c.connected,
        diary_enabled: false,
        oauth_ids: &[],
        account_ready: &acct_ready,
        automatic_ready: &ready,
        writes: &writes,
        local: true,
        strip_private: false,
        cloud_ungranted: false,
    };
    let sel = offer::select(&turn);
    let prefill = |_m: &str, _s: Option<&str>| None;
    let policy_blocks = |name: &str, _write: bool| c.blocked.contains(&name);
    let offered = offer::offer(
        &turn,
        &sel,
        OfferInput {
            ranked: c.ranked,
            model: "qa-model",
            prefill: &prefill,
            machine_scope: None,
            policy_blocks: &policy_blocks,
            template_gate: false,
        },
    )
    .expect("offer");
    let tools = offered
        .resolved
        .tools
        .iter()
        .filter_map(|t| t.get("function").get("name").as_str().map(str::to_string))
        .collect();
    let scope_text = offered.scope.get("text").as_str().unwrap_or("").to_string();
    let scope_ids = match offered.scope.get("boxes") {
        JValue::Arr(items) => items
            .iter()
            .filter_map(|b| b.get("id").as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    Out {
        tools,
        scope_text,
        scope_ids,
    }
}

#[test]
fn web_mode_auto_ignores_stray_web_chip_true() {
    assert_eq!(
        web_need::web_choice(Some("auto"), Some(true), false),
        WebChoice::Auto
    );
    assert_eq!(
        web_need::web_choice(Some("auto"), Some(true), true),
        WebChoice::Off
    );
    let out = run_native(Case {
        web_mode: Some("auto"),
        web_chip: Some(true),
        ..Default::default()
    });
    assert!(!out.tools.iter().any(|t| t == "tavily_search"));
}

#[test]
fn web_mode_on_enables_web_tools_and_survives_routing() {
    let out = run_native(Case {
        web_mode: Some("on"),
        ranked: Some(vec!["core".into()]),
        ..Default::default()
    });
    assert!(out.tools.iter().any(|t| t == "tavily_search"));
    assert!(out.tools.iter().any(|t| t == "tavily_extract"));
    assert_eq!(out.scope_ids, vec!["core", "web-search"]);
    assert_eq!(out.scope_text, "Core, Web search");
}

#[test]
fn web_mode_off_refuses_web_tools_even_on_web_wording() {
    let out = run_native(Case {
        message: "What is the latest stable Rust release?",
        web_mode: Some("off"),
        web_chip: Some(true),
        ..Default::default()
    });
    assert!(!out.tools.iter().any(|t| t == "tavily_search"));
    assert!(!out.tools.iter().any(|t| t == "tavily_extract"));
}

#[test]
fn account_without_web_permission_plus_on_keeps_web_off_and_out_of_footer() {
    let out = run_native(Case {
        web_mode: Some("on"),
        blocked: vec!["tavily_search", "tavily_extract", "tavily_research"],
        ..Default::default()
    });
    assert!(!out.tools.iter().any(|t| t == "tavily_search"));
    assert!(!out.tools.iter().any(|t| t == "tavily_extract"));
    assert!(
        !out.scope_ids.iter().any(|id| id == "web-search"),
        "blocked web-search must not appear in tools_scope: {:?}",
        out.scope_ids
    );
    assert_eq!(out.scope_text, "");
}

#[test]
fn footer_lists_google_drive_only_when_enabled_for_the_turn() {
    // Drive connected, OFF in Personal tools -> absent from tools and footer.
    let off = run_native(Case {
        web_mode: Some("on"),
        connected: vec!["gdrive".into()],
        ..Default::default()
    });
    assert!(!off.tools.iter().any(|t| t == "drive_search_files"));
    assert_eq!(off.scope_ids, vec!["core", "web-search"]);
    assert_eq!(off.scope_text, "Core, Web search");

    // Drive connected, ON in Personal tools -> present in tools and footer even on Auto turn.
    let on = run_native(Case {
        web_mode: Some("auto"),
        connected: vec!["gdrive".into()],
        personal_on: vec!["gdrive".into()],
        ..Default::default()
    });
    assert!(on.tools.iter().any(|t| t == "drive_search_files"));
    assert_eq!(on.scope_ids, vec!["core", "gdrive"]);
    assert_eq!(on.scope_text, "Core, Google Drive");

    // Drive connected + ON in Personal tools, but Drive tools blocked by policy -> absent from footer.
    let blocked = run_native(Case {
        web_mode: Some("on"),
        connected: vec!["gdrive".into()],
        personal_on: vec!["gdrive".into()],
        blocked: vec!["drive_search_files", "drive_read_file"],
        ..Default::default()
    });
    assert!(!blocked.tools.iter().any(|t| t == "drive_search_files"));
    assert_eq!(blocked.scope_ids, vec!["core", "web-search"]);
    assert_eq!(blocked.scope_text, "Core, Web search");
}

#[test]
fn partial_account_web_block_with_web_mode_on_3992() {
    // 1. tavily_extract blocked while tavily_search allowed
    let r1 = run_native(Case {
        web_mode: Some("on"),
        blocked: vec!["tavily_extract"],
        ..Default::default()
    });
    assert!(!r1.tools.iter().any(|t| t == "tavily_extract"));
    assert!(r1.tools.iter().any(|t| t == "tavily_search"));
    assert!(!r1.scope_text.contains("tavily_extract"));
    assert_eq!(r1.scope_ids, vec!["core", "web-search"]);

    // 2. Reverse: tavily_search blocked while tavily_extract allowed
    let r2 = run_native(Case {
        message: "Search the web for the latest Go release notes",
        web_mode: Some("on"),
        blocked: vec!["tavily_search"],
        ..Default::default()
    });
    assert!(!r2.tools.iter().any(|t| t == "tavily_search"));
    assert!(r2.tools.iter().any(|t| t == "tavily_extract"));
    assert!(!r2.scope_text.contains("tavily_search"));
    assert_eq!(r2.scope_ids, vec!["core", "web-search"]);

    // 3. tavily_research blocked while tavily_search allowed
    let r3 = run_native(Case {
        web_mode: Some("on"),
        blocked: vec!["tavily_research"],
        ..Default::default()
    });
    assert!(!r3.tools.iter().any(|t| t == "tavily_research"));
    assert!(r3.tools.iter().any(|t| t == "tavily_search"));
    assert!(!r3.scope_text.contains("tavily_research"));

    // 4. All web tools blocked -> web-search box drops completely from footer.
    let r4 = run_native(Case {
        web_mode: Some("on"),
        blocked: vec!["tavily_search", "tavily_extract", "tavily_research"],
        ..Default::default()
    });
    assert!(!r4.tools.iter().any(|t| t.starts_with("tavily_")));
    assert!(!r4.scope_ids.iter().any(|id| id == "web-search"));
    assert_eq!(r4.scope_text, "");
}
