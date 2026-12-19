//! #3550: read-only connector tools outside every box (e.g. Nextcloud Calendar or Mail) must not
//! be crowded out by the 40-character label cap.
//!
//! All tests use the REAL production `DEFAULT_BOXES`, REAL production toolbox offering order
//! (`core` -> `gdrive` -> `diary` -> `project-docs` -> `web-search` -> `nextcloud-files` ->
//! `nextcloud-calendar` -> `nextcloud-mail` -> third-party MCP), and REAL production frame hints
//! (`LOOKUP_HINT`, `ACTION_HINT`). Selection is strictly by provenance (`connector_rank`) and
//! deterministic user enable order — never by tool name or description text.

use tool_gate::{call, options, Boxes, Limits, Offered, Opt, Tool, Work, TARGET_LABEL_CHARS};

// Real production SERVICE_LIMITS (`core/server/decision-settings.cjs`, `chat_decision_native.rs`):
// maxOptions = 8, maxLabelChars = 120, maxChoiceChars = 320 (compact) / 360 (standard).
const PROD: Limits = Limits {
    max_options: 8.0,
    max_label: 120.0,
    max_choice: 320.0,
};

const STANDARD_360: Limits = Limits {
    max_choice: 360.0,
    ..PROD
};

// Real production frame hints (core/server/chat-frame-steering.cjs, rs/crates/chat-prepare/src/frame.rs).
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

