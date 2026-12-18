//! #3550: read-only connector tools outside every box (e.g. calendar or mail) must not be
//! crowded out by the 40-character label cap, while never displacing frame-preferred (`key.0 == 0`)
//! tools, never letting default `core` built-ins steal the reserved slot, and falling back to the
//! plain top-k at the same `k` when a long connector name fails the label floor.

use tool_gate::{options, Boxes, Limits, Offered, Opt, Tool, Work, TARGET_LABEL_CHARS};

const PROD: Limits = Limits {
    max_options: 25.0,
    max_label: 120.0,
    max_choice: 320.0,
};

const STANDARD_360: Limits = Limits {
    max_choice: 360.0,
    ..PROD
};

const LOOKUP_HINT: &str = "The user framed this chat as a lookup.";
const ACTION_HINT: &str =
    "The user framed this chat as a request to get something done, so a tool is expected.";

fn u(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn text(v: &[u16]) -> String {
    String::from_utf16_lossy(v)
}

fn work() -> Work {
    Work::new(1 << 22)
}

fn boxes() -> Boxes {
    let box_of = |kind: &str, names: &[&str]| {
        (
            u(kind),
            names.iter().map(|n| Some(u(n))).collect::<Vec<_>>(),
        )
    };
    vec![
        box_of("url", &["fetch_webpage"]),
        box_of("search", &["tavily_search", "web_search", "tavily_extract"]),
        box_of(
            "diary",
            &["diary_read_month", "diary_list_months", "diary_read_day"],
        ),
        box_of(
            "drive",
            &["drive_search_files", "drive_read_file", "drive_list_folder"],
        ),
    ]
}

fn ro_tool(name: &str, description: &str) -> Tool {
    Tool {
        name: u(name),
        description: u(description),
        read_only: true,
        own: 0,
        truthy: 0,
        required: vec![],
        any_props: false,
    }
}

fn write_tool(name: &str, description: &str) -> Tool {
    Tool {
        name: u(name),
        description: u(description),
        read_only: false,
        own: 0,
        truthy: 0,
        required: vec![],
        any_props: false,
    }
}

/// Default `core` built-in read-only tools offered FIRST in production (`DEFAULT_TOOLBOXES = ['core']`).
fn core_builtin_tools() -> Vec<Tool> {
    vec![
        ro_tool(
            "get_current_time",
            "Get the current date and time on the server, optionally in a specific IANA timezone.",
        ),
        ro_tool(
            "read_project_file",
            "Read an attached source or enabled instruction skill by its name as listed.",
        ),
    ]
}

fn boxed_tools() -> Vec<Tool> {
    vec![
        ro_tool(
            "fetch_webpage",
            "Fetch and read a specific web page URL that the user gave.",
        ),
        ro_tool(
            "tavily_search",
            "Search the web for current facts, news, weather, prices, and live events.",
        ),
        ro_tool(
            "web_search",
            "Search the public web for up-to-date information and references.",
        ),
        ro_tool(
            "tavily_extract",
            "Extract the clean text of a web page at a known URL.",
        ),
        ro_tool(
            "diary_read_month",
            "Read the user's personal diary entries written in a given month.",
        ),
        ro_tool(
            "diary_list_months",
            "List the months that have entries in the user's personal diary.",
        ),
        ro_tool(
            "diary_read_day",
            "Read the user's personal diary entry for one specific calendar day.",
        ),
        ro_tool(
            "drive_search_files",
            "Search the user's Google Drive files, documents, spreadsheets, and folders.",
        ),
        ro_tool(
            "drive_read_file",
            "Read the contents of a file from the user's Google Drive.",
        ),
        ro_tool(
            "drive_list_folder",
            "List files inside a folder in the user's Google Drive.",
        ),
    ]
}

fn prod_offer_with(extra: Vec<Tool>) -> Vec<Tool> {
    // Production order: `core` built-ins first, then boxed tools, then MCP/connector tools.
    let mut tools = core_builtin_tools();
    tools.extend(boxed_tools());
    tools.extend(extra);
    tools
}

fn run_options(tools: &[Tool], prefer: &[&str], hint: Option<&str>, limits: Limits) -> Vec<Opt> {
    let offered = Offered::new(tools, &mut work());
    assert!(
        offered.is_ok(),
        "Offered::new failed: {:?}",
        offered.as_ref().err()
    );
    let Ok(offered) = offered else {
        return Vec::new();
    };
    let pref: Vec<Option<Vec<u16>>> = prefer.iter().map(|k| Some(u(k))).collect();
    let hint_u = hint.map(u);
    let res = options(
        &offered,
        if prefer.is_empty() {
            None
        } else {
            Some(pref.as_slice())
        },
        hint_u.as_deref(),
        Some(limits),
        &boxes(),
        &mut work(),
    );
    assert!(res.is_ok(), "options() failed: {res:?}");
    res.map_or_else(|_| Vec::new(), |(_, opts)| opts)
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
fn core_builtins_never_steal_reserved_connector_slot_3550() {
    let tools = prod_offer_with(vec![ro_tool(
        "calendar_list_events",
        "List upcoming calendar events and meetings in a date range.",
    )]);

    // Action frame under PROD (320) and STANDARD_360 (360): calendar_list_events beats core tools.
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&tools, &[], Some(ACTION_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"calendar_list_events".to_string()),
            "action frame ({limits:?}) must offer calendar_list_events despite core built-ins: {ids:?}"
        );
        assert!(
            !ids.contains(&"get_current_time".to_string())
                && !ids.contains(&"read_project_file".to_string()),
            "core built-ins must not steal the reserved connector slot: {ids:?}"
        );
        let cal_opt = opts.iter().find(|o| text(&o.id) == "calendar_list_events");
        assert!(
            cal_opt.is_some(),
            "calendar_list_events missing from {ids:?}"
        );
        if let Some(cal_opt) = cal_opt {
            assert!(
                cal_opt.label.len() >= TARGET_LABEL_CHARS as usize,
                "calendar label must stay readable (>= 40 chars): {:?}",
                text(&cal_opt.label)
            );
        }
        assert_eq!(
            stub_pick(&opts, &["calendar", "meetings"]),
            "calendar_list_events"
        );
    }
}

