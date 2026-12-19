//! #3547: with limits, an option label is the tool's description cut to a per-label budget. With 7
//! tools plus `none` that budget was about 16 characters ("Search the web fo"), too short for a small
//! decision model to tell the tools apart, so it picked `none`. The options are now capped (the
//! box-preferred tools first) until each label has TARGET_LABEL_CHARS characters.
//!
//! The probe table is the S1 diagnosis report's section 3. The "decision model" here is a stub scorer:
//! it picks the option whose label shows one of the message's keywords and answers `none` when no
//! label shows one, so a label cut too short to show its keyword loses, as it did for the real model.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use prompt_framing::js::units;
use tool_gate::{options, Boxes, Limits, Offered, Opt, Tool, Work};

/// The readable label length the fix aims for (a local copy so this test also compiles, and fails, on the old code).
const TARGET_LABEL_CHARS: f64 = 40.0;

/// The production limits for a compact-wording backend: maxOptions 25, maxLabelChars 120, and
/// maxChoiceChars 360 less the compact question's excess over the standard one (40, core's `budgetLimits`).
const PROD: Limits = Limits {
    max_options: 25.0,
    max_label: 120.0,
    max_choice: 320.0,
};

fn work() -> Work {
    Work::new(1 << 34)
}

fn tool(name: &str, description: &str) -> Tool {
    Tool {
        name: units(name),
        read_only: true,
        description: units(description),
        own: 0,
        truthy: 0,
        any_props: true,
        required: Vec::new(),
        connector_rank: None,
    }
}

