//! noevia-rs#924 (privacy): the composer's Web chip OFF (`body.webChip: false`) means no public web
//! egress on that turn, even when the project's or home's saved tools list carries web search or
//! web crawl. The saved list used to be merged into every turn, so chip ON and chip OFF offered the
//! same tools. A user's explicit `@` mention of a web tool in this turn still offers it; a missing
//! `webChip` (an older client) keeps the #912 behaviour. Synthetic, QA-named inputs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chat_prepare::offer::{self, OfferInput, ToolTurn};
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

struct Turn {
    selected: Vec<String>,
    tool_names: Vec<String>,
    scope: String,
}

/// A project (`mode` "manual" or "auto") whose saved list is `saved`, or the home space without a
/// project when `saved` is `None`, through `select` and `offer` as chat_prepare_native.rs runs it.
fn run(
    mode: &str,
    saved: Option<&[&str]>,
    message: &str,
    chips: &[&str],
    web_chip: Option<bool>,
) -> Turn {
    let boxes = vec![
        qa_box("core", "Core", "get_current_time"),
        qa_box("web-search", "Web search", "web_search"),
        qa_box("web-crawl", "Web crawl", "web_crawl"),
        qa_box("offline-wikipedia", "Offline Wikipedia", "wiki_lookup"),
    ];
    let project = match saved {
        Some(ids) => JValue::obj([
            ("id", JValue::Str("qa-924-project".to_string())),
            ("toolsMode", JValue::Str(mode.to_string())),
            ("toolboxes", strs(ids)),
        ]),
        None => JValue::Null,
    };
    let turn_toolboxes = if chips.is_empty() {
        JValue::Undefined
    } else {
        strs(chips)
    };
    let writes = Writes::new(&boxes, &|_| false);
    let ready = |_: &Toolbox| true;
    let account_ready = |_: &str| true;
    let turn = ToolTurn {
        policy: Default::default(),
        project: &project,
        diary_extras_id: Some("qa-924-diary-extras"),
        message,
        history: &[],
        turn_toolboxes: &turn_toolboxes,
        web_chip,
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
        tool_names: o
            .resolved
            .tools
            .iter()
            .filter_map(|t| t.get("function").get("name").as_str().map(str::to_string))
            .collect(),
        scope: o.scope.get("text").as_str().unwrap_or_default().to_string(),
    }
}

const SAVED: &[&str] = &["core", "web-search", "web-crawl"];
const WEB_Q: &str = "QA 924: what is the latest stable Rust release?";

fn has(v: &[String], id: &str) -> bool {
    v.iter().any(|x| x == id)
}

fn assert_no_web(t: &Turn) {
    for id in ["web-search", "web-crawl"] {
        assert!(!has(&t.selected, id), "{id} selected: {:?}", t.selected);
    }
    for name in ["web_search", "web_crawl"] {
        assert!(
            !has(&t.tool_names, name),
            "{name} offered: {:?}",
            t.tool_names
        );
    }
    assert!(!t.scope.contains("Web search"), "Using: {}", t.scope);
    assert!(
        has(&t.tool_names, "get_current_time"),
        "core stays: {:?}",
        t.tool_names
    );
}

#[test]
fn chip_off_overrides_a_saved_project_list() {
    for mode in ["manual", "auto"] {
        assert_no_web(&run(mode, Some(SAVED), WEB_Q, &[], Some(false)));
        // A stale composer pick for the web box does not survive the chip either.
        assert_no_web(&run(mode, Some(SAVED), WEB_Q, &["web-search"], Some(false)));
    }
}

#[test]
fn chip_off_overrides_the_home_space() {
    assert_no_web(&run(
        "auto",
        None,
        WEB_Q,
        &["web-search", "web-crawl"],
        Some(false),
    ));
    assert_no_web(&run("auto", None, WEB_Q, &[], Some(false)));
}

#[test]
fn chip_on_searches() {
    let t = run("manual", Some(SAVED), WEB_Q, &[], Some(true));
    assert!(has(&t.tool_names, "web_search"), "{:?}", t.tool_names);
    assert!(has(&t.tool_names, "web_crawl"), "{:?}", t.tool_names);
    // Tools: Automatic reads the defaults, not the saved list; the chip adds web search.
    let t = run("auto", Some(SAVED), WEB_Q, &[], Some(true));
    assert!(has(&t.tool_names, "web_search"), "{:?}", t.tool_names);
    // The home space: webChip alone turns the web search box on, and Using names it.
    let t = run("auto", None, "QA 924: hello", &[], Some(true));
    assert!(has(&t.tool_names, "web_search"), "{:?}", t.tool_names);
    assert!(t.scope.contains("Web search"), "Using: {}", t.scope);
}

#[test]
fn missing_web_chip_keeps_todays_behaviour() {
    // An older client: the saved list still offers web tools, and the home space reads the chip
    // from `turnToolboxes` (#912).
    let t = run("manual", Some(SAVED), WEB_Q, &[], None);
    assert!(has(&t.tool_names, "web_search") && has(&t.tool_names, "web_crawl"));
    let home_off = run("auto", None, WEB_Q, &[], None);
    assert!(
        !has(&home_off.tool_names, "web_search"),
        "{:?}",
        home_off.tool_names
    );
    let home_on = run("auto", None, WEB_Q, &["web-search"], None);
    assert!(
        has(&home_on.tool_names, "web_search"),
        "{:?}",
        home_on.tool_names
    );
}

#[test]
fn an_explicit_mention_is_still_offered_with_the_chip_off() {
    for msg in [
        "@web_search QA 924 latest Rust release",
        "QA 924 please use @web-search for this",
    ] {
        let t = run("manual", Some(SAVED), msg, &[], Some(false));
        assert!(
            has(&t.tool_names, "web_search"),
            "{msg}: {:?}",
            t.tool_names
        );
        assert!(
            !has(&t.tool_names, "web_crawl"),
            "only the mentioned box: {:?}",
            t.tool_names
        );
    }
    // The web client's mention sends the box as a turn pick in the home space.
    let t = run(
        "auto",
        None,
        "QA 924 @web_crawl https://example.invalid",
        &["web-crawl"],
        Some(false),
    );
    assert!(has(&t.tool_names, "web_crawl"), "{:?}", t.tool_names);
    assert!(!has(&t.tool_names, "web_search"), "{:?}", t.tool_names);
    // Not a mention: inside a word, or a name that is not the box's.
    for msg in [
        "QA 924 mail qa@web_search.example",
        "QA 924 @web_search2 and @web",
    ] {
        assert_no_web(&run("manual", Some(SAVED), msg, &[], Some(false)));
    }
}