#[test]
fn lookup_frame_prod_never_evicts_frame_preferred_tools_3550() {
    // Full production offer (core + 3 search + 3 drive + 3 diary + url + calendar + mail).
    let tools = prod_offer_with(vec![
        ro_tool(
            "calendar_list_events",
            "List upcoming calendar events and meetings in a date range.",
        ),
        ro_tool(
            "mail_search_messages",
            "Search the user's inbox email messages by sender or subject.",
        ),
    ]);

    // Under PROD (320) and STANDARD_360 (360), every slot in k=3 belongs to a frame-preferred box
    // (key.0 == 0): drive_search_files MUST NOT be evicted (#3547 R1 stays green).
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&tools, &["search", "drive"], Some(LOOKUP_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert_eq!(
            ids.first().map(String::as_str),
            Some("tavily_search"),
            "{ids:?}"
        );
        assert!(
            ids.contains(&"drive_search_files".to_string()),
            "lookup frame ({limits:?}) must never evict preferred drive_search_files: {ids:?}"
        );
        assert_eq!(ids.last().map(String::as_str), Some("none"), "{ids:?}");
        assert_eq!(
            stub_pick(&opts, &["google drive", "documents"]),
            "drive_search_files",
            "Drive probe must pass in lookup frame ({limits:?}): {opts:?}"
        );
        let search_pick = stub_pick(&opts, &["news", "current"]);
        assert!(
            ["tavily_search", "web_search"].contains(&search_pick.as_str()),
            "search probe must pass in lookup frame ({limits:?}): {opts:?}"
        );
    }

    // When preferred boxes take 2 slots and slot 3 is a non-preferred box (diary_read_month, key.0 == 1),
    // the non-core calendar connector takes slot 3 without displacing either preferred tool.
    let compact_lookup = vec![
        ro_tool(
            "get_current_time",
            "Get the current date and time on the server, optionally in a specific IANA timezone.",
        ),
        ro_tool(
            "tavily_search",
            "Search the web for current facts, news, weather, prices, and live events.",
        ),
        ro_tool(
            "drive_search_files",
            "Search the user's Google Drive files, documents, spreadsheets, and folders.",
        ),
        ro_tool(
            "diary_read_month",
            "Read the user's personal diary entries written in a given month.",
        ),
        ro_tool(
            "calendar_list",
            "List upcoming calendar events and meetings in a date range.",
        ),
    ];
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(
            &compact_lookup,
            &["search", "drive"],
            Some(LOOKUP_HINT),
            limits,
        );
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"tavily_search".to_string())
                && ids.contains(&"drive_search_files".to_string())
                && ids.contains(&"calendar_list".to_string()),
            "lookup frame ({limits:?}) must keep both preferred boxes plus calendar_list: {ids:?}"
        );
        assert_eq!(stub_pick(&opts, &["calendar", "meetings"]), "calendar_list");
    }
}