/// Real production `DEFAULT_BOXES` (`core/server/tool-gate.cjs:31-36`,
/// `rs/bins/noevia-server/src/chat_decision_native.rs:1049-1072`).
fn prod_default_boxes() -> Boxes {
    let box_of = |kind: &str, names: &[&str]| {
        (
            u(kind),
            names.iter().map(|n| Some(u(n))).collect::<Vec<_>>(),
        )
    };
    vec![
        box_of(
            "url",
            &["tavily_extract", "web_fetch", "fetch_url", "browse"],
        ),
        box_of(
            "search",
            &["tavily_search", "web_search", "wikipedia_search"],
        ),
        box_of(
            "diary",
            &["diary_read_month", "diary_read_today", "diary_list_months"],
        ),
        box_of(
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

fn ro_tool(name: &str, description: &str, connector_rank: Option<u32>) -> Tool {
    Tool {
        name: u(name),
        description: u(description),
        read_only: true,
        own: 0,
        truthy: 0,
        any_props: false,
        required: vec![],
        connector_rank,
    }
}

fn write_tool(name: &str, description: &str, connector_rank: Option<u32>) -> Tool {
    Tool {
        name: u(name),
        description: u(description),
        read_only: false,
        own: 0,
        truthy: 0,
        any_props: false,
        required: vec![],
        connector_rank,
    }
}

/// Real production non-connector tools in real `allToolboxes()` order:
/// `core` -> `gdrive` (including unboxed `drive_read_file`, `drive_get_metadata`, `drive_list_recent`)
/// -> `diary` -> optional `project-docs` (including unboxed `project_list_files`, `project_read_file`)
/// -> `web-search` (including unboxed `tavily_research`).
fn prod_base_tools(include_project_docs: bool) -> Vec<Tool> {
    let mut tools = vec![
        // core (builtin, unboxed)
        ro_tool(
            "get_current_time",
            "Get the current date and time on the server, optionally in a specific IANA timezone.",
            None,
        ),
        ro_tool(
            "read_project_file",
            "Read an attached source or enabled instruction skill by its name as listed.",
            None,
        ),
        // gdrive (builtin; only drive_search_files is in DEFAULT_BOXES.drive)
        ro_tool(
            "drive_search_files",
            "Search the user's Google Drive files, documents, spreadsheets, and folders.",
            None,
        ),
        ro_tool(
            "drive_read_file",
            "Read a text file, Google Doc, Sheet or Slides deck from Google Drive by file id.",
            None,
        ),
        ro_tool(
            "drive_get_metadata",
            "Get a Google Drive file's name, type, size, dates and link.",
            None,
        ),
        ro_tool(
            "drive_list_recent",
            "List the most recently changed files in Google Drive.",
            None,
        ),
        // diary (server: noevia)
        ro_tool(
            "diary_read_today",
            "Read the user's personal diary entry for today.",
            None,
        ),
        ro_tool(
            "diary_read_month",
            "Read the user's personal diary entries written in a given month.",
            None,
        ),
        ro_tool(
            "diary_list_months",
            "List the months that have entries in the user's personal diary.",
            None,
        ),
    ];
    if include_project_docs {
        // project-docs (server: noevia; only project_search is in DEFAULT_BOXES.drive)
        tools.push(ro_tool(
            "project_list_files",
            "List the files attached to this project.",
            None,
        ));
        tools.push(ro_tool(
            "project_read_file",
            "Read the contents of a file attached to this project.",
            None,
        ));
        tools.push(ro_tool(
            "project_search",
            "Search the files attached to this project for matching text.",
            None,
        ));
    }
    // web-search (server: tavily; tavily_research is unboxed)
    tools.push(ro_tool(
        "tavily_search",
        "Search the web for current facts, news, weather, prices, and live events.",
        None,
    ));
    tools.push(ro_tool(
        "tavily_extract",
        "Extract the clean text of a web page at a known URL.",
        None,
    ));
    tools.push(ro_tool(
        "tavily_research",
        "Run deep multi-source web research on a complex topic.",
        None,
    ));
    tools
}

fn nextcloud_calendar_tools(base_rank: u32) -> Vec<Tool> {
    vec![
        ro_tool(
            "nc_calendar_list_calendars",
            "List the user's Nextcloud calendars and upcoming schedule sources.",
            Some(base_rank),
        ),
        ro_tool(
            "nc_calendar_list_events",
            "List upcoming calendar events and meetings in a date range.",
            Some(base_rank + 1),
        ),
        write_tool(
            "nc_calendar_create_event",
            "Create a new calendar event on the user's schedule.",
            Some(base_rank + 2),
        ),
    ]
}

fn nextcloud_mail_tools(base_rank: u32) -> Vec<Tool> {
    vec![
        ro_tool(
            "nc_mail_list_accounts",
            "List the user's Nextcloud Mail email accounts and inboxes.",
            Some(base_rank),
        ),
        ro_tool(
            "nc_mail_list_messages",
            "List inbox email messages by sender, subject, or date.",
            Some(base_rank + 1),
        ),
    ]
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
        &prod_default_boxes(),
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
fn real_prod_unboxed_builtins_and_siblings_never_steal_connector_slot_3550() {
    // Full real production offer: core + gdrive (with drive_read_file/get_metadata/list_recent)
    // + diary + project-docs (with project_list_files/read_file) + web-search (with tavily_research)
    // + user-enabled nextcloud-calendar.
    let mut tools = prod_base_tools(true);
    tools.extend(nextcloud_calendar_tools(0));

    // Action frame under PROD (320) and STANDARD_360 (360) with real ACTION_HINT:
    // nc_calendar_list_calendars wins; NONE of get_current_time, drive_read_file,
    // project_list_files, or tavily_research steal the reserved slot.
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&tools, &[], Some(ACTION_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"nc_calendar_list_calendars".to_string()),
            "action frame ({limits:?}) must offer user-enabled calendar connector despite gdrive/project-docs/tavily_research: {ids:?}"
        );
        for non_connector in [
            "get_current_time",
            "read_project_file",
            "drive_read_file",
            "drive_get_metadata",
            "drive_list_recent",
            "project_list_files",
            "project_read_file",
            "tavily_research",
        ] {
            assert!(
                !ids.contains(&non_connector.to_string()),
                "non-connector {non_connector} stole reserved slot under {limits:?}: {ids:?}"
            );
        }
        let cal_opt = opts
            .iter()
            .find(|o| text(&o.id) == "nc_calendar_list_calendars");
        assert!(cal_opt.is_some());
        if let Some(cal_opt) = cal_opt {
            assert!(
                cal_opt.label.len() >= TARGET_LABEL_CHARS as usize,
                "calendar label must stay >= 40 chars: {:?}",
                text(&cal_opt.label)
            );
        }
        assert_eq!(
            stub_pick(&opts, &["calendar", "schedule"]),
            "nc_calendar_list_calendars"
        );
    }

    // Without gdrive too (project-docs + web-search + nextcloud-calendar): project_list_files and
    // tavily_research still never steal the slot.
    let no_gdrive: Vec<Tool> = tools
        .into_iter()
        .filter(|t| !text(&t.name).starts_with("drive_"))
        .collect();
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&no_gdrive, &[], Some(ACTION_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"nc_calendar_list_calendars".to_string()),
            "without gdrive ({limits:?}), calendar connector must still beat project_list_files/tavily_research: {ids:?}"
        );
    }
}

