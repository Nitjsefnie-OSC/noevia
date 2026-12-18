//! #3550: read-only connector tools outside every box (e.g. calendar or mail) must not be crowded
//! out every time by the 40-character label cap when search, diary and drive tools are also offered.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use prompt_framing::js::units;
use tool_gate::{options, Boxes, Limits, Offered, Opt, Tool, Work, TARGET_LABEL_CHARS};

const PROD: Limits = Limits {
    max_options: 25.0,
    max_label: 120.0,
    max_choice: 320.0,
};

const STANDARD_360: Limits = Limits {
    max_options: 25.0,
    max_label: 120.0,
    max_choice: 360.0,
};

/// Real `gateBias` frames from core `chat-frame-steering.cjs`.
const LOOKUP_HINT: &str = "The user framed this chat as a lookup.";
const ACTION_HINT: &str =
    "The user framed this chat as a request to get something done, so a tool is expected.";

fn work() -> Work {
    Work::new(1 << 34)
}

fn ro_tool(name: &str, description: &str) -> Tool {
    Tool {
        name: units(name),
        read_only: true,
        description: units(description),
        own: 0,
        truthy: 0,
        any_props: true,
        required: Vec::new(),
    }
}

fn write_tool(name: &str, description: &str) -> Tool {
    Tool {
        read_only: false,
        ..ro_tool(name, description)
    }
}

fn boxed_tools() -> Vec<Tool> {
    vec![
        ro_tool("diary_read_month", "Read one month of the user's diary."),
        ro_tool(
            "diary_read_today",
            "Read today's entry of the user's diary.",
        ),
        ro_tool(
            "diary_list_months",
            "List the months that have a diary entry.",
        ),
        ro_tool(
            "project_search",
            "Search the files of the current project by keyword.",
        ),
        ro_tool(
            "drive_search_files",
            "Find the user's files and documents in their Google Drive by name.",
        ),
        ro_tool(
            "nc_webdav_list_directory",
            "List the files in one folder of the user's cloud storage.",
        ),
        ro_tool(
            "fetch_url",
            "Fetch the readable text of one web page from its address.",
        ),
        ro_tool(
            "web_fetch",
            "Fetch one web page and return its main text content.",
        ),
        ro_tool(
            "tavily_extract",
            "Extract the readable text of several web pages at once.",
        ),
        ro_tool(
            "wikipedia_search",
            "Search Wikipedia for the encyclopedia article on a topic.",
        ),
        ro_tool(
            "web_search",
            "Search the web for current news, prices and facts about anything.",
        ),
        ro_tool(
            "tavily_search",
            "Search the web for current news, prices and facts about anything.",
        ),
    ]
}

fn boxes() -> Boxes {
    let b = |k: &str, names: &[&str]| (units(k), names.iter().map(|n| Some(units(n))).collect());
    vec![
        b(
            "url",
            &["tavily_extract", "web_fetch", "fetch_url", "browse"],
        ),
        b(
            "search",
            &["tavily_search", "web_search", "wikipedia_search"],
        ),
        b(
            "diary",
            &["diary_read_month", "diary_read_today", "diary_list_months"],
        ),
        b(
            "drive",
            &[
                "nc_webdav_search_files",
                "drive_search_files",
                "nc_webdav_find_by_name",
                "nc_webdav_list_directory",
                "project_search",
            ],
        ),
    ]
}

fn text(v: &[u16]) -> String {
    String::from_utf16(v).unwrap()
}

fn run_options(tools: &[Tool], prefer: &[&str], hint: Option<&str>, limits: Limits) -> Vec<Opt> {
    let offered = Offered::new(tools, &mut work()).unwrap();
    let prefer_vec: Vec<Option<Vec<u16>>> = prefer.iter().map(|k| Some(units(k))).collect();
    let prefer_opt = (!prefer_vec.is_empty()).then_some(prefer_vec.as_slice());
    let hint_vec = hint.map(units);
    let (_, opts) = options(
        &offered,
        prefer_opt,
        hint_vec.as_deref(),
        Some(limits),
        &boxes(),
        &mut work(),
    )
    .unwrap();
    opts
}