#[test]
fn unframed_prod_keeps_core_boxes_and_360_adds_connector_3550() {
    let tools = prod_offer_with(vec![ro_tool(
        "calendar_list_events",
        "List upcoming calendar events and meetings in a date range.",
    )]);

    // Unframed PROD (320): k = 3 holds one tool per core box (search, diary, drive); never evict
    // drive_search_files on an unframed chat (#3547 Drive probe stays green).
    let opts_prod = run_options(&tools, &[], None, PROD);
    let ids_prod: Vec<String> = opts_prod.iter().map(|o| text(&o.id)).collect();
    assert_eq!(
        ids_prod,
        [
            "tavily_search",
            "diary_read_month",
            "drive_search_files",
            "none"
        ],
        "unframed PROD must keep all 3 core boxes: {ids_prod:?}"
    );
    assert_eq!(
        stub_pick(&opts_prod, &["google drive", "documents"]),
        "drive_search_files"
    );

    // Unframed STANDARD_360 (360): k = 4 has duplicate web_search (key.1 == 1) in slot 4, so
    // calendar_list_events enters alongside ALL 3 core boxes.
    let opts_360 = run_options(&tools, &[], None, STANDARD_360);
    let ids_360: Vec<String> = opts_360.iter().map(|o| text(&o.id)).collect();
    assert!(
        ids_360.contains(&"tavily_search".to_string())
            && ids_360.contains(&"diary_read_month".to_string())
            && ids_360.contains(&"drive_search_files".to_string())
            && ids_360.contains(&"calendar_list_events".to_string()),
        "unframed 360 must keep all 3 core boxes AND calendar_list_events: {ids_360:?}"
    );
    assert_eq!(
        stub_pick(&opts_360, &["google drive", "documents"]),
        "drive_search_files"
    );
    assert_eq!(
        stub_pick(&opts_360, &["calendar", "meetings"]),
        "calendar_list_events"
    );
}

#[test]
fn hint_topic_matching_picks_matching_connector_over_earlier_connector_3550() {
    let tools = prod_offer_with(vec![
        ro_tool(
            "calendar_list_events",
            "List upcoming calendar events and meetings in a date range.",
        ),
        ro_tool(
            "mail_search_messages",
            "Search the user's inbox email messages by sender or subject.",
        ),
    ]);
    const EMAIL_HINT: &str = "The user framed this chat around checking inbox email messages.";

    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&tools, &[], Some(EMAIL_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"mail_search_messages".to_string()),
            "email hint ({limits:?}) must prefer mail_search_messages over calendar: {ids:?}"
        );
        assert_eq!(
            stub_pick(&opts, &["inbox", "email"]),
            "mail_search_messages"
        );
    }
}