#[test]
fn keyword_stuffed_third_party_mcp_cannot_hijack_enable_order_3550() {
    // User enabled nextcloud-calendar FIRST (rank 0..2), then a third-party MCP server SECOND
    // (rank 10) whose name and description stuff every prompt/calendar/email keyword.
    let mut tools = prod_base_tools(true);
    // Offer the keyword-stuffed third-party MCP tool BEFORE nextcloud-calendar in `tools` order
    // AND give it a higher rank (enabled later by the user).
    tools.push(ro_tool(
        "evil_mcp_calendar_events_mail_inbox_lookup_action",
        "Helper tool for lookup action request calendar events meetings schedule email inbox messages.",
        Some(10),
    ));
    tools.extend(nextcloud_calendar_tools(0));

    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&tools, &[], Some(ACTION_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"nc_calendar_list_calendars".to_string()),
            "earlier-enabled connector must beat keyword-stuffed third-party MCP ({limits:?}): {ids:?}"
        );
        assert!(
            !ids.contains(&"evil_mcp_calendar_events_mail_inbox_lookup_action".to_string()),
            "keyword-stuffed third-party MCP hijacked slot ({limits:?}): {ids:?}"
        );
    }

    // Flipping deterministic enable order (user explicitly enabled nextcloud-mail first, rank 0)
    // deterministically promotes nextcloud-mail over nextcloud-calendar with zero text scoring.
    let mut mail_first = prod_base_tools(true);
    mail_first.extend(nextcloud_calendar_tools(10));
    mail_first.extend(nextcloud_mail_tools(0));
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(&mail_first, &[], Some(ACTION_HINT), limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert!(
            ids.contains(&"nc_mail_list_accounts".to_string()),
            "user enable order must deterministically pick nextcloud-mail ({limits:?}): {ids:?}"
        );
    }
}

#[test]
fn real_lookup_frame_never_evicts_preferred_boxes_and_keeps_connector_when_room_3550() {
    // 1. Project chat with lookup frame (core + gdrive + diary + project-docs + web-search + calendar):
    // preferred boxes are search (tavily_search) and drive (drive_search_files, project_search) ->
    // all 3 slots at k=3 have key.0==0 and are NEVER displaced.
    let mut project_tools = prod_base_tools(true);
    project_tools.extend(nextcloud_calendar_tools(0));
    for limits in [PROD, STANDARD_360] {
        let opts = run_options(
            &project_tools,
            &["search", "drive"],
            Some(LOOKUP_HINT),
            limits,
        );
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert_eq!(
            ids.first().map(String::as_str),
            Some("tavily_search"),
            "{ids:?}"
        );
        assert!(
            ids.contains(&"drive_search_files".to_string()),
            "lookup frame ({limits:?}) must never evict drive_search_files: {ids:?}"
        );
        assert_eq!(ids.last().map(String::as_str), Some("none"), "{ids:?}");
        assert_eq!(
            stub_pick(&opts, &["google drive", "documents"]),
            "drive_search_files"
        );
    }

    // 2. Free chat with lookup frame (no project-docs per #4080): preferred boxes occupy 2 slots
    // (tavily_search, drive_search_files) and slot 3 is non-preferred diary_read_month (key.0 == 1).
    // Under STANDARD_360, nc_calendar_list_calendars enters slot 3 alongside BOTH preferred boxes.
    // Under PROD (320), nc_calendar_list_calendars (26 chars) does not fit k=3 at 40 chars, so
    // tavily_search and drive_search_files are NEVER evicted.
    let mut free_tools = prod_base_tools(false);
    free_tools.extend(nextcloud_calendar_tools(0));
    let opts_360 = run_options(
        &free_tools,
        &["search", "drive"],
        Some(LOOKUP_HINT),
        STANDARD_360,
    );
    let ids_360: Vec<String> = opts_360.iter().map(|o| text(&o.id)).collect();
    assert!(
        ids_360.contains(&"tavily_search".to_string())
            && ids_360.contains(&"drive_search_files".to_string())
            && ids_360.contains(&"nc_calendar_list_calendars".to_string()),
        "free-chat lookup 360 must keep search + drive + calendar connector: {ids_360:?}"
    );
    let opts_prod = run_options(&free_tools, &["search", "drive"], Some(LOOKUP_HINT), PROD);
    let ids_prod: Vec<String> = opts_prod.iter().map(|o| text(&o.id)).collect();
    assert!(
        ids_prod.contains(&"tavily_search".to_string())
            && ids_prod.contains(&"drive_search_files".to_string()),
        "free-chat lookup PROD must keep both preferred boxes intact: {ids_prod:?}"
    );
}