/// Twelve read-only tools in an order a chat could offer them (the search box's tools are not first).
fn offered_tools() -> Vec<Tool> {
    vec![
        tool("diary_read_month", "Read one month of the user's diary."),
        tool(
            "diary_read_today",
            "Read today's entry of the user's diary.",
        ),
        tool(
            "diary_list_months",
            "List the months that have a diary entry.",
        ),
        tool(
            "project_search",
            "Search the files of the current project by keyword.",
        ),
        tool(
            "drive_search_files",
            "Find the user's files and documents in their Google Drive by name.",
        ),
        tool(
            "nc_webdav_list_directory",
            "List the files in one folder of the user's cloud storage.",
        ),
        tool(
            "fetch_url",
            "Fetch the readable text of one web page from its address.",
        ),
        tool(
            "web_fetch",
            "Fetch one web page and return its main text content.",
        ),
        tool(
            "tavily_extract",
            "Extract the readable text of several web pages at once.",
        ),
        tool(
            "wikipedia_search",
            "Search Wikipedia for the encyclopedia article on a topic.",
        ),
        tool(
            "web_search",
            "Search the web for current news, prices and facts about anything.",
        ),
        tool(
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

fn shaped(prefer: &[&str], limits: Limits) -> (usize, Vec<Opt>) {
    let tools = offered_tools();
    let offered = Offered::new(&tools, &mut work()).unwrap();
    let prefer: Vec<Option<Vec<u16>>> = prefer.iter().map(|k| Some(units(k))).collect();
    let prefer = (!prefer.is_empty()).then_some(prefer.as_slice());
    options(&offered, prefer, None, Some(limits), &boxes(), &mut work()).unwrap()
}

/// Like `shaped`, with the question hint a chat frame adds (core `gateBias`).
fn shaped_hint(prefer: &[&str], hint: &str, limits: Limits) -> (usize, Vec<Opt>) {
    let tools = offered_tools();
    let offered = Offered::new(&tools, &mut work()).unwrap();
    let prefer: Vec<Option<Vec<u16>>> = prefer.iter().map(|k| Some(units(k))).collect();
    let prefer = (!prefer.is_empty()).then_some(prefer.as_slice());
    let hint = units(hint);
    options(
        &offered,
        prefer,
        Some(hint.as_slice()),
        Some(limits),
        &boxes(),
        &mut work(),
    )
    .unwrap()
}

/// The stub decision model: the tool whose label shows a keyword, else `none`.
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

/// The report's probe table: (message, the search frame's preference, keywords the right label shows, the
/// tool that must win).
const PROBES: [(&str, &[&str], &[&str], &str); 3] = [
    (
        "latest news about the Mars rover today",
        &["search"],
        &["news", "current"],
        "tavily_search",
    ),
    (
        "find my QA budget spreadsheet in my Google Drive",
        &[],
        &["google drive", "documents"],
        "drive_search_files",
    ),
    (
        "current price of bitcoin",
        &["search"],
        &["prices", "current"],
        "tavily_search",
    ),
];

#[test]
fn production_limits_cap_the_options_so_every_label_is_readable() {
    let tools = offered_tools();
    for prefer in [&[][..], &["search"][..]] {
        let (trimmed, opts) = shaped(prefer, PROD);
        // The last option is `none`; the tools before it are the cap.
        assert_eq!(text(&opts.last().unwrap().id), "none");
        let n = opts.len() - 1;
        assert!((1..=5).contains(&n), "{n} tools offered: {opts:?}");
        assert_eq!(trimmed, tools.len() - n, "the rest is reported as trimmed");
        for o in &opts[..n] {
            let d = tools.iter().find(|t| t.name == o.id).unwrap();
            let want = (d.description.len() as f64).min(TARGET_LABEL_CHARS) as usize;
            assert!(
                o.label.len() >= want,
                "{}: label {:?} is shorter than {want}",
                text(&o.id),
                text(&o.label)
            );
        }
    }
}

#[test]
fn the_preferred_box_comes_first_and_survives_the_cap() {
    let (_, opts) = shaped(&["search"], PROD);
    let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
    assert_eq!(ids[0], "tavily_search", "{ids:?}");
    assert!(ids.contains(&"web_search".to_string()), "{ids:?}");
    let (_, opts) = shaped(&["drive"], PROD);
    let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
    assert_eq!(ids[0], "drive_search_files", "{ids:?}");
}

#[test]
fn a_capped_list_keeps_a_tool_of_each_box_before_a_second_of_any() {
    // No frame preference: the search, diary and drive boxes each keep their first tool; the `url` box (the
    // rules decide a message with a URL before Stage 2) and a second tool of any box come after.
    let (_, opts) = shaped(&[], PROD);
    let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
    assert_eq!(
        ids,
        [
            "tavily_search",
            "diary_read_month",
            "drive_search_files",
            "none"
        ],
        "{ids:?}"
    );
}

#[test]
fn the_report_probes_pick_the_right_tool_with_readable_labels() {
    for (message, prefer, keywords, want) in PROBES {
        let (_, opts) = shaped(prefer, PROD);
        let got = stub_pick(&opts, keywords);
        let tolerated = if want == "tavily_search" {
            ["tavily_search", "web_search"].contains(&got.as_str())
        } else {
            got == want
        };
        assert!(
            tolerated,
            "{message}: picked {got}, wanted {want}\n{opts:?}"
        );
    }
}

#[test]
fn the_old_sixteen_character_labels_lose_the_same_probes() {
    // The same offer with the old floor (labels cut to 16): no label shows its keyword, so the stub says
    // `none`, as the live model did. This pins that the probes above fail without the cap.
    for (message, _, keywords, _) in PROBES {
        let tools = offered_tools();
        let cut: Vec<Opt> = tools
            .iter()
            .map(|t| Opt {
                id: t.name.clone(),
                label: t.description[..16].to_vec(),
            })
            .collect();
        assert_eq!(stub_pick(&cut, keywords), "none", "{message}");
    }
}

#[test]
fn chit_chat_still_picks_none() {
    let (_, opts) = shaped(&["search"], PROD);
    assert_eq!(stub_pick(&opts, &["joke", "cats"]), "none");
}

#[test]
fn a_tiny_budget_falls_back_to_the_old_floor_and_still_offers_a_tool() {
    // Not even one tool gets 40 characters, but one gets 12 or more: it is offered, as before.
    let limits = Limits {
        max_options: 25.0,
        max_label: 120.0,
        max_choice: 150.0,
    };
    let (_, opts) = shaped(&["search"], limits);
    assert!(opts.len() >= 2, "{opts:?}");
    assert!(opts[0].label.len() >= 12, "{opts:?}");
}

#[test]
fn a_small_max_label_is_the_target() {
    // maxLabelChars below the target: labels reach that, not 40, so the options are not all dropped.
    let limits = Limits {
        max_options: 25.0,
        max_label: 30.0,
        max_choice: 320.0,
    };
    let (_, opts) = shaped(&["search"], limits);
    assert!(opts.len() >= 2, "{opts:?}");
    assert!(opts
        .iter()
        .take(opts.len() - 1)
        .all(|o| o.label.len() == 30));
}

#[test]
fn without_limits_every_tool_is_offered_with_its_name() {
    let tools = offered_tools();
    let offered = Offered::new(&tools, &mut work()).unwrap();
    let (trimmed, opts) = options(&offered, None, None, None, &boxes(), &mut work()).unwrap();
    assert_eq!(trimmed, 0);
    assert_eq!(opts.len(), tools.len() + 1);
}

/// R1: a lookup-framed chat. core `gateBias("search")` is exactly `{ prefer: ["search", "drive"], hint: "The user
/// framed this chat as a lookup." }`. The hint shortens the budget, so the cap is 3 tools; the preferred tools must
/// spread one per box, or the three search tools fill it and the Drive tool is dropped.
#[test]
fn a_lookup_frame_keeps_a_drive_tool_with_the_search_tool() {
    const HINT: &str = "The user framed this chat as a lookup.";
    for limits in [
        PROD,
        Limits {
            max_choice: 360.0,
            ..PROD
        },
    ] {
        let (_, opts) = shaped_hint(&["search", "drive"], HINT, limits);
        let ids: Vec<String> = opts.iter().map(|o| text(&o.id)).collect();
        assert_eq!(ids[0], "tavily_search", "{ids:?}");
        assert!(
            ids.contains(&"drive_search_files".to_string()),
            "a lookup frame dropped the Drive tools: {ids:?}"
        );
        assert_eq!(ids.last().unwrap(), "none", "{ids:?}");
        // The Drive question still gets its tool.
        let got = stub_pick(&opts, &["google drive", "documents"]);
        assert_eq!(got, "drive_search_files", "{ids:?}");
        // And the web question still gets a search tool.
        let got = stub_pick(&opts, &["news", "current"]);
        assert!(
            ["tavily_search", "web_search"].contains(&got.as_str()),
            "{got}"
        );
    }
}