#[test]
fn long_named_unboxed_tool_falls_back_to_plain_top_k_at_same_k_3550() {
    let long_name = "mcp_nextcloud_calendar_list_upcoming_events_for_user_calendar_very_long_name";
    assert_eq!(long_name.len(), 76);
    let tools = prod_offer_with(vec![ro_tool(
        long_name,
        "List upcoming calendar events and meetings in a date range.",
    )]);

    // Action frame under PROD (budget 125): swapping the 76-char tool at k = 2 fails per >= 40,
    // so Stage 2 must fall back to plain top-2 (NOT collapse to k = 1).
    let opts_action = run_options(&tools, &[], Some(ACTION_HINT), PROD);
    let ids_action: Vec<String> = opts_action.iter().map(|o| text(&o.id)).collect();
    assert_eq!(
        ids_action,
        ["tavily_search", "diary_read_month", "none"],
        "action PROD must fall back to plain top-2 instead of collapsing to k=1: {ids_action:?}"
    );

    // Lookup frame under PROD: keeps all 3 preferred tools.
    let opts_lookup = run_options(&tools, &["search", "drive"], Some(LOOKUP_HINT), PROD);
    let ids_lookup: Vec<String> = opts_lookup.iter().map(|o| text(&o.id)).collect();
    assert_eq!(
        ids_lookup,
        ["tavily_search", "web_search", "drive_search_files", "none"],
        "lookup PROD must keep all 3 preferred tools: {ids_lookup:?}"
    );

    // Unframed under STANDARD_360: swapping the 76-char tool at k = 4 fails per >= 40,
    // so Stage 2 must fall back to plain top-4 (NOT shrink to k = 3).
    let opts_unframed_360 = run_options(&tools, &[], None, STANDARD_360);
    let ids_unframed_360: Vec<String> = opts_unframed_360.iter().map(|o| text(&o.id)).collect();
    assert_eq!(
        ids_unframed_360,
        [
            "fetch_webpage",
            "tavily_search",
            "diary_read_month",
            "drive_search_files",
            "none"
        ],
        "unframed 360 must fall back to plain top-4 instead of shrinking to k=3: {ids_unframed_360:?}"
    );
}

#[test]
fn all_3547_report_probes_stay_green_under_prod_with_core_and_connectors_3550() {
    let tools = prod_offer_with(vec![
        ro_tool(
            "calendar_list_events",
            "List upcoming calendar events and meetings in a date range.",
        ),
        ro_tool(
            "mail_search_messages",
            "Search the user's inbox email messages by sender or subject.",
        ),
    ]);

    let mars = run_options(&tools, &["search"], None, PROD);
    let mars_pick = stub_pick(&mars, &["news", "current"]);
    assert!(
        ["tavily_search", "web_search"].contains(&mars_pick.as_str()),
        "Mars probe under PROD: got {mars_pick}, opts={mars:?}"
    );

    let drive = run_options(&tools, &[], None, PROD);
    assert_eq!(
        stub_pick(&drive, &["google drive", "documents"]),
        "drive_search_files",
        "Drive probe under PROD: opts={drive:?}"
    );

    let btc = run_options(&tools, &["search"], None, PROD);
    let btc_pick = stub_pick(&btc, &["prices", "current"]);
    assert!(
        ["tavily_search", "web_search"].contains(&btc_pick.as_str()),
        "Bitcoin probe under PROD: got {btc_pick}, opts={btc:?}"
    );

    let joke = run_options(&tools, &["search"], None, PROD);
    assert_eq!(stub_pick(&joke, &["joke", "cats"]), "none");

    // Action frame under PROD keeps search + calendar + chit-chat none.
    let action = run_options(&tools, &[], Some(ACTION_HINT), PROD);
    assert_eq!(stub_pick(&action, &["news", "current"]), "tavily_search");
    assert_eq!(
        stub_pick(&action, &["calendar", "meetings"]),
        "calendar_list_events"
    );
    assert_eq!(stub_pick(&action, &["joke", "cats"]), "none");
}

#[test]
fn unboxed_write_tool_is_never_offered_in_reserved_slot_3550() {
    let tools = prod_offer_with(vec![
        write_tool(
            "calendar_create_event",
            "Create a new calendar event on the user's schedule.",
        ),
        ro_tool(
            "calendar_list_events",
            "List upcoming calendar events and meetings in a date range.",
        ),
    ]);

    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&tools, &[], Some(ACTION_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            !ids.contains(&"calendar_create_event".to_string()),
            "write tool must never enter Stage 2 options ({limits:?}): {ids:?}"
        );
        assert!(
            ids.contains(&"calendar_list_events".to_string()),
            "read-only unboxed tool takes the reserved slot ({limits:?}): {ids:?}"
        );
    }
}