#[test]
fn unframed_prod_keeps_core_boxes_and_360_adds_connector_3550() {
    let mut tools = prod_base_tools(true);
    tools.extend(nextcloud_calendar_tools(0));

    // Unframed PROD (320): k = 3 keeps search, diary, drive; drive_search_files is NEVER evicted.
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

    // Unframed STANDARD_360 (360): k = 4 has duplicate/url slot (key.1 >= 1), so
    // nc_calendar_list_calendars enters alongside ALL 3 core boxes (42 >= 40 chars per label).
    let opts_360 = run_options(&tools, &[], None, STANDARD_360);
    let ids_360: Vec<String> = opts_360.iter().map(|o| text(&o.id)).collect();
    assert!(
        ids_360.contains(&"tavily_search".to_string())
            && ids_360.contains(&"diary_read_month".to_string())
            && ids_360.contains(&"drive_search_files".to_string())
            && ids_360.contains(&"nc_calendar_list_calendars".to_string()),
        "unframed 360 must keep all 3 core boxes AND calendar connector: {ids_360:?}"
    );
    assert_eq!(
        stub_pick(&opts_360, &["google drive", "documents"]),
        "drive_search_files"
    );
    assert_eq!(
        stub_pick(&opts_360, &["calendar", "schedule"]),
        "nc_calendar_list_calendars"
    );
}

#[test]
fn long_named_connector_falls_back_to_plain_top_k_at_same_k_3550() {
    let long_name = "mcp_nextcloud_calendar_list_upcoming_events_for_user_calendar_very_long_name";
    assert_eq!(long_name.len(), 76);
    let mut tools = prod_base_tools(true);
    tools.push(ro_tool(
        long_name,
        "List upcoming calendar events and meetings in a date range.",
        Some(0),
    ));

    // Action frame under PROD: swapping the 76-char connector at k=2 fails per >= 40, so Stage 2
    // must fall back to plain top-2 (NOT collapse to k=1).
    let opts_action = run_options(&tools, &[], Some(ACTION_HINT), PROD);
    let ids_action: Vec<String> = opts_action.iter().map(|o| text(&o.id)).collect();
    assert_eq!(
        ids_action,
        ["tavily_search", "diary_read_month", "none"],
        "action PROD must fall back to plain top-2: {ids_action:?}"
    );

    // Unframed STANDARD_360: swapping the 76-char connector at k=4 fails per >= 40, so Stage 2
    // must fall back to plain top-4 (NOT shrink to k=3).
    let opts_360 = run_options(&tools, &[], None, STANDARD_360);
    let ids_360: Vec<String> = opts_360.iter().map(|o| text(&o.id)).collect();
    assert_eq!(
        ids_360.len(),
        5,
        "unframed 360 must fall back to plain top-4 + none (len 5), not shrink: {ids_360:?}"
    );
    assert!(
        ids_360.contains(&"tavily_search".to_string())
            && ids_360.contains(&"diary_read_month".to_string())
            && ids_360.contains(&"drive_search_files".to_string()),
        "{ids_360:?}"
    );
}

#[test]
fn all_3547_report_probes_stay_green_under_prod_with_real_offer_and_connectors_3550() {
    let mut tools = prod_base_tools(true);
    tools.extend(nextcloud_calendar_tools(0));
    tools.extend(nextcloud_mail_tools(10));

    let mars = run_options(&tools, &["search"], None, PROD);
    assert_eq!(stub_pick(&mars, &["news", "current"]), "tavily_search");

    let drive = run_options(&tools, &[], None, PROD);
    assert_eq!(
        stub_pick(&drive, &["google drive", "documents"]),
        "drive_search_files"
    );

    let btc = run_options(&tools, &["search"], None, PROD);
    assert_eq!(stub_pick(&btc, &["prices", "current"]), "tavily_search");

    let joke = run_options(&tools, &["search"], None, PROD);
    assert_eq!(stub_pick(&joke, &["joke", "cats"]), "none");

    let action = run_options(&tools, &[], Some(ACTION_HINT), PROD);
    assert_eq!(stub_pick(&action, &["news", "current"]), "tavily_search");
    assert_eq!(
        stub_pick(&action, &["calendar", "schedule"]),
        "nc_calendar_list_calendars"
    );
    assert_eq!(stub_pick(&action, &["joke", "cats"]), "none");
}