fn stub_pick(opts: &[Opt], keywords: &[&str]) -> String {
    let mut best: Option<(usize, String)> = None;
    for o in opts {
        let id = text(&o.id);
        if id == "none" {
            continue;
        }
        let label = text(&o.label).to_lowercase();
        let hits = keywords.iter().filter(|k| label.contains(*k)).count();
        if hits > 0 && best.as_ref().is_none_or(|(h, _)| hits > *h) {
            best = Some((hits, id));
        }
    }
    best.map_or_else(|| "none".to_string(), |(_, id)| id)
}

#[test]
fn unboxed_calendar_connector_survives_lookup_frame_bias_and_hint_3550() {
    let mut tools = boxed_tools();
    tools.push(ro_tool(
        "calendar_list_events",
        "List upcoming calendar events and meetings in a date range.",
    ));
    tools.push(ro_tool(
        "mail_search_messages",
        "Search the user's inbox email messages by sender or subject.",
    ));

    // Real lookup frame bias (`prefer: ["search", "drive"]`, `hint: LOOKUP_HINT`) under both PROD
    // (320) and standard (360): the unboxed calendar tool must appear with a readable >= 40-char label.
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&tools, &["search", "drive"], Some(LOOKUP_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"calendar_list_events".to_string()),
            "lookup frame ({limits:?}) must keep unboxed calendar tool: {ids:?}"
        );
        assert_eq!(
            ids[0], "tavily_search",
            "preferred search tool stays first: {ids:?}"
        );
        assert_eq!(ids.last().unwrap(), "none");
        let cal_opt = opts
            .iter()
            .find(|o| text(&o.id) == "calendar_list_events")
            .unwrap();
        assert!(
            cal_opt.label.len() >= TARGET_LABEL_CHARS as usize,
            "calendar label must stay readable (>= 40 chars): {:?}",
            text(&cal_opt.label)
        );
        assert_eq!(
            stub_pick(&opts, &["calendar", "meetings"]),
            "calendar_list_events",
            "calendar query must pick calendar_list_events: {opts:?}"
        );
    }

    // With 360 budget and lookup frame, search + drive + calendar all fit together.
    let opts_360 = run_options(
        &tools,
        &["search", "drive"],
        Some(LOOKUP_HINT),
        STANDARD_360,
    );
    let ids_360: Vec<String> = opts_360.iter().map(|o| text(&o.id)).collect();
    assert!(
        ids_360.contains(&"tavily_search".to_string())
            && ids_360.contains(&"drive_search_files".to_string())
            && ids_360.contains(&"calendar_list_events".to_string()),
        "search + drive + calendar must all fit under 360: {ids_360:?}"
    );
}

#[test]
fn unboxed_calendar_connector_survives_action_frame_and_no_frame_3550() {
    let mut tools = boxed_tools();
    tools.push(ro_tool(
        "calendar_list_events",
        "List upcoming calendar events and meetings in a date range.",
    ));

    // Real action frame bias (`prefer: []`, `hint: ACTION_HINT`).
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&tools, &[], Some(ACTION_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"calendar_list_events".to_string()),
            "action frame ({limits:?}) must keep unboxed calendar tool: {ids:?}"
        );
    }

    // No frame bias (`prefer: []`, `hint: None`).
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&tools, &[], None, limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"calendar_list_events".to_string()),
            "unframed chat ({limits:?}) must keep unboxed calendar tool: {ids:?}"
        );
    }
}

#[test]
fn unboxed_write_tool_is_never_offered_in_reserved_slot_3550() {
    let mut tools = boxed_tools();
    tools.push(write_tool(
        "calendar_create_event",
        "Create a new calendar event on the user's schedule.",
    ));
    tools.push(ro_tool(
        "calendar_list_events",
        "List upcoming calendar events and meetings in a date range.",
    ));

    let opts = run_options(
        &tools,
        &["search", "drive"],
        Some(LOOKUP_HINT),
        STANDARD_360,
    );
    let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
    assert!(
        !ids.contains(&"calendar_create_event".to_string()),
        "write tool must never enter Stage 2 options: {ids:?}"
    );
    assert!(
        ids.contains(&"calendar_list_events".to_string()),
        "read-only unboxed tool takes the reserved slot: {ids:?}"
    );
}