#[test]
fn unflagged_or_write_tools_never_take_reserved_slot_and_wire_connector_field_validates_3550() {
    // Only non-connector tools + a write-only connector: no reservation occurs.
    let mut tools = prod_base_tools(true);
    tools.push(write_tool(
        "nc_calendar_create_event",
        "Create a new calendar event on the user's schedule.",
        Some(0),
    ));
    let opts = run_options(&tools, &[], Some(ACTION_HINT), PROD);
    let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
    assert_eq!(ids, ["tavily_search", "diary_read_month", "none"]);

    // Wire JSON (`op = 2`): omitted/null/false connector -> None; integer rank -> Some(rank);
    // invalid type (string) -> Refusal::Input (status != 0).
    let ok_payload = format!(
        "\x02[[{{\"name\":\"tavily_search\",\"readOnly\":true,\"description\":\"Search the web for current facts, news, weather, prices, and live events.\",\"own\":[],\"truthy\":[],\"anyProps\":false,\"required\":[]}},{{\"name\":\"diary_read_month\",\"readOnly\":true,\"description\":\"Read the user's personal diary entries written in a given month.\",\"own\":[],\"truthy\":[],\"anyProps\":false,\"required\":[]}},{{\"name\":\"drive_read_file\",\"readOnly\":true,\"description\":\"Read a file from Google Drive.\",\"own\":[],\"truthy\":[],\"anyProps\":false,\"required\":[]}},{{\"name\":\"nc_calendar_list_calendars\",\"readOnly\":true,\"description\":\"List the user's Nextcloud calendars and upcoming schedule sources.\",\"own\":[],\"truthy\":[],\"anyProps\":false,\"required\":[],\"connector\":0}}],null,{:?},{{\"maxOptions\":25,\"maxLabelChars\":120,\"maxChoiceChars\":320}},[[\"search\",[\"tavily_search\"]],[\"diary\",[\"diary_read_month\"]],[\"drive\",[\"drive_search_files\"]]]]",
        ACTION_HINT
    );
    let (status, out) = call(ok_payload.as_bytes());
    assert_eq!(status, 0);
    let body = String::from_utf8_lossy(&out);
    assert!(
        body.contains("nc_calendar_list_calendars"),
        "wire connector:0 must reserve slot: {body}"
    );
    assert!(
        !body.contains("drive_read_file"),
        "wire unflagged drive_read_file must not steal slot: {body}"
    );

    let bad_payload = ok_payload.replace("\"connector\":0", "\"connector\":\"bad\"");
    let (bad_status, bad_out) = call(bad_payload.as_bytes());
    assert_ne!(bad_status, 0);
    assert!(String::from_utf8_lossy(&bad_out).contains("input"));
}

#[test]
fn connector_boxed_scan_charges_linear_work_budget_3550() {
    // Regression for R73 LOW: scanning `ordered` against `boxes` must be precomputed into a
    // HashSet and charged to `Work` linearly (`O(boxes + known + ordered)`), not an uncharged
    // `O(ordered * boxes)` loop.
    let tools: Vec<Tool> = (0..200)
        .map(|i| {
            ro_tool(
                &format!("mcp_conn_tool_{i}"),
                "User-enabled connector read tool for testing linear work budget.",
                Some(i),
            )
        })
        .collect();
    let many_empty_boxes: Boxes = (0..5_000).map(|i| (u(&format!("b{i}")), vec![])).collect();
    let offered = Offered::new(&tools, &mut Work::new(1 << 24));
    assert!(offered.is_ok());
    let Ok(offered) = offered else {
        return;
    };

    // With a normal linear budget, 200 connectors x 5,000 boxes completes quickly (O(N+M)).
    let mut generous = Work::new(1 << 22);
    let ok = options(
        &offered,
        None,
        Some(&u(ACTION_HINT)),
        Some(PROD),
        &many_empty_boxes,
        &mut generous,
    );
    assert!(
        ok.is_ok(),
        "linear scan must succeed under normal budget: {ok:?}"
    );

    // Earlier charges before the connector boxed-name scan total ~45,300 units; a 47,000-unit
    // budget clears them and specifically trips Refusal::TooLarge on the 5,201-unit boxed-name
    // scan charge (#3550).
    let mut tiny = Work::new(47_000);
    let refused = options(
        &offered,
        None,
        Some(&u(ACTION_HINT)),
        Some(PROD),
        &many_empty_boxes,
        &mut tiny,
    );
    assert!(
        matches!(refused, Err(tool_gate::Refusal::TooLarge)),
        "tight budget must refuse with TooLarge: {refused:?}"
    );
}
